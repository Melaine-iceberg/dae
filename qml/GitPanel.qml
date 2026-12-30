pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0
import "Localize.js" as Localize

// The branch switch and remote actions for the repository shown in the
// active pane.
//
// The status chip is the only door: it opens above itself, orders local
// branches with the current one from the core, and keeps the create form in
// place so a rejected name can be corrected without losing the panel. Network
// actions close the panel first; their spinner lives on the status chip.
Item {
    id: root

    property DirectoryListModel repo: null
    property bool dark: true
    property color accent: Theme.accent
    property real openX: 0
    property real openY: 0
    property bool everOpened: false
    property bool hadFocus: false
    property int openEpoch: 0
    property var hostBounds: ({
        "gx": 0,
        "gy": 0,
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    property real windowOpacity: root.visible ? 1 : 0
    Behavior on windowOpacity {
        enabled: Theme.motion
        NumberAnimation { duration: Theme.motionOverlay; easing.type: Easing.OutCubic }
    }

    // qmllint disable incompatible-type
    readonly property Window hostWindow: root.Window.window
    // qmllint enable incompatible-type

    property bool creating: false
    property bool createPending: false
    property bool createCheckout: true
    property string createError: ""
    property string activeTab: "changes" // "changes" | "branches" | "stash"
    property bool amendCommit: false
    property bool stashIncludeUntracked: false
    property var parsedChanges: ({ staged: [], unstaged: [], untracked: [] })
    property var parsedStashes: []
    readonly property int totalChangeCount: (parsedChanges.staged || []).length
        + (parsedChanges.unstaged || []).length
        + (parsedChanges.untracked || []).length

    signal diffRequested(string repoRoot, string relativePath, bool staged)
    signal toastRequested(string message, bool isError)

    visible: false
    Accessible.ignored: true

    readonly property color panelColor: Theme.raised
    readonly property color borderColor: Theme.line
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hoverColor: Theme.hover
    readonly property bool hasRepo: repo !== null && repo.gitRoot !== ""
    // qmllint disable missing-property
    readonly property bool canNetwork: hasRepo && repo.gitRemotes.length > 0
        && !repo.gitBusy
    // qmllint enable missing-property
    readonly property bool busy: hasRepo && repo.gitBusy
    readonly property real listHeight: Math.min(260, branchModel.preferredHeight)

    GitBranchModel {
        id: branchModel
    }

    GitPanelController {
        id: panelCtrl

        onDataChanged: root.syncWorkingTree()
        onOperationSucceeded: function (op, msg) {
            if (op === "commit") {
                commitInput.text = ""
                root.amendCommit = false
            } else if (op === "stash_push") {
                stashInput.text = ""
            }
            if (root.repo !== null)
                root.repo.refreshGit()
            root.toastRequested(Localize.message(msg), false)
        }
        onOperationFailed: function (op, msg) {
            root.toastRequested(Localize.message(msg), true)
        }
    }

    function syncWorkingTree(): void {
        try {
            const c = JSON.parse(panelCtrl.changesJson || "{}")
            root.parsedChanges = {
                staged: Array.isArray(c.staged) ? c.staged : [],
                unstaged: Array.isArray(c.unstaged) ? c.unstaged : [],
                untracked: Array.isArray(c.untracked) ? c.untracked : []
            }
        } catch (err) {
            root.parsedChanges = { staged: [], unstaged: [], untracked: [] }
        }
        try {
            const s = JSON.parse(panelCtrl.stashesJson || "[]")
            root.parsedStashes = Array.isArray(s) ? s : []
        } catch (err) {
            root.parsedStashes = []
        }
    }

    function statusBadgeColor(status: string): color {
        if (status === "A")
            return Theme.success
        if (status === "D" || status === "C")
            return Theme.danger
        if (status === "U")
            return Theme.inkSecondary
        return Theme.warning
    }

    function openFileDiff(relPath: string, staged: bool): void {
        if (!root.hasRepo)
            return
        const rootPath = root.repo.gitRoot
        root.close()
        root.diffRequested(rootPath, relPath, staged)
    }

    function syncBranches(): void {
        if (!root.hasRepo) {
            branchModel.sync(false, [], [], "")
            return
        }
        branchModel.sync(true, root.repo.gitLocalBranches,
                         root.repo.gitRemoteBranches, root.repo.gitCurrentBranch)
    }

    Component.onCompleted: root.syncBranches()

    function currentBranch(): string {
        return hasRepo ? repo.gitBranch : ""
    }

    function branchHint(): string {
        if (!hasRepo)
            return ""
        if (repo.gitDetached)
            return qsTr("分离 HEAD")
        if (repo.gitRemotes.length === 0)
            return qsTr("无远程")
        if (!repo.gitHasUpstream)
            return qsTr("未配置上游")
        const parts = []
        if (repo.gitAhead > 0)
            parts.push("↑" + repo.gitAhead)
        if (repo.gitBehind > 0)
            parts.push("↓" + repo.gitBehind)
        return parts.join(" ")
    }

    function updatePlacement(): void {
        if (!gitWindow.useNativePopup || root.hostWindow === null)
            return
        gitWindow.placeAnchor(
            gitWindow.roleDefault,
            gitWindow.edgeTop | gitWindow.edgeLeft,
            gitWindow.edgeTop | gitWindow.edgeRight,
            gitWindow.constraintSlideFlipAll,
            Math.max(0, root.openX),
            Math.max(0, root.openY),
            1,
            1,
            0,
            -6,
            368,
            gitWindow.targetHeight,
            0)
    }

    function syncSizeAndPlacement(): void {
        if (gitWindow.useNativePopup) {
            root.updatePlacement()
        } else {
            gitWindow.width = 368
            gitWindow.height = gitWindow.targetHeight
        }
    }

    function openAbove(x: real, y: real): void {
        root.openEpoch += 1
        root.hadFocus = false
        root.everOpened = true
        root.openX = x
        root.openY = y
        root.creating = false
        root.createPending = false
        root.createCheckout = true
        root.createError = ""
        branchInput.text = ""
        root.hostBounds = gitWindow.anchorBounds(root.openX, root.openY)
        gitWindow.ensureAttached()
        gitWindow.syncBackdrop()
        root.syncSizeAndPlacement()
        root.visible = true
        Qt.callLater(root.activateGit, root.openEpoch)
        if (root.repo !== null) {
            root.repo.refreshGit()
            if (root.repo.gitRoot !== "")
                panelCtrl.refresh(root.repo.gitRoot)
        }
    }

    function activateGit(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch)
            return
        gitWindow.raise()
        gitWindow.requestActivate()
        gitScope.forceActiveFocus()
    }

    function deactivateCheck(expectedEpoch: int): void {
        if (!root.visible || expectedEpoch !== root.openEpoch || !root.hadFocus)
            return
        if (gitWindow.active)
            return
        root.close()
    }

    function close(): void {
        root.visible = false
        root.creating = false
        root.createPending = false
        root.createError = ""
    }

    Connections {
        target: root.hostWindow
        function onXChanged(): void { if (root.visible) root.close() }
        function onYChanged(): void { if (root.visible) root.close() }
        function onWidthChanged(): void { if (root.visible) root.close() }
        function onHeightChanged(): void { if (root.visible) root.close() }
        function onClosing(): void { if (root.visible) root.close() }
    }

    Connections {
        target: Qt.application
        function onStateChanged(): void {
            // qmllint disable missing-property
            if (root.visible && Qt.application.state !== Qt.ApplicationActive)
                root.close()
            // qmllint enable missing-property
        }
    }

    function beginCreate(): void {
        root.creating = true
        root.createPending = false
        root.createError = ""
        branchInput.text = ""
        branchInput.focusInput()
    }

    function submitCreate(): void {
        if (root.repo === null || root.createPending)
            return
        const name = branchInput.text.trim()
        if (name === "") {
            root.createError = qsTr("请输入分支名")
            return
        }
        root.createError = ""
        root.createPending = true
        root.repo.gitCreateBranch(name, root.createCheckout)
    }

    function runAction(action: string): void {
        if (root.repo === null || root.repo.gitBusy)
            return
        if (action === "create") {
            root.beginCreate()
            return
        }
        const target = root.repo
        root.close()
        if (action === "fetch")
            target.gitFetch()
        else if (action === "pull")
            target.gitPull()
        else if (action === "push")
            target.gitPush()
        else if (action === "sync")
            target.gitSync()
    }

    function checkout(name: string, remote: bool): void {
        if (root.repo === null || root.repo.gitBusy)
            return
        const target = root.repo
        root.close()
        target.gitCheckoutBranch(name, remote)
    }

    onRepoChanged: {
        root.syncBranches()
        if (root.visible)
            root.close()
    }

    Connections {
        target: root.repo

        function onGitRootChanged(): void { root.syncBranches() }
        function onGitLocalBranchesChanged(): void { root.syncBranches() }
        function onGitRemoteBranchesChanged(): void { root.syncBranches() }
        function onGitCurrentBranchChanged(): void { root.syncBranches() }

        function onGitOperationFinished(operation: string, message: string): void {
            if (operation !== "create" || !root.createPending)
                return
            root.createPending = false
            root.creating = false
            branchInput.text = ""
        }

        function onGitOperationFailed(operation: string, message: string): void {
            if (operation !== "create")
                return
            root.createPending = false
            root.createError = Localize.message(message)
        }
    }

    BackdropWindow {
        id: gitWindow

        hostWindow: root.hostWindow
        darkTheme: root.dark
        cornerRadius: Theme.radiusLg
        dismissOnHostInput: true
        grabPopupOnWayland: true

        visible: root.everOpened
            && (useNativePopup
                ? (root.visible && gitWindow.waylandPlaced)
                : (root.visible || root.windowOpacity > 0.001))
        opacity: useNativePopup ? 1 : root.windowOpacity

        readonly property int targetHeight: Math.max(
            80, Math.min(Math.max(200, root.hostBounds.sh - 16),
                         Math.round(content.implicitHeight + 12)))

        width: 368
        height: 300
        x: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sx + 8,
                               Math.min(root.hostBounds.gx,
                                        root.hostBounds.sx + root.hostBounds.sw - width - 8)))
        y: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sy + 8,
                               Math.min(root.hostBounds.gy - height - 6,
                                        root.hostBounds.sy + root.hostBounds.sh - height - 8)))

        onTargetHeightChanged: if (root.visible) Qt.callLater(root.syncSizeAndPlacement)

        onActiveChanged: {
            if (active)
                root.hadFocus = true
            else if (root.visible && root.hadFocus)
                Qt.callLater(root.deactivateCheck, root.openEpoch)
        }

        onVisibleChanged: {
            if (useNativePopup && !visible && root.visible)
                root.close()
        }

        onClosing: function (close) {
            close.accepted = false
            if (root.visible)
                root.close()
        }

        FocusScope {
            id: gitScope
            anchors.fill: parent
            opacity: gitWindow.useNativePopup ? root.windowOpacity : 1
            focus: true
            Accessible.role: Accessible.Dialog
            Accessible.ignored: !root.visible

            Keys.onEscapePressed: {
                if (root.creating) {
                    root.creating = false
                    root.createPending = false
                    root.createError = ""
                } else {
                    root.close()
                }
            }

            Rectangle {
                id: panel

                anchors.fill: parent
                radius: gitWindow.plateRadius
                color: gitWindow.plateColor
                border.width: gitWindow.plateBorderWidth
                border.color: gitWindow.plateBorderColor
                clip: true

                Column {
                    id: content
            width: parent.width

            Item {
                width: parent.width
                height: 48

                Text {
                    x: 12
                    y: 7
                    width: Math.max(0, parent.width - hint.width - closeGitBtn.width - 36)
                    text: "Git · " + root.currentBranch()
                    color: root.textColor
                    font.pixelSize: Theme.typeCaption
                    font.weight: Theme.weightEmphasis
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                }

                Text {
                    id: hint
                    anchors.right: closeGitBtn.left
                    anchors.rightMargin: 6
                    y: 8
                    text: root.branchHint()
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                }

                Text {
                    x: 12
                    y: 27
                    width: Math.max(0, parent.width - closeGitBtn.width - 28)
                    text: root.hasRepo ? root.repo.gitRoot : ""
                    color: root.mutedColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                }

                Item {
                    id: closeGitBtn
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    width: Theme.controlMd
                    height: Theme.controlMd

                    activeFocusOnTab: true
                    Keys.onReturnPressed: { closeGitRipple.pulse(); root.close() }
                    Keys.onSpacePressed: { closeGitRipple.pulse(); root.close() }

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("关闭")
                    Accessible.onPressAction: root.close()

                    Rectangle {
                        id: closeGitPlate
                        anchors.fill: parent
                        radius: closeGitMouse.pressed ? Theme.radiusButtonPress : height / 2
                        color: closeGitMouse.pressed ? Theme.ripple
                            : (closeGitMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: closeGitBtn.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: closeGitRipple; radius: closeGitPlate.radius }
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: 12
                        height: 12
                        kind: "close"
                        tint: closeGitMouse.containsMouse ? root.textColor : root.mutedColor
                        Accessible.ignored: true
                    }

                    ToolTip { text: qsTr("关闭 (Esc)") }

                    MouseArea {
                        id: closeGitMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        Accessible.ignored: true
                        onPressed: function (mouse) { closeGitRipple.burst(mouse.x, mouse.y) }
                        onReleased: closeGitRipple.release()
                        onCanceled: closeGitRipple.release()
                        onClicked: root.close()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.borderColor
            }

            Item {
                width: parent.width
                height: Theme.controlLg

                ButtonGroup {
                    anchors.centerIn: parent
                    width: parent.width - 16
                    segmentHeight: Theme.controlSm
                    labelPad: 8
                    currentId: root.activeTab
                    model: [
                        { id: "changes", label: root.totalChangeCount > 0
                            ? qsTr("变更 (%1)").arg(root.totalChangeCount) : qsTr("变更") },
                        { id: "branches", label: qsTr("分支") },
                        { id: "stash", label: panelCtrl.stashCount > 0
                            ? qsTr("暂存 (%1)").arg(panelCtrl.stashCount) : qsTr("暂存") }
                    ]
                    onSelected: function (id) {
                        root.activeTab = id
                        if (id !== "branches" && root.hasRepo)
                            panelCtrl.refresh(root.repo.gitRoot)
                    }
                }
            }

            // ── Changes tab (Stage / Unstage / Diff / Commit) ─────────────
            Column {
                width: parent.width
                visible: root.activeTab === "changes"
                spacing: 6

                Item {
                    width: parent.width
                    height: 36

                    M3TextField {
                        id: commitInput
                        x: 8
                        y: 4
                        width: parent.width - 16 - commitBtn.width - 6
                        fieldHeight: Theme.controlSm
                        placeholder: qsTr("提交说明")
                        accessibleName: qsTr("提交说明")
                        onAccepted: {
                            if (root.hasRepo && commitInput.text.trim() !== "")
                                panelCtrl.commit(root.repo.gitRoot, commitInput.text, root.amendCommit)
                        }
                    }

                    M3Button {
                        id: commitBtn
                        x: parent.width - 8 - width
                        y: 4
                        variant: "filled"
                        size: "sm"
                        label: qsTr("提交")
                        enabled: root.hasRepo && !panelCtrl.busy
                            && commitInput.text.trim() !== ""
                            && (root.amendCommit || root.parsedChanges.staged.length > 0)
                        onClicked: panelCtrl.commit(root.repo.gitRoot, commitInput.text, root.amendCommit)
                    }
                }

                Row {
                    x: 8
                    width: parent.width - 16
                    spacing: 8

                    M3Chip {
                        label: qsTr("修正")
                        tip: qsTr("Amend 上一次提交")
                        active: root.amendCommit
                        checkWhenActive: false
                        onClicked: root.amendCommit = !root.amendCommit
                    }

                    M3Button {
                        variant: "text"
                        size: "sm"
                        label: qsTr("全部暂存")
                        enabled: root.hasRepo && !panelCtrl.busy
                            && (root.parsedChanges.unstaged.length + root.parsedChanges.untracked.length > 0)
                        onClicked: panelCtrl.stageAll(root.repo.gitRoot)
                    }

                    M3Button {
                        variant: "text"
                        size: "sm"
                        label: qsTr("全部取消")
                        enabled: root.hasRepo && !panelCtrl.busy && root.parsedChanges.staged.length > 0
                        onClicked: panelCtrl.unstageAll(root.repo.gitRoot)
                    }

                    M3Button {
                        variant: "text"
                        size: "sm"
                        label: qsTr("刷新")
                        enabled: root.hasRepo
                        onClicked: panelCtrl.refresh(root.repo.gitRoot)
                    }
                }

                Item {
                    width: parent.width
                    height: Math.min(260, Math.max(40, changesCol.implicitHeight))

                    Flickable {
                        id: changesFlick
                        anchors.fill: parent
                        contentWidth: width
                        contentHeight: changesCol.implicitHeight
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds

                        Column {
                            id: changesCol
                            width: parent.width
                        spacing: 2

                        Text {
                            x: 10
                            height: 28
                            verticalAlignment: Text.AlignVCenter
                            visible: root.totalChangeCount === 0
                            text: qsTr("工作区干净，没有未提交变更")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }

                        Text {
                            x: 10
                            height: 22
                            verticalAlignment: Text.AlignVCenter
                            visible: root.parsedChanges.staged.length > 0
                            text: qsTr("已暂存 (%1)").arg(root.parsedChanges.staged.length)
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            font.weight: Font.Medium
                        }

                        Repeater {
                            model: root.parsedChanges.staged

                            delegate: Item {
                                id: stagedRow
                                required property var modelData
                                width: changesCol.width
                                height: 26

                                Rectangle {
                                    anchors.fill: parent
                                    color: stagedMouse.containsMouse ? root.hoverColor : "transparent"
                                }

                                MouseArea {
                                    id: stagedMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: stagedRow.modelData.path
                                    Accessible.onPressAction: root.openFileDiff(stagedRow.modelData.path, true)
                                    onClicked: root.openFileDiff(stagedRow.modelData.path, true)
                                }

                                Text {
                                    x: 10
                                    width: 16
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: stagedRow.modelData.status
                                    color: root.statusBadgeColor(stagedRow.modelData.status)
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.Bold
                                }

                                Text {
                                    x: 28
                                    width: Math.max(0, parent.width - 66)
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: stagedRow.modelData.path
                                    color: root.textColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideMiddle
                                    textFormat: Text.PlainText
                                }

                                M3Button {
                                    anchors.right: parent.right
                                    anchors.rightMargin: 6
                                    anchors.verticalCenter: parent.verticalCenter
                                    variant: "text"
                                    size: "sm"
                                    label: "−"
                                    tip: qsTr("取消暂存")
                                    enabled: !panelCtrl.busy
                                    onClicked: panelCtrl.unstageFile(root.repo.gitRoot, stagedRow.modelData.path)
                                }
                            }
                        }

                        Text {
                            x: 10
                            height: 22
                            verticalAlignment: Text.AlignVCenter
                            visible: (root.parsedChanges.unstaged.length + root.parsedChanges.untracked.length) > 0
                            text: qsTr("未暂存 (%1)").arg(root.parsedChanges.unstaged.length + root.parsedChanges.untracked.length)
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                            font.weight: Font.Medium
                        }

                        Repeater {
                            model: root.parsedChanges.unstaged.concat(root.parsedChanges.untracked)

                            delegate: Item {
                                id: unstagedRow
                                required property var modelData
                                width: changesCol.width
                                height: 26

                                Rectangle {
                                    anchors.fill: parent
                                    color: unstagedMouse.containsMouse ? root.hoverColor : "transparent"
                                }

                                MouseArea {
                                    id: unstagedMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    Accessible.role: Accessible.Button
                                    Accessible.name: unstagedRow.modelData.path
                                    Accessible.onPressAction: root.openFileDiff(unstagedRow.modelData.path, false)
                                    onClicked: root.openFileDiff(unstagedRow.modelData.path, false)
                                }

                                Text {
                                    x: 10
                                    width: 16
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: unstagedRow.modelData.status
                                    color: root.statusBadgeColor(unstagedRow.modelData.status)
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    font.weight: Font.Bold
                                }

                                Text {
                                    x: 28
                                    width: Math.max(0, parent.width - 66)
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: unstagedRow.modelData.path
                                    color: root.textColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideMiddle
                                    textFormat: Text.PlainText
                                }

                                M3Button {
                                    anchors.right: parent.right
                                    anchors.rightMargin: 6
                                    anchors.verticalCenter: parent.verticalCenter
                                    variant: "text"
                                    size: "sm"
                                    label: "+"
                                    tip: qsTr("暂存")
                                    enabled: !panelCtrl.busy
                                    onClicked: panelCtrl.stageFile(root.repo.gitRoot, unstagedRow.modelData.path)
                                }
                            }
                        }
                    }
                    }

                    ScrollBar {
                        target: root.activeTab === "changes" ? changesFlick : null
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        y: 0
                    }
                }
            }

            // ── Stash tab ────────────────────────────────────────────────
            Column {
                width: parent.width
                visible: root.activeTab === "stash"
                spacing: 6

                Item {
                    width: parent.width
                    height: 36

                    M3TextField {
                        id: stashInput
                        x: 8
                        y: 4
                        width: parent.width - 16 - stashBtn.width - 6
                        fieldHeight: Theme.controlSm
                        placeholder: qsTr("暂存备注（可选）")
                        accessibleName: qsTr("暂存备注")
                    }

                    M3Button {
                        id: stashBtn
                        x: parent.width - 8 - width
                        y: 4
                        variant: "filled"
                        size: "sm"
                        label: qsTr("暂存")
                        enabled: root.hasRepo && !panelCtrl.busy
                        onClicked: panelCtrl.stashPush(root.repo.gitRoot, stashInput.text, root.stashIncludeUntracked)
                    }
                }

                Row {
                    x: 8
                    spacing: 8

                    M3Chip {
                        label: qsTr("含未跟踪文件")
                        active: root.stashIncludeUntracked
                        checkWhenActive: false
                        onClicked: root.stashIncludeUntracked = !root.stashIncludeUntracked
                    }
                }

                Item {
                    width: parent.width
                    height: Math.min(220, Math.max(36, stashCol.implicitHeight))

                    Flickable {
                        id: stashFlick
                        anchors.fill: parent
                        contentWidth: width
                        contentHeight: stashCol.implicitHeight
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds

                        Column {
                            id: stashCol
                            width: parent.width
                        spacing: 2

                        Text {
                            x: 10
                            height: 28
                            verticalAlignment: Text.AlignVCenter
                            visible: root.parsedStashes.length === 0
                            text: qsTr("暂无暂存记录")
                            color: root.mutedColor
                            font.pixelSize: Theme.typeMicro
                        }

                        Repeater {
                            model: root.parsedStashes

                            delegate: Item {
                                id: stashRow
                                required property var modelData
                                width: stashCol.width
                                height: 32

                                Text {
                                    x: 10
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: Math.max(0, parent.width - 138)
                                    text: "stash@{" + stashRow.modelData.index + "} · " + stashRow.modelData.message
                                    color: root.textColor
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeMicro
                                    elide: Text.ElideRight
                                    textFormat: Text.PlainText
                                }

                                Row {
                                    anchors.right: parent.right
                                    anchors.rightMargin: 6
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: 2

                                    M3Button {
                                        variant: "text"
                                        size: "sm"
                                        label: qsTr("应用")
                                        enabled: !panelCtrl.busy
                                        onClicked: panelCtrl.stashApply(root.repo.gitRoot, stashRow.modelData.index, false)
                                    }

                                    M3Button {
                                        variant: "text"
                                        size: "sm"
                                        label: qsTr("弹出")
                                        enabled: !panelCtrl.busy
                                        onClicked: panelCtrl.stashApply(root.repo.gitRoot, stashRow.modelData.index, true)
                                    }

                                    M3Button {
                                        variant: "text"
                                        size: "sm"
                                        label: qsTr("删")
                                        enabled: !panelCtrl.busy
                                        onClicked: panelCtrl.stashDrop(root.repo.gitRoot, stashRow.modelData.index)
                                    }
                                }
                            }
                        }
                    }
                    }

                    ScrollBar {
                        target: root.activeTab === "stash" ? stashFlick : null
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        y: 0
                    }
                }
            }

            // ── Branches tab (existing actions + branch list) ────────────
            Item {
                width: parent.width
                height: Theme.controlXl
                visible: root.activeTab === "branches"

                Repeater {
                    model: [
                        {"label": qsTr("新建"), "action": "create"},
                        {"label": qsTr("获取"), "action": "fetch"},
                        {"label": qsTr("拉取"), "action": "pull"},
                        {"label": qsTr("推送"), "action": "push"},
                        {"label": qsTr("同步"), "action": "sync"}
                    ]

                    delegate: Rectangle {
                        id: actionButton
                        required property var modelData
                        required property int index

                        readonly property bool actionEnabled: !root.busy
                            && (modelData.action === "create" || root.canNetwork)
                        readonly property bool pressed: actionMouse.pressed && actionEnabled

                        x: 8 + index * 57
                        y: 6
                        width: 53
                        height: Theme.controlSm
                        radius: pressed ? Theme.radiusButtonPress : height / 2
                        color: pressed ? Theme.accentSoftStrong
                            : (actionMouse.containsMouse && actionEnabled
                                ? Theme.accentSoft : Theme.secondaryContainer)
                        opacity: actionEnabled ? 1 : 0.38
                        border.width: actionButton.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                        }

                        InkRipple { id: actionRipple; radius: actionButton.radius }

                        activeFocusOnTab: actionButton.actionEnabled || actionButton.activeFocus
                        Keys.onReturnPressed: if (actionButton.actionEnabled) { actionRipple.pulse(); root.runAction(actionButton.modelData.action) }
                        Keys.onSpacePressed: if (actionButton.actionEnabled) { actionRipple.pulse(); root.runAction(actionButton.modelData.action) }

                        Accessible.role: Accessible.Button
                        Accessible.name: modelData.label
                        Accessible.onPressAction: root.runAction(modelData.action)

                        Text {
                            anchors.centerIn: parent
                            text: actionButton.modelData.label
                            color: Theme.inkOnSecondaryContainer
                            font.pixelSize: Theme.typeMicro
                            font.weight: Theme.weightStrong
                            textFormat: Text.PlainText
                        }

                        MouseArea {
                            id: actionMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            enabled: actionButton.actionEnabled
                            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                            onPressed: function (mouse) { if (actionButton.actionEnabled) actionRipple.burst(mouse.x, mouse.y) }
                            onReleased: actionRipple.release()
                            onCanceled: actionRipple.release()
                            onClicked: root.runAction(actionButton.modelData.action)
                        }
                    }
                }
            }

            Item {
                id: createPanel
                width: parent.width
                height: root.creating ? (root.createError !== "" ? 82 : 64) : 0
                visible: root.activeTab === "branches" && root.creating
                clip: true

                M3TextField {
                    id: branchInput
                    x: 8
                    y: 5
                    width: parent.width - 16 - createBtn.width - 8
                    fieldHeight: Theme.controlSm
                    mono: true
                    placeholder: qsTr("分支名称")
                    accessibleName: qsTr("新分支名称")
                    onEdited: {
                        if (root.createError !== "")
                            root.createError = ""
                    }
                    onAccepted: root.submitCreate()
                }

                Rectangle {
                    id: createBtn
                    readonly property bool canCreate: !root.createPending && branchInput.text.trim() !== ""
                    x: parent.width - 8 - width
                    y: 5
                    width: Math.max(52, createBtnLabel.implicitWidth + 18)
                    height: Theme.controlSm
                    radius: createBtnMouse.pressed && canCreate ? Theme.radiusButtonPress : height / 2
                    color: canCreate
                        ? ((createBtnMouse.pressed || createBtnMouse.containsMouse)
                            ? Theme.accentHover : Theme.accent)
                        : Theme.surfaceContainer
                    opacity: canCreate ? 1 : 0.45

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                    Behavior on radius {
                        enabled: Theme.motion
                        SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
                    }

                    InkRipple {
                        id: createBtnRipple
                        radius: createBtn.radius
                        color: Theme.accentRipple
                    }

                    Text {
                        id: createBtnLabel
                        anchors.centerIn: parent
                        text: root.createPending ? qsTr("创建中…") : qsTr("创建")
                        color: createBtn.canCreate ? Theme.inkOnAccent : Theme.inkSecondary
                        font.pixelSize: Theme.typeMicro
                        font.weight: Theme.weightStrong
                        textFormat: Text.PlainText
                    }

                    MouseArea {
                        id: createBtnMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("创建分支")
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: createBtn.canCreate
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        onPressed: function (mouse) { if (createBtn.canCreate) createBtnRipple.burst(mouse.x, mouse.y) }
                        onReleased: createBtnRipple.release()
                        onCanceled: createBtnRipple.release()
                        onClicked: root.submitCreate()
                    }
                }

                M3CheckBox {
                    x: 8
                    y: 31
                    label: qsTr("创建后切换")
                    labelColor: root.mutedColor
                    labelPixelSize: Theme.typeMicro
                    enabled: !root.createPending
                    checked: root.createCheckout
                    onToggled: root.createCheckout = !root.createCheckout
                }

                Text {
                    x: 8
                    y: 55
                    width: parent.width - 16
                    visible: root.createError !== ""
                    text: root.createError
                    color: Theme.danger
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }
            }

            Item {
                width: parent.width
                height: root.listHeight
                visible: root.activeTab === "branches" && height > 0

                ListView {
                    id: branchList
                    anchors.fill: parent
                    clip: true
                    reuseItems: true
                    cacheBuffer: 400
                    boundsBehavior: Flickable.StopAtBounds
                    model: branchModel

                delegate: DelegateChooser {
                    role: "kind"

                    DelegateChoice {
                        roleValue: "section"

                        Item {
                            id: sectionRow
                            required property string name
                            width: branchList.width
                            height: 22

                            Text {
                                x: 10
                                anchors.verticalCenter: parent.verticalCenter
                                text: sectionRow.name === "local"
                                    ? qsTr("本地分支") : qsTr("远程分支")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                font.weight: Font.Medium
                                textFormat: Text.PlainText
                            }
                        }
                    }

                    DelegateChoice {
                        roleValue: "empty"

                        Item {
                            width: branchList.width
                            height: 22

                            Text {
                                x: 10
                                anchors.verticalCenter: parent.verticalCenter
                                text: qsTr("没有本地分支")
                                color: root.mutedColor
                                font.pixelSize: Theme.typeMicro
                                textFormat: Text.PlainText
                            }
                        }
                    }

                    DelegateChoice {
                        roleValue: "branch"

                        Item {
                            id: branchRow
                            required property string name
                            required property bool remote
                            required property bool current
                            width: branchList.width
                            height: 26

                            Rectangle {
                                anchors.fill: parent
                                color: branchMouse.containsMouse ? root.hoverColor : "transparent"
                            }

                            Glyph {
                                anchors.left: parent.left
                                anchors.leftMargin: 9
                                anchors.verticalCenter: parent.verticalCenter
                                visible: branchRow.current
                                width: 10
                                height: 10
                                kind: "check"
                                tint: root.accent
                            }

                            Text {
                                id: branchName
                                x: 25
                                width: Math.max(0, parent.width - 34)
                                anchors.verticalCenter: parent.verticalCenter
                                text: branchRow.name
                                color: branchRow.current ? root.accent : root.textColor
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                font.weight: branchRow.current ? Font.Medium : Font.Normal
                                textFormat: Text.PlainText
                                elide: Text.ElideMiddle
                            }

                            MouseArea {
                                id: branchMouse
                                Accessible.role: Accessible.ListItem
                                Accessible.name: branchRow.name
                                anchors.fill: parent
                                hoverEnabled: true
                                enabled: !root.busy
                                onClicked: root.checkout(branchRow.name, branchRow.remote)
                            }
                        }
                    }
                }
                }

                ScrollBar {
                    target: root.activeTab === "branches" ? branchList : null
                    anchors.right: parent.right
                    anchors.rightMargin: 2
                    y: 0
                }
            }

            Item {
                width: parent.width
                height: 7
            }
        }
            }
        }
    }
}
