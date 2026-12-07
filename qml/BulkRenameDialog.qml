pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Renames a whole selection from one rule: a numbered sequence, a find and
// replace, or a case change.
//
// The plan is computed here, in QML, because it is a pure preview: nothing is
// written until "重命名" is pressed, and the backend re-validates every name
// anyway. The one rule the backend owns that this cannot know is a collision
// with an entry outside the batch, which comes back as a toast.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    /// `[{ path, name }]` — the selection the menu was opened on.
    property var entries: []
    /// `sequence`, `replace`, `case`, `template` or `external`.
    property string mode: "sequence"

    property string baseName: ""
    property int start: 1
    property int step: 1
    property int padding: 2

    property string find: ""
    property string replacement: ""
    property bool caseSensitive: false
    property bool useRegex: false
    /// `lower`, `upper`, `title` or `sentence`. Named `caseTransform` because
    /// `transform` is a FINAL member of `Item` and cannot be overridden.
    property string caseTransform: "lower"

    property string templatePattern: "<EXIF:Date>_<Name>"
    property bool includeExtension: false
    property var metadataMap: ({})
    property var externalNames: []
    property var externalRowErrors: []
    property string externalGlobalError: ""
    property bool savingPreset: false
    property string presetMessage: ""

    readonly property var presets: {
        try {
            const parsed = JSON.parse(BulkRenameBridge.presetsJson)
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }

    property string globalError: ""
    property var planItems: []
    property int renameCount: 0
    property int errorCount: 0

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property bool canApply: root.renameCount > 0 && root.errorCount === 0
                                      && root.globalError === ""

    signal closed()

    visible: false
    z: 1006
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("批量重命名")

    Connections {
        target: BulkRenameBridge

        function onMetadataJsonChanged() {
            try {
                root.metadataMap = JSON.parse(BulkRenameBridge.metadataJson)
            } catch (error) {
                root.metadataMap = ({})
            }
            if (root.visible)
                root.recompute()
        }
    }

    Timer {
        id: externalPollTimer
        interval: 900
        repeat: true
        running: root.visible && root.mode === "external"
            && BulkRenameBridge.externalManifestPath !== ""
        onTriggered: {
            if (BulkRenameBridge.externalChanged())
                root.reloadExternalEditor(false)
        }
    }

    function open(paths: list<string>): void {
        const next = []
        for (let i = 0; i < paths.length; i += 1)
            next.push({ path: paths[i], name: baseNameOf(paths[i]) })
        root.entries = next
        root.mode = "sequence"
        root.baseName = ""
        root.start = 1
        root.step = 1
        root.padding = 2
        root.find = ""
        root.replacement = ""
        root.caseSensitive = false
        root.useRegex = false
        root.caseTransform = "lower"
        root.templatePattern = "<EXIF:Date>_<Name>"
        root.includeExtension = false
        root.metadataMap = ({})
        root.externalNames = []
        root.externalRowErrors = []
        root.externalGlobalError = ""
        root.savingPreset = false
        root.presetMessage = ""
        // The fields keep their text between openings; a new selection starts
        // from the defaults, not from the previous entry's names.
        baseField.reset("")
        findField.reset("")
        replacementField.reset("")
        templateField.reset(root.templatePattern)
        presetNameField.reset("")
        startField.reset(1)
        stepField.reset(1)
        paddingField.reset(2)
        BulkRenameBridge.probeMetadata(paths)
        root.recompute()
        root.visible = true
        modalFrame.activateModal()
        // One deferred pass covers both: the dialog keeps the keys (Escape
        // closes it, Tab stays inside) and the first field gets the typing.
        Qt.callLater(function () {
            if (!root.visible)
                return
            modalFrame.activateModal()
            baseField.focusInput()
        })
    }

    function close(): void {
        BulkRenameBridge.discardExternalEditor()
        root.visible = false
        root.closed()
    }

    function apply(): void {
        if (!root.canApply)
            return
        const paths = []
        const names = []
        for (let i = 0; i < root.planItems.length; i += 1) {
            const item = root.planItems[i]
            if (item.status !== "rename")
                continue
            paths.push(item.path)
            names.push(item.newName)
        }
        if (paths.length > 0)
            Workspace.renameEntriesBatch(paths, names)
        root.close()
    }

    // ---- Planning ---------------------------------------------------------

    function baseNameOf(path: string): string {
        const parts = path.split(/[\\/]/)
        return parts.length > 0 ? parts[parts.length - 1] : path
    }

    function splitName(name: string): var {
        const dot = name.lastIndexOf(".")
        if (dot <= 0)
            return { base: name, ext: "" }
        return { base: name.substring(0, dot), ext: name.substring(dot) }
    }

    function escapeRegExp(text: string): string {
        return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
    }

    function padNumber(value: int, width: int): string {
        const sign = value < 0 ? "-" : ""
        let digits = String(Math.abs(value))
        while (digits.length < Math.max(0, width))
            digits = "0" + digits
        return sign + digits
    }

    function transformCase(text: string, how: string): string {
        if (how === "lower")
            return text.toLocaleLowerCase()
        if (how === "upper")
            return text.toLocaleUpperCase()
        if (how === "title")
            return text.toLocaleLowerCase().replace(/(^|\s)(\S)/g,
                function (all, lead, letter) { return lead + letter.toLocaleUpperCase() })
        // sentence
        return text.replace(/^(\s*)(\S)/, function (all, lead, letter) {
            return lead + letter.toLocaleUpperCase()
        })
    }

    /// Windows' rules, applied on every platform so the preview never promises
    /// a name the backend will refuse.
    function isInvalidName(name: string): bool {
        if (/[<>:"/\\|?*]/.test(name))
            return true
        for (let i = 0; i < name.length; i += 1) {
            const code = name.charCodeAt(i)
            if (code < 0x20 || code === 0x7f)
                return true
        }
        return /[ .]$/.test(name)
    }

    function formatDateWithParts(parts: var, pattern: string): string {
        if (!parts || !parts.yyyy)
            return ""
        return String(pattern)
            .replace(/yyyy/g, parts.yyyy || "")
            .replace(/MM/g, parts.MM || "")
            .replace(/dd/g, parts.dd || "")
            .replace(/HH/g, parts.HH || "")
            .replace(/mm/g, parts.mm || "")
            .replace(/ss/g, parts.ss || "")
    }

    function expandPlaceholders(templateText: string, entry: var, index: int): string {
        const parts = root.splitName(entry.name)
        const meta = root.metadataMap[entry.path] || ({})
        const rawExt = parts.ext.startsWith(".") ? parts.ext.substring(1) : parts.ext
        const seqNum = root.start + index * root.step
        const defaultDims = meta.dimensions || ((meta.width && meta.height)
            ? (meta.width + "x" + meta.height) : "")

        return String(templateText).replace(/<([^>]+)>/g, function (whole, token) {
            const lower = token.toLowerCase()
            if (lower === "name")
                return parts.base
            if (lower === "ext")
                return rawExt
            if (lower === "parent" || lower === "folder")
                return meta.parent || ""
            if (lower === "width")
                return meta.width || ""
            if (lower === "height")
                return meta.height || ""
            if (lower === "dimensions" || lower === "width>x<height")
                return defaultDims
            if (lower === "artist")
                return meta.artist || ""
            if (lower === "title")
                return meta.title || ""
            if (lower === "album")
                return meta.album || ""
            if (lower === "track")
                return meta.track || ""
            if (lower === "year")
                return meta.year || ""
            if (lower === "exif:camera" || lower === "camera")
                return meta.exifCamera || ""
            if (lower === "exif:date")
                return meta.exifDate || meta.modifiedDate || ""
            if (lower === "exif:datetime")
                return meta.exifDateTime || meta.modifiedDateTime || ""
            if (lower.indexOf("exif:date:") === 0) {
                const fmt = token.substring("exif:date:".length)
                const ex = root.formatDateWithParts(meta.exifParts, fmt)
                return ex !== "" ? ex : root.formatDateWithParts(meta.modifiedParts, fmt)
            }
            if (lower === "modified")
                return meta.modifiedDate || ""
            if (lower.indexOf("modified:") === 0)
                return root.formatDateWithParts(meta.modifiedParts, token.substring("modified:".length))
            if (lower === "created")
                return meta.createdDate || ""
            if (lower.indexOf("created:") === 0)
                return root.formatDateWithParts(meta.createdParts, token.substring("created:".length))
            if (lower === "index")
                return root.padNumber(seqNum, root.padding)
            if (lower.indexOf("index:") === 0) {
                const w = parseInt(token.substring("index:".length), 10)
                return root.padNumber(seqNum, isNaN(w) ? root.padding : Math.max(0, Math.min(8, w)))
            }
            return whole
        })
    }

    function insertToken(token: string): void {
        root.templatePattern += token
        templateField.reset(root.templatePattern)
        templateField.focusInput()
        root.recompute()
    }

    function applyPreset(preset: var): void {
        root.mode = preset.mode || "sequence"
        root.baseName = preset.baseName || ""
        root.start = preset.start !== undefined ? preset.start : 1
        root.step = preset.step !== undefined ? Math.max(1, preset.step) : 1
        root.padding = preset.padding !== undefined ? preset.padding : 2
        root.find = preset.find || ""
        root.replacement = preset.replacement || ""
        root.caseSensitive = preset.caseSensitive === true
        root.useRegex = preset.useRegex === true
        root.caseTransform = preset.caseTransform || "lower"
        root.templatePattern = preset.template || "<EXIF:Date>_<Name>"
        root.includeExtension = preset.includeExtension === true
        baseField.reset(root.baseName)
        startField.reset(root.start)
        stepField.reset(root.step)
        paddingField.reset(root.padding)
        findField.reset(root.find)
        replacementField.reset(root.replacement)
        templateField.reset(root.templatePattern)
        root.presetMessage = ""
        root.recompute()
    }

    function saveCurrentPreset(name: string): void {
        const trimmed = String(name).trim()
        if (trimmed === "") {
            root.presetMessage = qsTr("请输入预设名称")
            return
        }
        const err = BulkRenameBridge.savePreset(JSON.stringify({
            id: "",
            name: trimmed,
            mode: root.mode === "external" ? "template" : root.mode,
            baseName: root.baseName,
            start: root.start,
            step: root.step,
            padding: root.padding,
            find: root.find,
            replacement: root.replacement,
            caseSensitive: root.caseSensitive,
            useRegex: root.useRegex,
            caseTransform: root.caseTransform,
            template: root.templatePattern,
            includeExtension: root.includeExtension
        }))
        if (err !== "") {
            root.presetMessage = err
            return
        }
        presetNameField.reset("")
        root.savingPreset = false
        root.presetMessage = ""
    }

    function launchExternalEditor(): void {
        const names = []
        for (let i = 0; i < root.entries.length; i += 1)
            names.push(root.entries[i].name)
        const err = BulkRenameBridge.openExternalEditor(names)
        if (err !== "") {
            root.externalGlobalError = err
        } else {
            root.externalGlobalError = ""
            root.externalNames = names
            root.externalRowErrors = []
        }
        root.recompute()
    }

    function reloadExternalEditor(showErrorIfUnopened: bool): void {
        if (BulkRenameBridge.externalManifestPath === "") {
            if (showErrorIfUnopened)
                root.externalGlobalError = qsTr("请先在外部编辑器中打开清单")
            return
        }
        let result = null
        try {
            result = JSON.parse(BulkRenameBridge.readExternalEditor(root.entries.length))
        } catch (error) {
            root.externalGlobalError = qsTr("无法读取外部编辑清单")
            root.recompute()
            return
        }
        root.externalNames = Array.isArray(result.names) ? result.names : []
        root.externalRowErrors = Array.isArray(result.rowErrors) ? result.rowErrors : []
        root.externalGlobalError = result.error || ""
        root.recompute()
    }

    function newNameFor(entry: var, index: int): var {
        if (root.mode === "external") {
            if (root.externalNames.length === root.entries.length && index < root.externalNames.length)
                return root.externalNames[index]
            return entry.name
        }
        const parts = root.splitName(entry.name)
        const target = root.includeExtension ? entry.name : parts.base
        const tailExt = root.includeExtension ? "" : parts.ext

        if (root.mode === "sequence") {
            const number = root.start + index * root.step
            const stemOrFull = root.expandPlaceholders(root.baseName, entry, index)
                + root.padNumber(number, root.padding)
            return stemOrFull + tailExt
        }
        if (root.mode === "template") {
            const expanded = root.expandPlaceholders(root.templatePattern, entry, index)
            return expanded + tailExt
        }
        if (root.mode === "replace") {
            if (root.find === "")
                return entry.name
            let pattern = null
            try {
                pattern = new RegExp(root.useRegex ? root.find : root.escapeRegExp(root.find),
                                     root.caseSensitive ? "g" : "gi")
            } catch (error) {
                return null
            }
            const rep = root.expandPlaceholders(root.replacement, entry, index)
            return target.replace(pattern, rep) + tailExt
        }
        return root.transformCase(target, root.caseTransform) + tailExt
    }

    function recompute(): void {
        const items = []
        let renameCount = 0
        let errorCount = 0
        let globalError = root.mode === "external" ? root.externalGlobalError : ""

        const seen = ({})
        for (let i = 0; i < root.entries.length; i += 1) {
            const entry = root.entries[i]
            const newName = root.newNameFor(entry, i)
            let status = "rename"
            let errorKey = ""
            let customError = ""

            if (root.mode === "external" && i < root.externalRowErrors.length
                    && root.externalRowErrors[i] !== "") {
                status = "error"
                errorKey = "custom"
                customError = root.externalRowErrors[i]
            } else if (newName === null) {
                globalError = qsTr("正则表达式无效")
                status = "error"
                errorKey = "invalid"
            } else if (newName === "") {
                status = "error"
                errorKey = "empty"
            } else if (root.isInvalidName(newName)) {
                status = "error"
                errorKey = "invalid"
            } else {
                const key = newName.toLocaleLowerCase()
                if (seen[key] === true) {
                    status = "conflict"
                    errorKey = "duplicate"
                } else {
                    seen[key] = true
                }
            }

            if (status === "error" || status === "conflict")
                errorCount += 1
            else if (newName === entry.name)
                status = "unchanged"
            else
                renameCount += 1

            items.push({
                path: entry.path,
                name: entry.name,
                newName: newName === null ? entry.name : newName,
                status: status,
                errorKey: errorKey,
                customError: customError
            })
        }

        root.planItems = items
        root.renameCount = renameCount
        root.errorCount = errorCount
        root.globalError = globalError
    }

    function errorTextFor(item: var): string {
        if (item.errorKey === "custom")
            return item.customError || qsTr("清单行无效")
        if (item.errorKey === "empty")
            return qsTr("名称不能为空")
        if (item.errorKey === "invalid")
            return qsTr("名称包含无效字符")
        if (item.errorKey === "duplicate")
            return qsTr("与本次的另一项重名")
        return ""
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(680, root.width - 40)
        panelHeight: Math.min(680, root.height - 40)
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: layout
            anchors.fill: parent
            anchors.margins: 18
            spacing: 0

            DialogHeader {
                width: parent.width
                title: qsTr("批量重命名")
                subtitle: qsTr("为选中的 ") + root.entries.length + qsTr(" 项生成新名称。")
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 8 }

            // ---- Presets bar ------------------------------------------------
            Item {
                width: parent.width
                height: root.savingPreset ? 32 : 26

                Row {
                    anchors.left: parent.left
                    anchors.right: savePresetRow.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 6
                    clip: true
                    visible: !root.savingPreset

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("预设：")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                    }

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: root.presets.length === 0
                        text: qsTr("暂无已保存规则")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                    }

                    Repeater {
                        model: root.presets

                        delegate: Rectangle {
                            id: presetChip
                            required property var modelData
                            width: presetLabel.implicitWidth + 30
                            height: 22
                            anchors.verticalCenter: parent.verticalCenter
                            radius: Theme.radiusSm
                            color: presetChipMouse.containsMouse ? Theme.hover : Theme.surface
                            border.width: 1
                            border.color: root.hairline

                            Text {
                                id: presetLabel
                                x: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: presetChip.modelData.name
                                color: root.textColor
                                font.pixelSize: Theme.typeMicro
                                textFormat: Text.PlainText
                            }

                            MouseArea {
                                id: presetChipMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("应用预设 %1").arg(presetChip.modelData.name)
                                anchors.fill: parent
                                anchors.rightMargin: 18
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.applyPreset(presetChip.modelData)
                            }

                            Item {
                                anchors.right: parent.right
                                anchors.rightMargin: 2
                                anchors.verticalCenter: parent.verticalCenter
                                width: 16
                                height: 16
                                Accessible.role: Accessible.Button
                                Accessible.name: qsTr("删除预设 %1").arg(presetChip.modelData.name)
                                Accessible.onPressAction: BulkRenameBridge.deletePreset(presetChip.modelData.id)

                                Text {
                                    anchors.centerIn: parent
                                    text: "\u00d7"
                                    color: Theme.inkTertiary
                                    font.pixelSize: Theme.typeMicro
                                    Accessible.ignored: true
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.ignored: true
                                    onClicked: BulkRenameBridge.deletePreset(presetChip.modelData.id)
                                }
                            }
                        }
                    }
                }

                Row {
                    id: savePresetRow
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 6

                    Field {
                        id: presetNameField
                        visible: root.savingPreset
                        width: 170
                        height: 26
                        placeholder: qsTr("预设名称…")
                        onEdited: function (_v) { root.presetMessage = "" }
                    }

                    Rectangle {
                        width: saveBtnLabel.implicitWidth + 16
                        height: 24
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusSm
                        color: savePresetMouse.containsMouse ? Theme.hover : "transparent"
                        border.width: 1
                        border.color: root.hairline

                        Text {
                            id: saveBtnLabel
                            anchors.centerIn: parent
                            text: root.savingPreset ? qsTr("保存") : qsTr("存为预设…")
                            color: root.accent
                            font.pixelSize: Theme.typeMicro
                        }

                        MouseArea {
                            id: savePresetMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: saveBtnLabel.text
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (!root.savingPreset) {
                                    root.savingPreset = true
                                    presetNameField.focusInput()
                                } else {
                                    root.saveCurrentPreset(presetNameField.currentText())
                                }
                            }
                        }
                    }

                    Rectangle {
                        visible: root.savingPreset
                        width: 44
                        height: 24
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusSm
                        color: cancelPresetMouse.containsMouse ? Theme.hover : "transparent"
                        border.width: 1
                        border.color: root.hairline

                        Text {
                            anchors.centerIn: parent
                            text: qsTr("取消")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }

                        MouseArea {
                            id: cancelPresetMouse
                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("取消保存预设")
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                root.savingPreset = false
                                root.presetMessage = ""
                            }
                        }
                    }
                }
            }

            Text {
                width: parent.width
                visible: root.presetMessage !== ""
                text: root.presetMessage
                color: root.dangerColor
                font.pixelSize: Theme.typeMicro
                textFormat: Text.PlainText
            }

            Item { width: 1; height: 6 }

            Row {
                id: modeTabs
                width: parent.width
                height: Theme.controlLg
                spacing: 18

                Repeater {
                    model: [
                        { key: "sequence", label: qsTr("按序号") },
                        { key: "replace", label: qsTr("替换") },
                        { key: "case", label: qsTr("大小写") },
                        { key: "template", label: qsTr("模板 / 元数据") },
                        { key: "external", label: qsTr("外部编辑器") }
                    ]

                    delegate: Item {
                        id: modeItem
                        required property var modelData
                        width: modeLabel.width
                        height: modeTabs.height

                        Text {
                            id: modeLabel
                            anchors.centerIn: parent
                            text: modeItem.modelData.label
                            color: root.mode === modeItem.modelData.key
                                ? root.textColor : root.mutedColor
                            font.pixelSize: Theme.typeCaption
                            font.weight: root.mode === modeItem.modelData.key
                                ? Font.Medium : Font.Normal
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: 2
                            radius: Theme.radiusSm
                            color: root.accent
                            visible: root.mode === modeItem.modelData.key
                        }

                        MouseArea {
                            Accessible.role: Accessible.PageTab
                            Accessible.name: modeItem.modelData.label
                            Accessible.selected: root.mode === modeItem.modelData.key
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                root.mode = modeItem.modelData.key
                                root.recompute()
                            }
                        }
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.hairline
            }

            Item { width: 1; height: 12 }

            // ---- Mode-specific inputs ---------------------------------------
            Item {
                width: parent.width
                height: root.mode === "template" ? 96
                    : (root.mode === "replace" ? 84
                        : (root.mode === "external" ? 72 : 34))

                Row {
                    id: sequenceFields
                    width: parent.width
                    height: Theme.controlLg
                    spacing: 10
                    visible: root.mode === "sequence"

                    Field {
                        id: baseField
                        width: 190
                        placeholder: qsTr("基础名称")
                        onEdited: function (value) {
                            root.baseName = value
                            root.recompute()
                        }
                    }

                    NumberField {
                        id: startField
                        width: 64
                        label: qsTr("起始")
                        value: root.start
                        onEdited: function (value) {
                            root.start = value
                            root.recompute()
                        }
                    }

                    NumberField {
                        id: stepField
                        width: 64
                        label: qsTr("步长")
                        value: Math.max(1, root.step)
                        onEdited: function (value) {
                            root.step = Math.max(1, value)
                            root.recompute()
                        }
                    }

                    NumberField {
                        id: paddingField
                        width: 74
                        label: qsTr("位数")
                        value: root.padding
                        onEdited: function (value) {
                            root.padding = Math.max(0, Math.min(8, value))
                            root.recompute()
                        }
                    }
                }

                Column {
                    width: parent.width
                    spacing: 8
                    visible: root.mode === "replace"

                    Row {
                        width: parent.width
                        height: Theme.controlLg
                        spacing: 10

                        Field {
                            id: findField
                            width: 190
                            placeholder: qsTr("查找")
                            onEdited: function (value) {
                                root.find = value
                                root.recompute()
                            }
                        }

                        Field {
                            id: replacementField
                            width: 190
                            placeholder: qsTr("替换为")
                            onEdited: function (value) {
                                root.replacement = value
                                root.recompute()
                            }
                        }
                    }

                    Row {
                        width: parent.width
                        height: Theme.controlSm
                        spacing: 18

                        Toggle {
                            label: qsTr("区分大小写")
                            checked: root.caseSensitive
                            onToggled: {
                                root.caseSensitive = !root.caseSensitive
                                root.recompute()
                            }
                        }

                        Toggle {
                            label: qsTr("正则表达式")
                            checked: root.useRegex
                            onToggled: {
                                root.useRegex = !root.useRegex
                                root.recompute()
                            }
                        }
                    }
                }

                Row {
                    width: parent.width
                    height: Theme.controlLg
                    spacing: 8
                    visible: root.mode === "case"

                    Repeater {
                        model: [
                            { key: "lower", label: qsTr("全部小写") },
                            { key: "upper", label: qsTr("全部大写") },
                            { key: "title", label: qsTr("每词首字母大写") },
                            { key: "sentence", label: qsTr("句首大写") }
                        ]

                        delegate: Rectangle {
                            id: caseButton
                            required property var modelData
                            width: caseLabel.width + 20
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: root.caseTransform === caseButton.modelData.key
                                ? Theme.selection
                                : (caseMouse.containsMouse
                                    ? Theme.hover
                                    : "transparent")
                            border.width: 1
                            border.color: root.caseTransform === caseButton.modelData.key
                                ? root.accent : root.hairline

                            Text {
                                id: caseLabel
                                anchors.centerIn: parent
                                text: caseButton.modelData.label
                                color: root.textColor
                                font.pixelSize: Theme.typeMicro
                            }

                            MouseArea {
                                id: caseMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: caseButton.modelData.label
                                anchors.fill: parent
                                hoverEnabled: true
                                onClicked: {
                                    root.caseTransform = caseButton.modelData.key
                                    root.recompute()
                                }
                            }
                        }
                    }
                }

                Column {
                    width: parent.width
                    spacing: 8
                    visible: root.mode === "template"

                    Row {
                        width: parent.width
                        height: Theme.controlLg
                        spacing: 10

                        Field {
                            id: templateField
                            width: Math.max(240, parent.width - (BulkRenameBridge.metadataBusy ? 116 : 0))
                            placeholder: qsTr("例如：<EXIF:Date>_<Name> 或 <Artist>-<Title>")
                            onEdited: function (value) {
                                root.templatePattern = value
                                root.recompute()
                            }
                        }

                        Text {
                            visible: BulkRenameBridge.metadataBusy
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("读取元数据…")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }
                    }

                    Flow {
                        width: parent.width
                        spacing: 6

                        Repeater {
                            model: [
                                { token: "<EXIF:Date>", label: "<EXIF:Date>" },
                                { token: "<Width>x<Height>", label: "<Width>x<Height>" },
                                { token: "<Artist>-<Title>", label: "<Artist>-<Title>" },
                                { token: "<Parent>", label: "<Parent>" },
                                { token: "<Modified:yyyy-MM-dd>", label: "<Modified:yyyy-MM-dd>" },
                                { token: "<Name>", label: "<Name>" },
                                { token: "<Index:2>", label: "<Index:2>" },
                                { token: "<Ext>", label: "<Ext>" }
                            ]

                            delegate: Rectangle {
                                id: tokenChip
                                required property var modelData
                                width: tokenText.implicitWidth + 14
                                height: 22
                                radius: Theme.radiusSm
                                color: tokenMouse.containsMouse ? Theme.hover : Theme.surface
                                border.width: 1
                                border.color: root.hairline

                                Text {
                                    id: tokenText
                                    anchors.centerIn: parent
                                    text: tokenChip.modelData.label
                                    color: root.accent
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                }

                                MouseArea {
                                    id: tokenMouse
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("插入占位符 %1").arg(tokenChip.modelData.token)
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: root.insertToken(tokenChip.modelData.token)
                                }
                            }
                        }
                    }
                }

                Column {
                    width: parent.width
                    spacing: 8
                    visible: root.mode === "external"

                    Row {
                        width: parent.width
                        spacing: 10

                        Rectangle {
                            width: openExtLabel.implicitWidth + 24
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: openExtMouse.containsMouse ? Theme.accentHover : Theme.accent

                            Text {
                                id: openExtLabel
                                anchors.centerIn: parent
                                text: BulkRenameBridge.externalManifestPath === ""
                                    ? qsTr("在外部编辑器中打开清单")
                                    : qsTr("重新生成并打开清单")
                                color: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                            }

                            MouseArea {
                                id: openExtMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: openExtLabel.text
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.launchExternalEditor()
                            }
                        }

                        Rectangle {
                            visible: BulkRenameBridge.externalManifestPath !== ""
                            width: readExtLabel.implicitWidth + 20
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: readExtMouse.containsMouse ? Theme.hover : "transparent"
                            border.width: 1
                            border.color: root.hairline

                            Text {
                                id: readExtLabel
                                anchors.centerIn: parent
                                text: qsTr("从清单刷新预览")
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                            }

                            MouseArea {
                                id: readExtMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: readExtLabel.text
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.reloadExternalEditor(true)
                            }
                        }
                    }

                    Text {
                        width: parent.width
                        text: BulkRenameBridge.externalManifestPath !== ""
                            ? qsTr("清单文件：%1（保存文本文件后将自动更新预览）")
                                .arg(BulkRenameBridge.externalManifestPath)
                            : qsTr("将当前文件名导出为编号 UTF-8 清单，像 vidir / yazi 一样用任意编辑器修改并保存。")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }
                }
            }

            Item { width: 1; height: 6 }

            Row {
                width: parent.width
                height: root.mode !== "external" ? Theme.controlSm : 0
                visible: root.mode !== "external"
                spacing: 18

                Toggle {
                    label: qsTr("同时修改扩展名")
                    checked: root.includeExtension
                    onToggled: {
                        root.includeExtension = !root.includeExtension
                        root.recompute()
                    }
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: root.includeExtension
                    text: qsTr("扩展名也将参与重命名规则，请确认保留有效后缀。")
                    color: Theme.warning
                    font.pixelSize: Theme.typeMicro
                }
            }

            Item { width: 1; height: 6 }

            // ---- Preview ----------------------------------------------------
            Text {
                width: parent.width
                height: 16
                text: root.globalError !== ""
                    ? root.globalError
                    : (root.errorCount > 0
                        ? qsTr("%1 项将被重命名，%2 项有问题")
                            .arg(root.renameCount).arg(root.errorCount)
                        : qsTr("%1 项将被重命名").arg(root.renameCount))
                color: root.globalError !== "" || root.errorCount > 0
                    ? root.dangerColor : root.mutedColor
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideRight
            }

            Item { width: 1; height: 6 }

            Rectangle {
                width: parent.width
                height: Math.max(120, layout.height - y - 46)
                radius: Theme.radiusSm
                color: root.fieldColor
                border.width: 1
                border.color: root.hairline
                clip: true

                ListView {
                    id: previewList
                    anchors.fill: parent
                    anchors.margins: 4
                    model: root.planItems
                    clip: true
                    reuseItems: true
                    cacheBuffer: 400
                    spacing: 1
                    boundsBehavior: Flickable.StopAtBounds

                    delegate: Item {
                        id: planRow
                        required property var modelData

                        width: previewList.width
                        height: Theme.controlSm

                        Text {
                            width: parent.width * 0.44
                            anchors.verticalCenter: parent.verticalCenter
                            text: planRow.modelData.name
                            color: root.mutedColor
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            font.features: { "tnum": 1 }
                            textFormat: Text.PlainText
                            elide: Text.ElideMiddle
                        }

                        Text {
                            x: parent.width * 0.44
                            width: 16
                            anchors.verticalCenter: parent.verticalCenter
                            text: "\u2192"
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            font.preferShaping: false
                            textFormat: Text.PlainText
                            horizontalAlignment: Text.AlignHCenter
                        }

                        Text {
                            x: parent.width * 0.44 + 20
                            width: parent.width * 0.56 - 20
                            anchors.verticalCenter: parent.verticalCenter
                            text: planRow.modelData.status === "unchanged"
                                ? planRow.modelData.name + qsTr("（不变）")
                                : ((planRow.modelData.status === "error"
                                    || planRow.modelData.status === "conflict")
                                    ? root.errorTextFor(planRow.modelData)
                                    : planRow.modelData.newName)
                            color: planRow.modelData.status === "error"
                                ? root.dangerColor
                                : (planRow.modelData.status === "conflict"
                                    ? Theme.warning
                                    : (planRow.modelData.status === "unchanged"
                                        ? root.mutedColor : root.textColor))
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            font.features: { "tnum": 1 }
                            textFormat: Text.PlainText
                            elide: Text.ElideMiddle
                        }
                    }
                }
            }

            Item { width: 1; height: 10 }

            Row {
                width: parent.width
                height: Theme.controlLg
                spacing: 8

                Item {
                    width: Math.max(0, parent.width - 76 - 96 - 16)
                    height: 1
                }

                Rectangle {
                    width: 76
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: cancelMouse.containsMouse
                        ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("取消")
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: cancelMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("取消")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.close()
                    }
                }

                Rectangle {
                    width: 96
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: !root.canApply ? Theme.inset
                        : (applyMouse.containsMouse ? Theme.accentHover : Theme.accent)

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("重命名")
                        color: root.canApply ? Theme.inkOnAccent : root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: applyMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("重命名")
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: root.canApply
                        onClicked: root.apply()
                    }
                }
            }
        }
    }

    // ---- Inline components ------------------------------------------------

    component Field: Rectangle {
        id: field

        property string placeholder: ""

        signal edited(string value)

        /// Replaces the live text. User typing breaks a `text:` binding, so a
        /// reopened dialog goes through this instead.
        function reset(value) {
            fieldInput.text = value
        }

        function currentText(): string {
            return fieldInput.text
        }

        height: Theme.controlMd
        radius: Theme.radiusSm
        color: root.fieldColor
        border.width: fieldInput.activeFocus ? 1.5 : 1
        border.color: fieldInput.activeFocus
            ? Theme.accent
            : root.hairline

        function focusInput() {
            fieldInput.forceActiveFocus()
        }

        TextInput {
            id: fieldInput
            anchors.fill: parent
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            verticalAlignment: TextInput.AlignVCenter
            color: root.textColor
            selectionColor: root.accent
            selectedTextColor: Theme.inkOnAccent
            font.pixelSize: Theme.typeCaption
            selectByMouse: true
            clip: true

            Accessible.role: Accessible.EditableText
            Accessible.name: field.placeholder

            onTextEdited: field.edited(text)
        }

        Text {
            anchors.left: parent.left
            anchors.leftMargin: 9
            anchors.verticalCenter: parent.verticalCenter
            visible: fieldInput.text.length === 0
            text: field.placeholder
            color: root.mutedColor
            font.pixelSize: Theme.typeCaption
        }
    }

    /// A labelled number input. Kept as text so an empty box does not read as
    /// zero while the user is still typing.
    component NumberField: Item {
        id: number

        property string label: ""
        property int value: 0

        signal edited(int value)

        function reset(value) {
            numberInput.text = String(value)
        }

        height: Theme.controlLg

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.controlSm
            radius: Theme.radiusSm
            color: root.fieldColor
            border.width: numberInput.activeFocus ? 1.5 : 1
            border.color: numberInput.activeFocus
                ? Theme.accent
                : root.hairline

            TextInput {
                id: numberInput
                anchors.fill: parent
                anchors.leftMargin: 7
                anchors.rightMargin: 7
                verticalAlignment: TextInput.AlignVCenter
                color: root.textColor
                selectionColor: root.accent
                selectedTextColor: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
                selectByMouse: true
                clip: true
                text: String(number.value)
                validator: IntValidator { bottom: 0; top: 99999 }

                Accessible.role: Accessible.EditableText
                Accessible.name: number.label

                onTextEdited: number.edited(parseInt(text, 10) || 0)
            }
        }

        Text {
            x: 2
            anchors.bottom: parent.top
            anchors.bottomMargin: 1
            text: number.label
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
        }
    }

    component Toggle: Item {
        id: toggle

        property string label: ""
        property bool checked: false

        signal toggled()

        width: box.width + 8 + toggleLabel.width
        height: Theme.controlSm

        Rectangle {
            id: box
            width: 15
            height: 15
            anchors.verticalCenter: parent.verticalCenter
            radius: Theme.radiusSm
            color: toggle.checked ? root.accent : "transparent"
            border.width: 1
            border.color: toggle.checked ? root.accent : Theme.scrim

            Text {
                anchors.centerIn: parent
                visible: toggle.checked
                text: "\u2713"
                color: Theme.inkOnAccent
                font.pixelSize: Theme.typeMicro
            }
        }

        Text {
            id: toggleLabel
            anchors.left: box.right
            anchors.leftMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            text: toggle.label
            color: root.textColor
            font.pixelSize: Theme.typeMicro
        }

        MouseArea {
            Accessible.role: Accessible.CheckBox
            Accessible.name: toggle.label
            Accessible.checked: toggle.checked
            anchors.fill: parent
            cursorShape: Qt.PointingHandCursor
            onClicked: toggle.toggled()
        }
    }
}
