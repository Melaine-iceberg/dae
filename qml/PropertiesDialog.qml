pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// One entry's property sheet, laid out like the Win32 native dialog: General
// (identity, timestamps, attributes), Permissions (POSIX), Security (ACL) and
// Details (the platform's extra facts), with OK / Cancel / Apply at the bottom.
//
// The state lives in `PropertiesController` (crates/dae-qt/src/properties.rs);
// this file draws it and owns only the draft — what the user has typed but not
// yet written back. Opening a second entry re-syncs the draft from the freshly
// loaded snapshot, so a half-finished edit never leaks across entries.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    /// `general`, `permissions` (unix), `security` or `details`.
    property string tab: "general"
    property bool scrollToFilesystemOnLoad: false
    /// OK closes after the write; Apply keeps the sheet open. When both the
    /// attribute and ACL pages have pending edits, the ACL write follows the
    /// attribute write so the two never race the controller's `saving` flag.
    property bool closeAfterSave: false
    property bool saveAclAfterAttributes: false
    /// The entry being inspected. The controller owns the metadata; this copy
    /// is for the glyph, which needs the path to recognise a known folder.
    property string path: ""

    // The editable draft. Integers and booleans rather than the controller's
    // properties, because a binding would write back the moment the user
    // toggles something.
    property int draftMode: 0
    property string draftUser: ""
    property string draftGroup: ""
    property bool draftReadOnly: false
    property bool draftHidden: false
    property bool draftArchive: false
    property bool draftSystem: false
    property bool recursive: false
    property string draftSymlinkTarget: ""
    property string draftCreatedText: ""
    property string draftModifiedText: ""
    property string draftAccessedText: ""
    property bool editingTimestamps: false
    /// The ACL editor's draft: one object per entry, re-synced from the
    /// controller's `aclEntriesJson` whenever a snapshot lands. Booleans and
    /// presets rather than bindings, for the same reason as the mode draft.
    property var aclDraft: []
    property bool draftInheritance: false
    property string aclNewName: ""
    property bool aclNewAllow: true
    property string aclNewRights: "read"
    /// POSIX only: whether the entry being added names a user or a group.
    property string aclNewKind: "user"
    readonly property bool aclWindows: controller.platformKind === "windows"
    /// Which checksum row was copied last, for the one-line confirmation.
    property string copiedAlgorithm: ""
    /// A checksum pasted to compare against. The dialog hashes the file and
    /// answers here rather than shelling out to another tool.
    property string expectedHash: ""
    readonly property string expectedMatch: {
        const known = [controller.hashMd5, controller.hashSha1, controller.hashSha256]
        const labels = ["MD5", "SHA-1", "SHA-256"]
        const expected = root.expectedHash.trim().toLowerCase()
        if (expected === "" || !controller.hashDone)
            return ""
        for (let index = 0; index < known.length; index += 1) {
            if (known[index] !== "" && known[index] === expected)
                return labels[index]
        }
        return ""
    }
    readonly property bool expectedMatches: root.expectedMatch !== ""
    /// Parsed once per controller update; the filesystem tab's snapshot
    /// rows are built from it.
    readonly property var fsSnapshots: {
        try {
            return JSON.parse(controller.fsSnapshotsJson || "[]")
        } catch (error) {
            return []
        }
    }
    /// Snapper write state (filesystem tab): the optional description for
    /// the next create, and the two-step confirm for delete/rollback — the
    /// first click arms the button, the second click runs it.
    property string snapDescription: ""
    property string snapConfirmAction: ""
    property int snapConfirmNumber: 0
    /// Writes are offered only when a Snapper config governs this mount,
    /// and never from inside a snapshot browse or on a read-only mount.
    readonly property bool snapWritable: controller.fsSnapperConfig !== ""
        && !controller.fsInSnapshot && !controller.fsReadOnly

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property var controllerAclEntries: {
        try {
            return JSON.parse(controller.aclEntriesJson || "[]")
        } catch (error) {
            return []
        }
    }
    /// Whether any page has something the user may write back.
    readonly property bool canEditSomething: controller.editable
        || (controller.aclSupported && !controller.remote && controller.aclEditable)
    readonly property bool attributesDirty: controller.editable && (
        root.draftMode !== controller.mode
        || root.draftUser !== controller.userName
        || root.draftGroup !== controller.groupName
        || root.draftReadOnly !== controller.readOnly
        || root.draftHidden !== controller.hidden
        || root.draftArchive !== controller.archive
        || root.draftSystem !== controller.system)
    readonly property bool aclDirty: controller.aclSupported && !controller.remote
        && controller.aclEditable
        && (root.draftInheritance !== controller.aclInheritance
            || root.aclFingerprint(root.aclDraft)
               !== root.aclFingerprint(root.controllerAclEntries))
    readonly property bool symlinkDirty: controller.isSymlink && !controller.remote
        && root.draftSymlinkTarget.trim() !== ""
        && root.draftSymlinkTarget.trim() !== controller.targetText
    readonly property bool timestampsDirty: root.editingTimestamps && !controller.remote && (
        (Qt.platform.os !== "linux" && root.draftCreatedText.trim() !== ""
            && root.parseLocalTime(root.draftCreatedText) >= 0
            && (controller.createdMs < 0
                || Math.abs(root.parseLocalTime(root.draftCreatedText) - controller.createdMs) >= 1000))
        || (root.draftModifiedText.trim() !== ""
            && root.parseLocalTime(root.draftModifiedText) >= 0
            && (controller.modifiedMs < 0
                || Math.abs(root.parseLocalTime(root.draftModifiedText) - controller.modifiedMs) >= 1000))
        || (root.draftAccessedText.trim() !== ""
            && root.parseLocalTime(root.draftAccessedText) >= 0
            && (controller.accessedMs < 0
                || Math.abs(root.parseLocalTime(root.draftAccessedText) - controller.accessedMs) >= 1000))
    )
    readonly property bool dirty: root.attributesDirty || root.aclDirty
        || root.symlinkDirty || root.timestampsDirty
    readonly property bool canSave: !controller.saving && !controller.loading
                                     && controller.error === ""
                                     && !controller.fsReadOnly && !controller.fsInSnapshot
                                     && root.canEditSomething
    readonly property bool canApply: root.canSave && root.dirty

    signal closed()
    /// The write went through. The window reloads the listing so an attribute
    /// change (a hidden file, a new mode) is reflected in the row.
    signal changed()
    /// A snapshot on the filesystem tab asks the shell to open it. The
    /// dialog itself never navigates: browsing is the window's job.
    signal browseRequested(string path)

    visible: false
    z: 1005
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("属性")

    function open(path: string): void {
        root.path = path
        root.tab = "general"
        root.scrollToFilesystemOnLoad = false
        root.recursive = false
        root.editingTimestamps = false
        root.draftSymlinkTarget = ""
        root.copiedAlgorithm = ""
        root.expectedHash = ""
        expectedInput.text = ""
        root.snapDescription = ""
        snapDescInput.text = ""
        root.clearSnapConfirm()
        root.aclNewName = ""
        root.aclNewAllow = true
        root.aclNewRights = "read"
        root.aclNewKind = "user"
        root.closeAfterSave = false
        root.saveAclAfterAttributes = false
        controller.open(path)
        root.visible = true
        modalFrame.activateModal()
        // Opening from a click leaves the release event still to be
        // delivered to whatever is underneath; asking once more on the next
        // turn is what actually lands the focus here, and Escape only works
        // when it does.
        Qt.callLater(function () {
            if (root.visible)
                modalFrame.activateModal()
        })
    }

    function openOnTab(path: string, initialTab: string): void {
        root.open(path)
        if (initialTab === "filesystem") {
            root.tab = "details"
            root.scrollToFilesystemOnLoad = true
            if (controller.fsAvailable) {
                Qt.callLater(function () {
                    if (root.visible && root.scrollToFilesystemOnLoad) {
                        root.scrollToFilesystemOnLoad = false
                        detailsFlick.contentY = Math.max(0, Math.min(
                            Math.max(0, detailsFlick.contentHeight - detailsFlick.height),
                            fsColumn.y - 12))
                    }
                })
            }
        } else if (initialTab !== "") {
            root.tab = initialTab
        }
    }

    /// The controller's stable token as the one sentence the tab shows.
    function signatureStatusText(): string {
        switch (controller.signatureStatus) {
        case "valid": return qsTr("有效")
        case "unsigned": return qsTr("未签名")
        case "untrusted": return qsTr("不受信任")
        case "invalid": return qsTr("无效")
        }
        return controller.signatureStatus
    }

    function fmtBytes(bytes: real): string {
        if (!(bytes > 0))
            return "—"
        const units = ["B", "KiB", "MiB", "GiB", "TiB"]
        let value = bytes
        let unit = 0
        while (value >= 1024 && unit < units.length - 1) {
            value /= 1024
            unit += 1
        }
        return (unit === 0 ? String(Math.round(value))
            : value.toFixed(2).replace(/\.?0+$/, "")) + " " + units[unit]
    }

    function reflinkText(): string {
        switch (controller.fsReflink) {
        case "supported": return qsTr("支持（已实际克隆验证）")
        case "unsupported": return qsTr("不支持（已实际尝试失败）")
        }
        return qsTr("未知（尚未在此挂载上尝试过）")
    }


    function clearSnapConfirm(): void {
        root.snapConfirmAction = ""
        root.snapConfirmNumber = 0
    }

    /// Two-step confirm for the destructive snapshot actions: first click
    /// arms this row's button, second click runs it. Browse is unaffected.
    function requestSnapshotAction(action: string, number: int): void {
        if (controller.snapshotBusy)
            return
        if (root.snapConfirmAction === action && root.snapConfirmNumber === number) {
            root.clearSnapConfirm()
            if (action === "delete")
                controller.deleteSnapshot(number)
            else
                controller.rollbackSnapshot(number)
        } else {
            root.snapConfirmAction = action
            root.snapConfirmNumber = number
        }
    }

    function createSnapshotNow(): void {
        if (controller.snapshotBusy)
            return
        controller.createSnapshot(root.snapDescription)
        snapDescInput.text = ""
        root.snapDescription = ""
        root.clearSnapConfirm()
    }
    /// Re-syncs the ACL draft from the latest snapshot. The JSON lands after
    /// `loading` clears, so it gets its own change handler rather than riding
    /// `onLoadingChanged`.
    function syncAclDraft(): void {
        let entries = []
        if (controller.aclEntriesJson !== "") {
            try {
                entries = JSON.parse(controller.aclEntriesJson)
            } catch (error) {
                entries = []
            }
        }
        root.aclDraft = entries
        root.draftInheritance = controller.aclInheritance
    }

    /// Replaces one field of one draft entry. The array is reassigned rather
    /// than mutated in place so the Repeater sees the change.
    function updateAclEntry(index: int, key: string, value: var): void {
        const draft = root.aclDraft.slice()
        const entry = Object.assign({}, draft[index])
        entry[key] = value
        draft[index] = entry
        root.aclDraft = draft
    }

    function removeAclEntry(index: int): void {
        const draft = root.aclDraft.slice()
        draft.splice(index, 1)
        root.aclDraft = draft
    }

    function addAclEntry(): void {
        const name = root.aclNewName.trim()
        if (name === "")
            return
        // A new entry carries the typed name; the core resolves it. Existing
        // entries echo their stable id back instead (see saveAcl).
        const principal = root.aclWindows
            ? name
            : (root.aclNewKind === "user" ? "user:" : "group:") + name
        root.aclDraft = root.aclDraft.concat([{
            principal: principal,
            id: "",
            allow: root.aclWindows ? root.aclNewAllow : true,
            rights: root.aclNewRights,
            rightsText: "",
            inherited: false,
            editable: true
        }])
        root.aclNewName = ""
        aclNameField.text = ""
    }

    /// Writes the draft's explicit entries back. Inherited and base entries
    /// are shown but never sent: the core keeps them itself.
    function saveAcl(): void {
        const specs = []
        for (let index = 0; index < root.aclDraft.length; index += 1) {
            const entry = root.aclDraft[index]
            if (!entry.editable || entry.inherited)
                continue
            specs.push({
                principal: entry.id !== "" ? entry.id : entry.principal,
                allow: entry.allow,
                rights: entry.rights
            })
        }
        controller.saveAcl(JSON.stringify(specs), root.draftInheritance)
    }

    /// The preset labels differ per platform: Windows speaks Explorer's
    /// read/modify/full control, POSIX speaks the rwx triplets.
    function aclRightsLabel(preset: string): string {
        if (root.aclWindows) {
            switch (preset) {
            case "read": return qsTr("读取")
            case "modify": return qsTr("修改")
            case "full": return qsTr("完全控制")
            }
        } else {
            switch (preset) {
            case "read": return qsTr("读取")
            case "modify": return qsTr("读写")
            case "full": return qsTr("完全")
            }
        }
        return preset
    }

    function close(): void {
        controller.close()
        root.closeAfterSave = false
        root.saveAclAfterAttributes = false
        root.visible = false
        root.closed()
    }

    /// Stable comparison for ACL drafts: fields the save writes only.
    function aclFingerprint(entries: var): string {
        try {
            return JSON.stringify((entries || []).map(function (entry) {
                return [String(entry.principal || ""), String(entry.id || ""),
                        entry.allow ? true : false, String(entry.rights || "")]
            }))
        } catch (error) {
            return ""
        }
    }

    function pad2(n: int): string { return n < 10 ? "0" + n : String(n) }

    function formatLocalTime(ms: real): string {
        if (!(ms >= 0))
            return ""
        const d = new Date(ms)
        return d.getFullYear() + "-" + root.pad2(d.getMonth() + 1) + "-" + root.pad2(d.getDate())
            + " " + root.pad2(d.getHours()) + ":" + root.pad2(d.getMinutes()) + ":" + root.pad2(d.getSeconds())
    }

    function parseLocalTime(text: string): real {
        const m = /^(\d{4})-(\d{2})-(\d{2})(?:[ T](\d{2}):(\d{2})(?::(\d{2}))?)?$/.exec(String(text).trim())
        if (!m)
            return -1
        const d = new Date(
            parseInt(m[1], 10),
            parseInt(m[2], 10) - 1,
            parseInt(m[3], 10),
            m[4] ? parseInt(m[4], 10) : 0,
            m[5] ? parseInt(m[5], 10) : 0,
            m[6] ? parseInt(m[6], 10) : 0
        )
        return isNaN(d.getTime()) ? -1 : d.getTime()
    }

    function syncTimestampInputs(): void {
        if (createdInput.text !== root.draftCreatedText)
            createdInput.text = root.draftCreatedText
        if (detailsCreatedInput.text !== root.draftCreatedText)
            detailsCreatedInput.text = root.draftCreatedText
        if (modifiedInput.text !== root.draftModifiedText)
            modifiedInput.text = root.draftModifiedText
        if (detailsModifiedInput.text !== root.draftModifiedText)
            detailsModifiedInput.text = root.draftModifiedText
        if (accessedInput.text !== root.draftAccessedText)
            accessedInput.text = root.draftAccessedText
        if (detailsAccessedInput.text !== root.draftAccessedText)
            detailsAccessedInput.text = root.draftAccessedText
    }

    function syncSymlinkInputs(): void {
        if (symlinkField.text !== root.draftSymlinkTarget)
            symlinkField.text = root.draftSymlinkTarget
        if (detailsSymlinkField.text !== root.draftSymlinkTarget)
            detailsSymlinkField.text = root.draftSymlinkTarget
    }

    function syncDraftFromController(): void {
        root.draftMode = controller.mode
        root.draftUser = controller.userName
        root.draftGroup = controller.groupName
        root.draftReadOnly = controller.readOnly
        root.draftHidden = controller.hidden
        root.draftArchive = controller.archive
        root.draftSystem = controller.system
        root.draftSymlinkTarget = controller.targetText
        root.draftCreatedText = root.formatLocalTime(controller.createdMs)
        root.draftModifiedText = root.formatLocalTime(controller.modifiedMs)
        root.draftAccessedText = root.formatLocalTime(controller.accessedMs)
        userField.text = controller.userName
        groupField.text = controller.groupName
        root.syncSymlinkInputs()
        root.syncTimestampInputs()
    }

    /// One commit path for OK and Apply. Every dirty page is written; only OK
    /// closes the sheet once the last write lands.
    function commit(closeAfter: bool): void {
        if (!root.canSave)
            return
        if (!root.dirty) {
            if (closeAfter)
                root.close()
            return
        }
        root.closeAfterSave = closeAfter
        root.saveAclAfterAttributes = (root.attributesDirty || root.symlinkDirty || root.timestampsDirty) && root.aclDirty
        if (root.attributesDirty || root.symlinkDirty || root.timestampsDirty) {
            const cMs = (root.editingTimestamps && Qt.platform.os !== "linux")
                ? root.parseLocalTime(root.draftCreatedText) : -1
            const mMs = root.editingTimestamps ? root.parseLocalTime(root.draftModifiedText) : -1
            const aMs = root.editingTimestamps ? root.parseLocalTime(root.draftAccessedText) : -1
            controller.saveWithExtras(root.draftMode, root.draftUser, root.draftGroup,
                                      root.draftReadOnly, root.draftHidden, root.draftArchive,
                                      root.draftSystem, root.recursive,
                                      cMs, mMs, aMs,
                                      root.symlinkDirty ? root.draftSymlinkTarget.trim() : "")
        } else {
            root.saveAcl()
        }
    }

    function save(): void {
        root.commit(true)
    }

    function apply(): void {
        root.commit(false)
    }

    function copyValue(text: string): void {
        if (text !== "" && Workspace.copyText(text))
            root.copiedAlgorithm = text
        copyTimer.restart()
    }

    Timer {
        id: copyTimer
        interval: 1600
        onTriggered: root.copiedAlgorithm = ""
    }

    PropertiesController {
        id: controller
    }

    Connections {
        target: controller

        // `loading` is cleared once the snapshot is complete; that is the one
        // moment the draft can be taken from it.
        function onLoadingChanged(): void {
            if (controller.loading)
                return
            root.syncDraftFromController()
        }

        function onAclEntriesJsonChanged(): void {
            root.syncAclDraft()
        }

        function onFsAvailableChanged(): void {
            if (!controller.fsAvailable || !root.scrollToFilesystemOnLoad)
                return
            root.scrollToFilesystemOnLoad = false
            Qt.callLater(function () {
                if (root.visible && root.tab === "details") {
                    detailsFlick.contentY = Math.max(0, Math.min(
                        Math.max(0, detailsFlick.contentHeight - detailsFlick.height),
                        fsColumn.y - 12))
                }
            })
        }

        function onSaved(): void {
            root.changed()
            if (root.saveAclAfterAttributes) {
                root.saveAclAfterAttributes = false
                root.saveAcl()
                return
            }
            root.syncDraftFromController()
            if (root.closeAfterSave) {
                root.closeAfterSave = false
                root.close()
            }
        }

        function onSaveFailed(message: string): void {
            root.closeAfterSave = false
            root.saveAclAfterAttributes = false
        }
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(600, root.width - 40)
        panelHeight: Math.min(620, root.height - 48)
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
                title: controller.name !== ""
                    ? qsTr("%1 属性").arg(controller.name) : qsTr("属性")
                subtitle: controller.loading ? qsTr("正在读取…")
                    : Localize.message(controller.kindText)
                      + (controller.location !== "" ? " · " + controller.location : "")
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 12 }

            // Win32 property-sheet order: General, (POSIX) Permissions,
            // Security, then Details. Extra platform facts live inside Details
            // as sections rather than as their own tabs.
            Row {
                id: tabBar
                width: parent.width
                height: Theme.controlMd
                spacing: 18

                Repeater {
                    model: {
                        const tabs = [{ key: "general", label: qsTr("常规") }]
                        if (controller.platformKind === "unix" && controller.editable)
                            tabs.push({ key: "permissions", label: qsTr("权限") })
                        if (controller.aclSupported && !controller.remote)
                            tabs.push({ key: "security", label: qsTr("安全") })
                        tabs.push({ key: "details", label: qsTr("详细信息") })
                        return tabs
                    }

                    delegate: Item {
                        id: tabItem
                        required property var modelData
                        width: tabLabel.width
                        height: tabBar.height

                        Text {
                            id: tabLabel
                            anchors.centerIn: parent
                            text: tabItem.modelData.label
                            color: root.tab === tabItem.modelData.key
                                ? root.textColor : root.mutedColor
                            font.pixelSize: Theme.typeCaption
                            font.weight: root.tab === tabItem.modelData.key
                                ? Font.Medium : Font.Normal
                        }

                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            height: 3
                            radius: Theme.radiusFull
                            // The current tab is a position, not a control: it
                            // keeps the same signal track as the window's tabs
                            // instead of following the system accent.
                            color: Theme.accent
                            visible: root.tab === tabItem.modelData.key
                        }

                        /// The tabs are a page list for a reader too; until
                        /// now they were pointer-only.
                        Accessible.role: Accessible.PageTab
                        Accessible.name: tabItem.modelData.label
                        Accessible.selectable: true
                        Accessible.selected: root.tab === tabItem.modelData.key
                        Accessible.onPressAction: root.tab = tabItem.modelData.key

                        MouseArea {
                            anchors.fill: parent
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.tab = tabItem.modelData.key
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

            Item {
                id: content
                width: parent.width
                // Whatever the rows above and the footer leave over. Reading
                // `y` back is safe: the Column owns it, this only measures it.
                height: Math.max(120, parent.height - y - 32 - 6 - 16)
                clip: true

                // ---- General -------------------------------------------------
                // Win32 property-sheet shape: icon and name at the top, the
                // file's facts in a two-column table below, and the DOS
                // attributes on this page instead of under a separate tab.
                Flickable {
                    id: generalFlick
                    width: parent.width
                    height: parent.height
                    visible: root.tab === "general"
                    contentWidth: width
                    contentHeight: generalColumn.height
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds

                    Column {
                        id: generalColumn
                        width: generalFlick.width
                        spacing: 0

                        Row {
                            width: parent.width
                            spacing: 14

                            FileIcon {
                                edge: 56
                                category: controller.category
                                path: root.path
                                outline: Theme.inkSecondary
                            }

                            Text {
                                width: parent.width - 70
                                anchors.verticalCenter: parent.verticalCenter
                                text: controller.name
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Font.Medium
                                wrapMode: Text.WrapAtWordBoundaryOrAnywhere
                                maximumLineCount: 2
                                elide: Text.ElideRight
                            }
                        }

                        Item { width: 1; height: 12 }

                        InfoRow { label: qsTr("类型"); value: Localize.message(controller.kindText) }
                        InfoRow { label: qsTr("位置"); value: controller.location }
                        InfoRow {
                            label: qsTr("大小")
                            numeric: true
                            value: controller.isDirectory
                                ? (controller.sizeScanText === "" ? "—" : controller.sizeScanText)
                                : controller.sizeText
                        }
                        InfoRow {
                            label: qsTr("占用空间")
                            numeric: true
                            visible: controller.isDirectory
                                && controller.sizeScanAllocatedText !== ""
                            value: controller.sizeScanAllocatedText
                        }

                        // A folder's size is a scan, not a number `stat` can
                        // give, so it is asked for explicitly and streamed
                        // while it runs.
                        Row {
                            width: parent.width
                            height: controller.isDirectory && !controller.remote ? 30 : 0
                            visible: height > 0
                            spacing: 8

                            Rectangle {
                                width: 96
                                height: Theme.controlSm
                                radius: Theme.radiusSm
                                color: scanMouse.containsMouse
                                    ? Theme.hover : "transparent"
                                border.width: 1
                                border.color: Theme.outlineVariant

                                Text {
                                    anchors.centerIn: parent
                                    text: controller.sizeScanning ? qsTr("取消计算") : qsTr("计算大小")
                                    color: root.accent
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Theme.weightStrong
                                }

                                MouseArea {
                                    id: scanMouse
                                    Accessible.role: Accessible.Button
                                    Accessible.name: controller.sizeScanning ? qsTr("取消计算") : qsTr("计算大小")
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    onClicked: controller.sizeScanning
                                        ? controller.cancelSizeScan()
                                        : controller.startSizeScan()
                                }
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: controller.sizeScanning
                                    ? qsTr("计算中… ") + controller.sizeScanText
                                    : (controller.sizeScanDone ? qsTr("已统计 ") + controller.sizeScanText : "")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                            }
                        }

                        Item { width: 1; height: controller.isDirectory && !controller.remote ? 4 : 0 }

                        InfoRow { label: qsTr("创建时间"); value: controller.createdText; numeric: true; visible: !root.editingTimestamps }
                        InfoRow { label: qsTr("修改时间"); value: controller.modifiedText; numeric: true; visible: !root.editingTimestamps }
                        InfoRow { label: qsTr("访问时间"); value: controller.accessedText; numeric: true; visible: !root.editingTimestamps }

                        Row {
                            width: parent.width
                            height: !controller.remote ? 28 : 0
                            visible: height > 0
                            spacing: 8

                            M3Chip {
                                pill: true
                                label: root.editingTimestamps ? qsTr("取消编辑时间") : qsTr("编辑时间戳")
                                active: root.editingTimestamps
                                tip: qsTr("修改创建、修改或访问时间")
                                onClicked: {
                                    root.editingTimestamps = !root.editingTimestamps
                                    if (root.editingTimestamps) {
                                        root.draftCreatedText = root.formatLocalTime(controller.createdMs)
                                        root.draftModifiedText = root.formatLocalTime(controller.modifiedMs)
                                        root.draftAccessedText = root.formatLocalTime(controller.accessedMs)
                                        root.syncTimestampInputs()
                                    }
                                }
                            }

                            M3Button {
                                visible: root.editingTimestamps
                                size: "sm"
                                variant: "tonal"
                                label: qsTr("设为当前时间")
                                onClicked: {
                                    const nowText = root.formatLocalTime(Date.now())
                                    root.draftModifiedText = nowText
                                    root.draftAccessedText = nowText
                                    if (Qt.platform.os !== "linux")
                                        root.draftCreatedText = nowText
                                    root.syncTimestampInputs()
                                }
                            }
                        }

                        Column {
                            width: parent.width
                            visible: root.editingTimestamps && !controller.remote
                            spacing: 6
                            topPadding: 4
                            bottomPadding: 6

                            M3TextField {
                                id: createdInput
                                width: parent.width
                                visible: Qt.platform.os !== "linux"
                                label: qsTr("创建时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("创建时间")
                                onTextChanged: {
                                    root.draftCreatedText = text
                                    if (detailsCreatedInput.text !== text)
                                        detailsCreatedInput.text = text
                                }
                            }

                            M3TextField {
                                id: modifiedInput
                                width: parent.width
                                label: qsTr("修改时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("修改时间")
                                onTextChanged: {
                                    root.draftModifiedText = text
                                    if (detailsModifiedInput.text !== text)
                                        detailsModifiedInput.text = text
                                }
                            }

                            M3TextField {
                                id: accessedInput
                                width: parent.width
                                label: qsTr("访问时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("访问时间")
                                onTextChanged: {
                                    root.draftAccessedText = text
                                    if (detailsAccessedInput.text !== text)
                                        detailsAccessedInput.text = text
                                }
                            }
                        }

                        InfoRow {
                            label: qsTr("链接目标")
                            value: controller.targetText
                            visible: controller.isSymlink && controller.remote && controller.targetText !== ""
                        }

                        M3TextField {
                            id: symlinkField
                            width: parent.width
                            visible: controller.isSymlink && !controller.remote
                            label: qsTr("链接目标（可编辑）")
                            mono: true
                            accessibleName: qsTr("符号链接目标")
                            onTextChanged: {
                                root.draftSymlinkTarget = text
                                if (detailsSymlinkField.text !== text)
                                    detailsSymlinkField.text = text
                            }
                        }

                        // Win32 keeps the DOS attribute checkboxes on General.
                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                            visible: controller.platformKind === "windows" && controller.editable
                        }

                        Item {
                            width: 1
                            height: 10
                            visible: controller.platformKind === "windows" && controller.editable
                        }

                        Text {
                            width: parent.width
                            visible: controller.platformKind === "windows" && controller.editable
                            text: qsTr("属性")
                            color: root.textColor
                            font.pixelSize: Theme.typeBody
                            font.weight: Font.Medium
                        }

                        Item {
                            width: 1
                            height: 6
                            visible: controller.platformKind === "windows" && controller.editable
                        }

                        Row {
                            width: parent.width
                            height: Theme.controlSm
                            spacing: 28
                            visible: controller.platformKind === "windows" && controller.editable

                            M3CheckBox {
                                label: qsTr("只读")
                                checked: root.draftReadOnly
                                onToggled: root.draftReadOnly = !root.draftReadOnly
                            }
                            M3CheckBox {
                                label: qsTr("隐藏")
                                checked: root.draftHidden
                                onToggled: root.draftHidden = !root.draftHidden
                            }
                        }

                        Item {
                            width: 1
                            height: 6
                            visible: controller.platformKind === "windows" && controller.editable
                        }

                        Row {
                            width: parent.width
                            height: Theme.controlSm
                            spacing: 28
                            visible: controller.platformKind === "windows" && controller.editable

                            M3CheckBox {
                                label: qsTr("存档")
                                checked: root.draftArchive
                                onToggled: root.draftArchive = !root.draftArchive
                            }
                            M3CheckBox {
                                label: qsTr("系统")
                                checked: root.draftSystem
                                onToggled: root.draftSystem = !root.draftSystem
                            }
                        }

                        Item { width: 1; height: 4 }
                    }
                }

                // ---- POSIX permissions ---------------------------------------
                Column {
                    width: parent.width
                    visible: root.tab === "permissions"
                    spacing: 0

                    Row {
                        width: parent.width
                        height: Theme.controlSm

                        Item { width: 70; height: 1 }
                        Text { width: 90; text: qsTr("用户"); color: root.mutedColor; font.pixelSize: Theme.typeMicro }
                        Text { width: 90; text: qsTr("组"); color: root.mutedColor; font.pixelSize: Theme.typeMicro }
                        Text { width: 90; text: qsTr("其他"); color: root.mutedColor; font.pixelSize: Theme.typeMicro }
                    }

                    PermissionRow {
                        label: qsTr("读取")
                        bit: 0o400
                    }
                    PermissionRow {
                        label: qsTr("写入")
                        bit: 0o200
                    }
                    PermissionRow {
                        label: qsTr("执行")
                        bit: 0o100
                    }

                    Item { width: 1; height: 6 }

                    Row {
                        width: parent.width
                        height: Theme.controlSm
                        spacing: 14

                        M3CheckBox {
                            label: "setuid"
                            checked: (root.draftMode & 0o4000) !== 0
                            onToggled: root.draftMode = root.draftMode ^ 0o4000
                        }
                        M3CheckBox {
                            label: "setgid"
                            checked: (root.draftMode & 0o2000) !== 0
                            onToggled: root.draftMode = root.draftMode ^ 0o2000
                        }
                        M3CheckBox {
                            label: "sticky"
                            checked: (root.draftMode & 0o1000) !== 0
                            onToggled: root.draftMode = root.draftMode ^ 0o1000
                        }
                    }

                    Item { width: 1; height: 10 }

                    Row {
                        width: parent.width
                        height: Theme.controlLg
                        spacing: 10

                        Text {
                            width: 70
                            anchors.verticalCenter: parent.verticalCenter
                            text: qsTr("所有者")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }

                        /// Owner and group are one decision about a file's
                        /// ownership, so they share one connected group.
                        M3FieldGroup {
                            M3TextField {
                                id: userField
                                width: 150
                                placeholder: qsTr("用户名或 uid")
                                onEdited: root.draftUser = userField.text
                            }

                            M3TextField {
                                id: groupField
                                width: 150
                                placeholder: qsTr("组名或 gid")
                                onEdited: root.draftGroup = groupField.text
                            }
                        }
                    }

                    Item {
                        width: 1
                        height: 10
                        visible: controller.unixImmutable || controller.unixAppendOnly
                            || controller.unixHasExtendedAcl || controller.unixSelinuxContext !== ""
                    }

                    Rectangle {
                        width: parent.width
                        height: unixFlagsCol.height + 16
                        radius: Theme.radiusSm
                        color: (controller.unixImmutable || controller.unixAppendOnly)
                            ? Qt.rgba(root.dangerColor.r, root.dangerColor.g, root.dangerColor.b, 0.12) : Theme.inset
                        border.width: 1
                        border.color: (controller.unixImmutable || controller.unixAppendOnly)
                            ? Qt.rgba(root.dangerColor.r, root.dangerColor.g, root.dangerColor.b, 0.45) : root.hairline
                        visible: controller.unixImmutable || controller.unixAppendOnly
                            || controller.unixHasExtendedAcl || controller.unixSelinuxContext !== ""

                        Column {
                            id: unixFlagsCol
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.margins: 10
                            spacing: 4

                            Text {
                                width: parent.width
                                visible: controller.unixImmutable || controller.unixAppendOnly
                                text: controller.unixImmutable && controller.unixAppendOnly
                                    ? qsTr("内核标记：不可修改 (+i)、仅追加 (+a) — 修改或删除将被阻止")
                                    : (controller.unixImmutable
                                        ? qsTr("内核标记：不可修改 (+i) — 修改、重命名或删除将被阻止")
                                        : qsTr("内核标记：仅追加 (+a) — 仅允许追加写入，禁止删除或覆盖"))
                                color: root.dangerColor
                                font.pixelSize: Theme.typeMicro
                                font.weight: Theme.weightStrong
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                width: parent.width
                                visible: controller.unixHasExtendedAcl
                                text: qsTr("已启用扩展 POSIX ACL（实际访问权限可能与基础 rwx 位不同，请查看“安全”标签页）")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                width: parent.width
                                visible: controller.unixSelinuxContext !== ""
                                text: qsTr("SELinux 上下文：%1").arg(controller.unixSelinuxContext)
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                font.family: Theme.monoFamily
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }
                }

                // ---- ACL editor ----------------------------------------------
                // Windows DACL or Linux POSIX ACL, whichever the platform
                // reads. Inherited ACEs and the POSIX base entries are shown
                // but stay read-only here; the mode tab owns the base bits.
                Flickable {
                    id: securityFlick
                    width: parent.width
                    height: parent.height
                    visible: root.tab === "security"
                    contentWidth: width
                    contentHeight: securityColumn.height
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds

                    Column {
                        id: securityColumn
                        width: securityFlick.width
                        spacing: 8

                        Text {
                            width: parent.width
                            visible: controller.aclOwner !== ""
                            text: qsTr("所有者：") + controller.aclOwner
                                + (controller.aclGroup !== ""
                                    ? qsTr("　组：") + controller.aclGroup : "")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            wrapMode: Text.WordWrap
                        }

                        M3CheckBox {
                            label: qsTr("从父项继承权限")
                            visible: root.aclWindows
                            checked: root.draftInheritance
                            onToggled: root.draftInheritance = !root.draftInheritance
                        }

                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                        }

                        Repeater {
                            model: root.aclDraft

                            delegate: AclRow {}
                        }

                        Text {
                            width: parent.width
                            visible: root.aclDraft.length === 0
                            text: qsTr("没有访问控制条目")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }

                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                        }

                        // The add form: a name, the verb (Windows) or the
                        // principal kind (POSIX), and a rights preset.
                        Item {
                            width: parent.width
                            height: Theme.controlLg

                            Rectangle {
                                id: aclAddButton
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                width: 56
                                height: Theme.controlMd
                                radius: Theme.radiusSm
                                color: !aclAddMouse.enabled ? Theme.inset
                                    : (aclAddMouse.containsMouse ? Theme.accentHover : Theme.accent)

                                Text {
                                    anchors.centerIn: parent
                                    text: qsTr("添加")
                                    color: aclAddMouse.enabled ? Theme.inkOnAccent : root.mutedColor
                                    font.pixelSize: Theme.typeCaption
                                }

                                MouseArea {
                                    id: aclAddMouse
                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("添加")
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    enabled: root.aclNewName.trim() !== ""
                                    onClicked: root.addAclEntry()
                                }
                            }

                            Row {
                                anchors.left: parent.left
                                anchors.right: aclAddButton.left
                                anchors.rightMargin: 8
                                height: parent.height
                                spacing: 8

                                Item {
                                    visible: !root.aclWindows
                                    width: aclKindRow.width
                                    height: parent.height
                                    Row {
                                        id: aclKindRow
                                        anchors.centerIn: parent
                                        spacing: 6
                                        AclChip {
                                            label: qsTr("用户")
                                            selected: root.aclNewKind === "user"
                                            onClicked: root.aclNewKind = "user"
                                        }
                                        AclChip {
                                            label: qsTr("组")
                                            selected: root.aclNewKind === "group"
                                            onClicked: root.aclNewKind = "group"
                                        }
                                    }
                                }

                                M3TextField {
                                    id: aclNameField
                                    width: root.aclWindows ? 170 : 150
                                    placeholder: root.aclWindows
                                        ? qsTr("用户或组名") : qsTr("名称或 ID")
                                    onEdited: root.aclNewName = aclNameField.text
                                }

                                Item {
                                    visible: root.aclWindows
                                    width: aclVerbRow.width
                                    height: parent.height
                                    Row {
                                        id: aclVerbRow
                                        anchors.centerIn: parent
                                        spacing: 6
                                        AclChip {
                                            label: qsTr("允许")
                                            selected: root.aclNewAllow
                                            onClicked: root.aclNewAllow = true
                                        }
                                        AclChip {
                                            label: qsTr("拒绝")
                                            selected: !root.aclNewAllow
                                            danger: true
                                            onClicked: root.aclNewAllow = false
                                        }
                                    }
                                }

                                Item {
                                    width: aclNewRightsRow.width
                                    height: parent.height
                                    Row {
                                        id: aclNewRightsRow
                                        anchors.centerIn: parent
                                        spacing: 6
                                        AclChip {
                                            label: root.aclRightsLabel("read")
                                            selected: root.aclNewRights === "read"
                                            onClicked: root.aclNewRights = "read"
                                        }
                                        AclChip {
                                            label: root.aclRightsLabel("modify")
                                            selected: root.aclNewRights === "modify"
                                            onClicked: root.aclNewRights = "modify"
                                        }
                                        AclChip {
                                            label: root.aclRightsLabel("full")
                                            selected: root.aclNewRights === "full"
                                            onClicked: root.aclNewRights = "full"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // ---- Details -------------------------------------------------
                // Win32's Details page: one scrollable property table. The
                // file's core facts sit on top; platform-specific extras
                // (Authenticode, checksums, Linux mount facts) follow as
                // sections and disappear where the platform has no data.
                Flickable {
                    id: detailsFlick
                    width: parent.width
                    height: parent.height
                    visible: root.tab === "details"
                    contentWidth: width
                    contentHeight: detailsColumn.height
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds

                    Column {
                        id: detailsColumn
                        width: detailsFlick.width
                        spacing: 8

                        Text {
                            width: parent.width
                            text: qsTr("文件")
                            color: root.textColor
                            font.pixelSize: Theme.typeBody
                            font.weight: Font.Medium
                        }

                        InfoRow { label: qsTr("名称"); value: controller.name }
                        InfoRow { label: qsTr("类型"); value: Localize.message(controller.kindText) }
                        InfoRow { label: qsTr("位置"); value: controller.location }
                        InfoRow { label: qsTr("完整路径"); value: controller.path }
                        InfoRow {
                            label: qsTr("大小")
                            numeric: true
                            value: controller.isDirectory
                                ? (controller.sizeScanText === "" ? "—" : controller.sizeScanText)
                                : controller.sizeText
                        }
                        InfoRow {
                            label: qsTr("占用空间")
                            numeric: true
                            visible: controller.isDirectory
                                && controller.sizeScanAllocatedText !== ""
                            value: controller.sizeScanAllocatedText
                        }
                        InfoRow { label: qsTr("创建时间"); value: controller.createdText; numeric: true; visible: !root.editingTimestamps }
                        InfoRow { label: qsTr("修改时间"); value: controller.modifiedText; numeric: true; visible: !root.editingTimestamps }
                        InfoRow { label: qsTr("访问时间"); value: controller.accessedText; numeric: true; visible: !root.editingTimestamps }

                        Row {
                            width: parent.width
                            height: !controller.remote ? 28 : 0
                            visible: height > 0
                            spacing: 8

                            M3Chip {
                                pill: true
                                label: root.editingTimestamps ? qsTr("取消编辑时间") : qsTr("编辑时间戳")
                                active: root.editingTimestamps
                                tip: qsTr("修改创建、修改或访问时间")
                                onClicked: {
                                    root.editingTimestamps = !root.editingTimestamps
                                    if (root.editingTimestamps) {
                                        root.draftCreatedText = root.formatLocalTime(controller.createdMs)
                                        root.draftModifiedText = root.formatLocalTime(controller.modifiedMs)
                                        root.draftAccessedText = root.formatLocalTime(controller.accessedMs)
                                        root.syncTimestampInputs()
                                    }
                                }
                            }

                            M3Button {
                                visible: root.editingTimestamps
                                size: "sm"
                                variant: "tonal"
                                label: qsTr("设为当前时间")
                                onClicked: {
                                    const nowText = root.formatLocalTime(Date.now())
                                    root.draftModifiedText = nowText
                                    root.draftAccessedText = nowText
                                    if (Qt.platform.os !== "linux")
                                        root.draftCreatedText = nowText
                                    root.syncTimestampInputs()
                                }
                            }
                        }

                        Column {
                            width: parent.width
                            visible: root.editingTimestamps && !controller.remote
                            spacing: 6
                            topPadding: 4
                            bottomPadding: 6

                            M3TextField {
                                id: detailsCreatedInput
                                width: parent.width
                                visible: Qt.platform.os !== "linux"
                                label: qsTr("创建时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("创建时间")
                                onTextChanged: {
                                    root.draftCreatedText = text
                                    if (createdInput.text !== text)
                                        createdInput.text = text
                                }
                            }

                            M3TextField {
                                id: detailsModifiedInput
                                width: parent.width
                                label: qsTr("修改时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("修改时间")
                                onTextChanged: {
                                    root.draftModifiedText = text
                                    if (modifiedInput.text !== text)
                                        modifiedInput.text = text
                                }
                            }

                            M3TextField {
                                id: detailsAccessedInput
                                width: parent.width
                                label: qsTr("访问时间 (YYYY-MM-DD HH:MM:SS)")
                                mono: true
                                accessibleName: qsTr("访问时间")
                                onTextChanged: {
                                    root.draftAccessedText = text
                                    if (accessedInput.text !== text)
                                        accessedInput.text = text
                                }
                            }
                        }

                        InfoRow {
                            label: qsTr("链接目标")
                            value: controller.targetText
                            visible: controller.isSymlink && controller.remote && controller.targetText !== ""
                        }

                        M3TextField {
                            id: detailsSymlinkField
                            width: parent.width
                            visible: controller.isSymlink && !controller.remote
                            label: qsTr("链接目标（可编辑）")
                            mono: true
                            accessibleName: qsTr("符号链接目标")
                            onTextChanged: {
                                root.draftSymlinkTarget = text
                                if (symlinkField.text !== text)
                                    symlinkField.text = text
                            }
                        }
                        InfoRow {
                            label: qsTr("所有者")
                            value: controller.aclOwner
                            visible: controller.aclOwner !== ""
                        }
                        InfoRow {
                            label: qsTr("组")
                            value: controller.aclGroup
                            visible: controller.aclGroup !== ""
                        }
                        InfoRow {
                            label: qsTr("文件属性")
                            visible: controller.unixImmutable || controller.unixAppendOnly
                            value: controller.unixImmutable && controller.unixAppendOnly
                                ? qsTr("不可修改 (+i), 仅追加 (+a)")
                                : (controller.unixImmutable ? qsTr("不可修改 (+i)") : qsTr("仅追加 (+a)"))
                        }
                        InfoRow {
                            label: qsTr("SELinux")
                            visible: controller.unixSelinuxContext !== ""
                            value: controller.unixSelinuxContext
                        }
                        InfoRow {
                            label: qsTr("扩展 ACL")
                            visible: controller.unixAclSummary !== ""
                            value: controller.unixAclSummary
                        }

                        // ---- Authenticode ------------------------------------
                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                            visible: controller.signatureSupported && !controller.remote
                                && !controller.isDirectory
                        }

                        Column {
                            width: parent.width
                            visible: controller.signatureSupported && !controller.remote
                                && !controller.isDirectory
                            spacing: 0

                            Text {
                                width: parent.width
                                text: qsTr("数字签名")
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Font.Medium
                            }

                            Item { width: 1; height: 4 }

                            InfoRow {
                                label: qsTr("状态")
                                value: root.signatureStatusText()
                            }
                            InfoRow {
                                label: qsTr("签名者")
                                value: controller.signatureSigner
                                visible: controller.signatureSigner !== ""
                            }
                            InfoRow {
                                label: qsTr("颁发者")
                                value: controller.signatureIssuer
                                visible: controller.signatureIssuer !== ""
                            }
                            Text {
                                width: parent.width
                                visible: controller.signatureDetail !== ""
                                text: Localize.message(controller.signatureDetail)
                                color: controller.signatureStatus === "valid"
                                    ? root.mutedColor : root.dangerColor
                                font.pixelSize: Theme.typeMicro
                                wrapMode: Text.WordWrap
                            }
                        }

                        // ---- Filesystem --------------------------------------
                        // Linux mount facts (round 3 step 3): read from mountinfo +
                        // statvfs by the controller. Snapshot writes go through the
                        // controller's Snapper actions; every destructive one is a
                        // two-step confirm and Snapper itself asks for authorization.
                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                            visible: controller.fsAvailable
                        }

                        Column {
                            id: fsColumn
                            width: parent.width
                            visible: controller.fsAvailable
                            spacing: 0

                            Text {
                                width: parent.width
                                text: qsTr("文件系统")
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Font.Medium
                            }

                            Item { width: 1; height: 4 }

                    InfoRow { label: qsTr("挂载点"); value: controller.fsMountPoint }
                    InfoRow {
                        label: qsTr("文件系统")
                        value: controller.fsSubvolume !== ""
                            ? controller.fsType + " · subvolume " + controller.fsSubvolume
                            : controller.fsType
                    }
                    InfoRow {
                        label: qsTr("来源")
                        visible: controller.fsSource !== ""
                        value: controller.fsSource
                    }
                    InfoRow {
                        label: qsTr("状态")
                        value: (controller.fsReadOnly ? qsTr("只读") : qsTr("读写"))
                            + (controller.fsInSnapshot ? qsTr(" · 快照浏览") : "")
                    }
                    InfoRow {
                        label: qsTr("可用空间")
                        numeric: true
                        visible: controller.fsTotalBytes > 0
                        value: root.fmtBytes(controller.fsAvailableBytes)
                            + " / " + root.fmtBytes(controller.fsTotalBytes)
                    }
                    InfoRow {
                        label: qsTr("inode")
                        numeric: true
                        visible: controller.fsHasInodes
                        value: String(Math.round(controller.fsFilesFree))
                            + " / " + String(Math.round(controller.fsFilesTotal))
                    }
                    InfoRow { label: qsTr("reflink"); value: root.reflinkText() }
                    InfoRow {
                        label: qsTr("Snapper 配置")
                        visible: controller.fsSnapperConfig !== ""
                        value: controller.fsSnapperConfig
                    }

                    Item {
                        width: 1
                        height: 12
                        visible: root.fsSnapshots.length > 0 || root.snapWritable
                    }

                    Text {
                        width: parent.width
                        visible: root.fsSnapshots.length > 0 || root.snapWritable
                        text: qsTr("Snapper 快照")
                        color: root.textColor
                        font.pixelSize: Theme.typeBody
                        font.weight: Font.Medium
                    }

                    Row {
                        width: parent.width
                        height: Theme.controlMd
                        visible: root.snapWritable
                        spacing: 8

                        M3TextField {
                            id: snapDescInput
                            width: parent.width - createSnapBtn.width - 8
                            accessibleName: qsTr("快照说明（可选）")
                            enabled: !controller.snapshotBusy
                            onEdited: root.snapDescription = snapDescInput.text
                        }

                        Item {
                            id: createSnapBtn
                            width: 88
                            height: Theme.controlMd

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("创建快照")
                            Accessible.onPressAction: root.createSnapshotNow()

                            Text {
                                anchors.centerIn: parent
                                text: qsTr("创建快照")
                                color: controller.snapshotBusy ? root.mutedColor : root.textColor
                                font.pixelSize: Theme.typeCaption
                            }

                            MouseArea {
                                id: createSnapMouse
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                enabled: !controller.snapshotBusy
                                onClicked: root.createSnapshotNow()
                            }
                        }
                    }

                    Text {
                        width: parent.width
                        visible: root.snapWritable && root.fsSnapshots.length > 0
                        text: qsTr("恢复会把该快照设为默认，重启后生效，不会覆盖当前系统。删除不可撤销。")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    Repeater {
                        model: root.fsSnapshots

                        delegate: Rectangle {
                            id: snapshotRow
                            required property var modelData
                            readonly property bool confirmingDelete: root.snapConfirmAction === "delete"
                                && root.snapConfirmNumber === modelData.number
                            readonly property bool confirmingRollback: root.snapConfirmAction === "rollback"
                                && root.snapConfirmNumber === modelData.number
                            width: parent.width
                            height: Theme.controlSm
                            radius: Theme.radiusSm
                            color: browseMouse.containsMouse ? Theme.hover : "transparent"
                            border.width: 1
                            border.color: Theme.outlineVariant

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("浏览快照 #%1").arg(modelData.number)
                            Accessible.onPressAction: root.browseRequested(modelData.path)

                            Text {
                                anchors.left: parent.left
                                anchors.leftMargin: 8
                                anchors.right: restoreSnapBtn.left
                                anchors.rightMargin: 8
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("浏览快照 #%1").arg(snapshotRow.modelData.number)
                                color: root.textColor
                                font.pixelSize: Theme.typeCaption
                                elide: Text.ElideRight
                            }

                            MouseArea {
                                id: browseMouse
                                anchors.left: parent.left
                                anchors.right: restoreSnapBtn.left
                                anchors.top: parent.top
                                anchors.bottom: parent.bottom
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.browseRequested(snapshotRow.modelData.path)
                            }

                            Item {
                                id: restoreSnapBtn
                                width: snapshotRow.confirmingRollback ? 112 : 48
                                height: parent.height
                                anchors.right: deleteSnapBtn.left
                                anchors.rightMargin: 8
                                visible: root.snapWritable

                                Accessible.role: Accessible.Button
                                Accessible.name: snapshotRow.confirmingRollback
                                    ? qsTr("确认恢复快照 #%1").arg(snapshotRow.modelData.number)
                                    : qsTr("恢复快照 #%1").arg(snapshotRow.modelData.number)
                                Accessible.onPressAction: root.requestSnapshotAction("rollback", snapshotRow.modelData.number)

                                Text {
                                    anchors.centerIn: parent
                                    text: snapshotRow.confirmingRollback ? qsTr("确认恢复？") : qsTr("恢复")
                                    color: snapshotRow.confirmingRollback ? root.dangerColor : root.textColor
                                    font.pixelSize: Theme.typeCaption
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    cursorShape: Qt.PointingHandCursor
                                    enabled: !controller.snapshotBusy
                                    onClicked: root.requestSnapshotAction("rollback", snapshotRow.modelData.number)
                                }
                            }

                            Item {
                                id: deleteSnapBtn
                                width: snapshotRow.confirmingDelete ? 112 : 48
                                height: parent.height
                                anchors.right: parent.right
                                anchors.rightMargin: 8
                                visible: root.snapWritable

                                Accessible.role: Accessible.Button
                                Accessible.name: snapshotRow.confirmingDelete
                                    ? qsTr("确认删除快照 #%1").arg(snapshotRow.modelData.number)
                                    : qsTr("删除快照 #%1").arg(snapshotRow.modelData.number)
                                Accessible.onPressAction: root.requestSnapshotAction("delete", snapshotRow.modelData.number)

                                Text {
                                    anchors.centerIn: parent
                                    text: snapshotRow.confirmingDelete ? qsTr("确认删除？") : qsTr("删除")
                                    color: snapshotRow.confirmingDelete ? root.dangerColor : root.textColor
                                    font.pixelSize: Theme.typeCaption
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    cursorShape: Qt.PointingHandCursor
                                    enabled: !controller.snapshotBusy
                                    onClicked: root.requestSnapshotAction("delete", snapshotRow.modelData.number)
                                }
                            }
                        }
                    }

                    Text {
                        width: parent.width
                        visible: controller.snapshotBusy
                        text: qsTr("正在执行快照操作，系统可能会提示授权…")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        width: parent.width
                        visible: controller.snapshotError !== ""
                        text: controller.snapshotError
                        color: root.dangerColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    Text {
                        width: parent.width
                        visible: controller.snapshotNotice !== "" && controller.snapshotError === ""
                        text: controller.snapshotNotice
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }
                        }

                        // ---- Checksum ----------------------------------------
                        Rectangle {
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: root.hairline
                            visible: !controller.isDirectory && !controller.remote
                        }

                        Column {
                            width: parent.width
                            visible: !controller.isDirectory && !controller.remote
                            spacing: 8

                            Text {
                                width: parent.width
                                text: qsTr("校验和")
                                color: root.textColor
                                font.pixelSize: Theme.typeBody
                                font.weight: Font.Medium
                            }

                    Text {
                        width: parent.width
                        visible: controller.hashDone || controller.hashing
                        text: controller.hashDone
                            ? qsTr("校验值已计算完成。")
                            : qsTr("正在计算校验值…")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    ChecksumRow {
                        algorithm: "MD5"
                        value: controller.hashMd5
                    }
                    ChecksumRow {
                        algorithm: "SHA-1"
                        value: controller.hashSha1
                    }
                    ChecksumRow {
                        algorithm: "SHA-256"
                        value: controller.hashSha256
                    }

                    M3TextField {
                        id: expectedInput
                        width: parent.width
                        mono: true
                        accessibleName: qsTr("期望的校验值")
                        placeholder: qsTr("粘贴已知的 MD5 / SHA-1 / SHA-256 以比对")
                        onEdited: root.expectedHash = expectedInput.text
                    }

                    Text {
                        width: parent.width
                        visible: root.expectedHash.trim() !== ""
                        text: {
                            if (root.expectedHash.trim() === "")
                                return ""
                            if (!controller.hashDone)
                                return qsTr("点击“开始校验”后比对")
                            if (root.expectedMatches)
                                return qsTr("与 %1 校验值相同").arg(root.expectedMatch)
                            return qsTr("与任何校验值都不匹配")
                        }
                        color: root.expectedMatches ? Theme.success
                            : (controller.hashDone ? root.dangerColor : root.mutedColor)
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    Rectangle {
                        width: parent.width
                        height: 3
                        // Capsule: half the height, not one of the four corner
                        // steps — a bar has no corners to round.
                        radius: height / 2
                        visible: controller.hashing
                        color: Theme.hairline

                        Rectangle {
                            height: parent.height
                            radius: parent.radius
                            width: parent.width * controller.hashProgress
                            color: root.accent
                        }
                    }

                    Text {
                        width: parent.width
                        visible: controller.hashError !== ""
                        text: controller.hashError
                        color: root.dangerColor
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.WordWrap
                    }

                    Row {
                        width: parent.width
                        height: Theme.controlMd
                        spacing: 8

                        Rectangle {
                            width: 96
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: hashMouse.containsMouse ? Theme.accentHover : Theme.accent

                            Text {
                                anchors.centerIn: parent
                                text: controller.hashing ? qsTr("取消") : qsTr("开始校验")
                                color: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                            }

                            MouseArea {
                                id: hashMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: controller.hashing ? qsTr("取消校验") : qsTr("开始校验")
                                anchors.fill: parent
                                hoverEnabled: true
                                onClicked: controller.hashing
                                    ? controller.cancelHashing()
                                    : controller.startHashing()
                            }
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.copiedAlgorithm !== "" ? qsTr("已复制") : ""
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }
                    }
                        }
                    }
                }

                ScrollBar {
                    target: root.tab === "general" ? generalFlick
                        : (root.tab === "security" ? securityFlick
                            : (root.tab === "details" ? detailsFlick : null))
                    anchors.right: parent.right
                    anchors.rightMargin: 2
                    y: 0
                }
            }

            // ---- Footer ------------------------------------------------------
            Item {
                width: parent.width
                height: Theme.controlLg

                M3CheckBox {
                    id: recursiveToggle
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    width: 180
                    height: parent.height
                    label: qsTr("应用于所有子项目")
                    checked: root.recursive
                    // The ACL write is per-entry; recursion belongs to the
                    // mode and attribute editors only.
                    visible: controller.isDirectory && controller.editable
                             && (root.tab === "permissions"
                                 || (root.tab === "general"
                                     && (controller.platformKind === "windows"
                                         || root.editingTimestamps)))
                    enabled: visible
                    onToggled: root.recursive = !root.recursive
                }

                Row {
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 8

                    M3Button {
                        visible: root.canEditSomething
                        size: "lg"
                        variant: "quiet"
                        label: qsTr("取消")
                        onClicked: root.close()
                    }
                    M3Button {
                        visible: root.canEditSomething
                        size: "lg"
                        variant: "tonal"
                        label: qsTr("应用")
                        enabled: root.canApply
                        onClicked: root.apply()
                    }
                    M3Button {
                        visible: root.canEditSomething
                        size: "lg"
                        variant: "primary"
                        label: controller.saving ? qsTr("保存中…") : qsTr("确定")
                        enabled: root.canSave
                        onClicked: root.save()
                    }
                    M3Button {
                        visible: !root.canEditSomething
                        size: "lg"
                        variant: "quiet"
                        label: qsTr("关闭")
                        onClicked: root.close()
                    }
                }
            }

            Item { width: 1; height: 4 }

            Text {
                width: parent.width
                height: (root.errorMessage !== "" || controller.saveNotice !== "") ? 16 : 0
                visible: height > 0
                text: root.errorMessage !== "" ? root.errorMessage : Localize.message(controller.saveNotice)
                color: root.errorMessage !== "" ? root.dangerColor : Theme.success
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideRight
            }
        }
    }

    /// The first failure worth showing, whichever half produced it.
    readonly property string errorMessage: controller.error !== ""
        ? Localize.message(controller.error) : Localize.message(controller.saveError)

    // ---- Inline components ------------------------------------------------

    /// `标签   值`, one row of the metadata table.
    component InfoRow: Item {
        id: row

        property string label: ""
        property string value: ""
        /// Sizes and timestamps: tabular figures, so the column does not
        /// reflow between two entries (§6.2.3).
        property bool numeric: false

        width: parent ? parent.width : 0
        height: row.visible ? 26 : 0

        Text {
            x: 0
            width: 70
            anchors.verticalCenter: parent.verticalCenter
            text: row.label
            // Labels carry the field name only, so they sit back at `inkTertiary`
            // while the value keeps full `ink`: the pair reads as one line,
            // scanned left to right, instead of as two competing columns.
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
        }

        Text {
            anchors.left: parent.left
            anchors.leftMargin: 70
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            text: row.value
            color: root.textColor
            font.pixelSize: Theme.typeBody
            font.features: row.numeric ? ({ "tnum": 1 }) : ({})
            elide: Text.ElideMiddle
        }
    }

    /// One permission bit for the user, the group and everyone else at once.
    /// `bit` is the user triplet's value; the other two columns shift it.
    component PermissionRow: Item {
        id: permission

        property string label: ""
        property int bit: 0

        width: parent ? parent.width : 0
        height: Theme.controlMd

        Text {
            width: 70
            anchors.verticalCenter: parent.verticalCenter
            text: permission.label
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
        }

        M3CheckBox {
            x: 70
            anchors.verticalCenter: parent.verticalCenter
            width: 90
            showLabel: false
            accessibleName: permission.label + " · " + qsTr("用户")
            checked: (root.draftMode & permission.bit) !== 0
            onToggled: root.draftMode = root.draftMode ^ permission.bit
        }
        M3CheckBox {
            x: 160
            anchors.verticalCenter: parent.verticalCenter
            width: 90
            showLabel: false
            accessibleName: permission.label + " · " + qsTr("组")
            checked: (root.draftMode & (permission.bit >> 3)) !== 0
            onToggled: root.draftMode = root.draftMode ^ (permission.bit >> 3)
        }
        M3CheckBox {
            x: 250
            anchors.verticalCenter: parent.verticalCenter
            width: 90
            showLabel: false
            accessibleName: permission.label + " · " + qsTr("其他")
            checked: (root.draftMode & (permission.bit >> 6)) !== 0
            onToggled: root.draftMode = root.draftMode ^ (permission.bit >> 6)
        }
    }

    /// One selectable chip in the ACL editor: a rights preset, a verb or a
    /// principal kind. It is the shared chip (`M3Chip.qml`) in the status
    /// band's 24 dp, and its mutually exclusive choice reads from the check it
    /// leads with, not from the container colour alone. `danger` picks the
    /// destructive tone, which is what a deny entry is.
    component AclChip: M3Chip {
        id: aclChip

        property bool selected: false
        property bool danger: false

        height: Theme.controlSm
        active: aclChip.selected
        tone: aclChip.danger ? "danger" : "neutral"
        available: aclChip.enabled
        Accessible.role: Accessible.RadioButton
    }

    /// One ACL entry. Editable rows offer the verb (Windows), a rights preset
    /// and removal; inherited ACEs and the POSIX base entries show their
    /// platform summary instead. A `custom` entry keeps its mask until a
    /// preset is chosen, so the hint spells out what it currently holds.
    component AclRow: Item {
        id: aclRow

        required property var modelData
        required property int index

        readonly property var entry: aclRow.modelData
        readonly property bool canEdit: aclRow.entry.editable && !aclRow.entry.inherited
        readonly property int nameX: root.aclWindows ? 90 : 0

        width: parent ? parent.width : 0
        height: Theme.controlMd

        Row {
            visible: root.aclWindows
            anchors.verticalCenter: parent.verticalCenter
            spacing: 6

            AclChip {
                label: qsTr("允许")
                selected: aclRow.entry.allow
                enabled: aclRow.canEdit
                onClicked: root.updateAclEntry(aclRow.index, "allow", true)
            }
            AclChip {
                label: qsTr("拒绝")
                selected: !aclRow.entry.allow
                danger: true
                enabled: aclRow.canEdit
                onClicked: root.updateAclEntry(aclRow.index, "allow", false)
            }
        }

        Text {
            x: aclRow.nameX
            width: 160
            anchors.verticalCenter: parent.verticalCenter
            text: Localize.message(aclRow.entry.principal)
            color: aclRow.canEdit ? root.textColor : root.mutedColor
            font.pixelSize: Theme.typeCaption
            elide: Text.ElideMiddle
        }

        Row {
            x: aclRow.nameX + 168
            anchors.verticalCenter: parent.verticalCenter
            spacing: 6
            visible: aclRow.canEdit

            AclChip {
                label: root.aclRightsLabel("read")
                selected: aclRow.entry.rights === "read"
                onClicked: root.updateAclEntry(aclRow.index, "rights", "read")
            }
            AclChip {
                label: root.aclRightsLabel("modify")
                selected: aclRow.entry.rights === "modify"
                onClicked: root.updateAclEntry(aclRow.index, "rights", "modify")
            }
            AclChip {
                label: root.aclRightsLabel("full")
                selected: aclRow.entry.rights === "full"
                onClicked: root.updateAclEntry(aclRow.index, "rights", "full")
            }

            Item {
                visible: aclRow.entry.rights === "custom"
                width: aclCustomHint.implicitWidth
                height: Theme.controlSm

                Text {
                    id: aclCustomHint
                    anchors.verticalCenter: parent.verticalCenter
                    text: Localize.message(aclRow.entry.rightsText)
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                }
            }
        }

        Text {
            x: aclRow.nameX + 168
            anchors.right: aclRemoveButton.left
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            visible: !aclRow.canEdit
            text: Localize.message(aclRow.entry.rightsText)
                + (aclRow.entry.inherited ? qsTr(" · 继承") : "")
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
        }

        Rectangle {
            id: aclRemoveButton
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: 28
            height: Theme.controlSm
            visible: aclRow.canEdit
            radius: Theme.radiusSm
            color: aclRemoveMouse.containsMouse ? Theme.hover : "transparent"
            border.width: 1
            border.color: root.hairline

            Glyph {
                anchors.centerIn: parent
                width: 10
                height: 10
                kind: "close"
                tint: root.mutedColor
            }

            MouseArea {
                id: aclRemoveMouse
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("移除")
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.removeAclEntry(aclRow.index)
            }
        }
    }

    /// One algorithm's digest, with the copy affordance next to it.
    component ChecksumRow: Item {
        id: checksum

        property string algorithm: ""
        property string value: ""

        width: parent ? parent.width : 0
        height: Theme.rowSpacious

        Text {
            x: 0
            width: 64
            anchors.verticalCenter: parent.verticalCenter
            text: checksum.algorithm
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
        }

        Rectangle {
            anchors.left: parent.left
            anchors.leftMargin: 64
            anchors.right: copyButton.left
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: root.fieldColor
            border.width: 1
            border.color: root.hairline

            Text {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: Text.AlignVCenter
                text: checksum.value === "" ? "—" : checksum.value
                color: root.textColor
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideMiddle
            }
        }

        Rectangle {
            id: copyButton
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: 56
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: copyMouse.containsMouse
                ? Theme.hover : "transparent"
            border.width: 1
            border.color: root.hairline
            visible: checksum.value !== ""

            Text {
                anchors.centerIn: parent
                text: qsTr("复制")
                color: root.textColor
                font.pixelSize: Theme.typeMicro
            }

            MouseArea {
                id: copyMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: root.copyValue(checksum.value)
            }
        }
    }
}
