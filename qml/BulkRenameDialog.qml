pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "DialogFocus.js" as DialogFocus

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
    /// `sequence`, `replace` or `case`.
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
        // The fields keep their text between openings; a new selection starts
        // from the defaults, not from the previous entry's names.
        baseField.reset("")
        findField.reset("")
        replacementField.reset("")
        startField.reset(1)
        stepField.reset(1)
        paddingField.reset(2)
        root.recompute()
        root.visible = true
        root.forceActiveFocus()
        // One deferred pass covers both: the dialog keeps the keys (Escape
        // closes it, Tab stays inside) and the first field gets the typing.
        Qt.callLater(function () {
            if (!root.visible)
                return
            root.forceActiveFocus()
            baseField.focusInput()
        })
    }

    function close(): void {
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

    function newNameFor(entry: var, index: int): var {
        const parts = root.splitName(entry.name)
        if (root.mode === "sequence") {
            const number = root.start + index * root.step
            return root.baseName + root.padNumber(number, root.padding) + parts.ext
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
            return parts.base.replace(pattern, root.replacement) + parts.ext
        }
        return root.transformCase(parts.base, root.caseTransform) + parts.ext
    }

    function recompute(): void {
        const items = []
        let renameCount = 0
        let errorCount = 0
        let globalError = ""

        const seen = ({})
        for (let i = 0; i < root.entries.length; i += 1) {
            const entry = root.entries[i]
            const newName = root.newNameFor(entry, i)
            let status = "rename"
            let errorKey = ""

            if (newName === null) {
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
                errorKey: errorKey
            })
        }

        root.planItems = items
        root.renameCount = renameCount
        root.errorCount = errorCount
        root.globalError = globalError
    }

    function errorTextFor(item: var): string {
        if (item.errorKey === "empty")
            return qsTr("名称不能为空")
        if (item.errorKey === "invalid")
            return qsTr("名称包含无效字符")
        if (item.errorKey === "duplicate")
            return qsTr("与本次的另一项重名")
        return ""
    }

    Keys.onEscapePressed: root.close()
    Keys.onTabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, true)
    }
    Keys.onBacktabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, false)
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.scrim

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onClicked: root.close()
        }
    }

    /// The plate's hard shadow, declared before the plate so it paints
    /// behind it (see `Shadow.qml`).
    Shadow {
        target: dialogPanel
    }

    Rectangle {
        id: dialogPanel
        anchors.centerIn: parent
        width: Math.min(620, root.width - 40)
        height: Math.min(600, root.height - 48)
        radius: Theme.radiusXl
        color: "transparent"

        Glass { radius: Theme.radiusXl }
        border.width: 1
        border.color: Theme.overlayLine

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onWheel: function (wheel) { wheel.accepted = true }
        }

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

            Item { width: 1; height: 12 }

            Row {
                id: modeTabs
                width: parent.width
                height: Theme.controlLg
                spacing: 18

                Repeater {
                    model: [
                        { key: "sequence", label: qsTr("按序号") },
                        { key: "replace", label: qsTr("替换") },
                        { key: "case", label: qsTr("大小写") }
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
                height: root.mode === "replace" ? 84 : 34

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
            }

            Item { width: 1; height: 8 }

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
            anchors.fill: parent
            cursorShape: Qt.PointingHandCursor
            onClicked: toggle.toggled()
        }
    }
}
