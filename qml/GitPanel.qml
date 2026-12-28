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
            root.openX,
            Math.max(0, root.openY - 6),
            1,
            1,
            gitWindow.width,
            gitWindow.height,
            0)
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
        if (gitWindow.useNativePopup)
            root.updatePlacement()
        root.visible = true
        Qt.callLater(root.activateGit, root.openEpoch)
        if (root.repo !== null)
            root.repo.refreshGit()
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

        function onGitRootChanged() { root.syncBranches() }
        function onGitLocalBranchesChanged() { root.syncBranches() }
        function onGitRemoteBranchesChanged() { root.syncBranches() }
        function onGitCurrentBranchChanged() { root.syncBranches() }

        function onGitOperationFinished(operation, message) {
            if (operation !== "create" || !root.createPending)
                return
            root.createPending = false
            root.creating = false
            branchInput.text = ""
        }

        function onGitOperationFailed(operation, message) {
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
        opacity: root.windowOpacity

        width: 300
        height: Math.max(80, Math.min(Math.max(200, root.hostBounds.sh - 16),
                                     Math.round(content.implicitHeight + 12)))
        x: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sx + 8,
                               Math.min(root.hostBounds.gx,
                                        root.hostBounds.sx + root.hostBounds.sw - width - 8)))
        y: useNativePopup ? 0 : Math.round(Math.max(root.hostBounds.sy + 8,
                               Math.min(root.hostBounds.gy - height - 6,
                                        root.hostBounds.sy + root.hostBounds.sh - height - 8)))

        onHeightChanged: if (useNativePopup && root.visible && waylandPlaced) Qt.callLater(root.updatePlacement)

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
            if (!useNativePopup) {
                close.accepted = false
                if (root.visible)
                    root.close()
            }
        }

        FocusScope {
            id: gitScope
            anchors.fill: parent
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
                height: Theme.shellTitle

                Text {
                    x: 10
                    y: 5
                    width: Math.max(0, parent.width - hint.width - 30)
                    text: "Git · " + root.currentBranch()
                    color: root.textColor
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                }

                Text {
                    id: hint
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    y: 6
                    text: root.branchHint()
                    color: root.mutedColor
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                }

                Text {
                    x: 10
                    y: 25
                    width: parent.width - 20
                    text: root.hasRepo ? root.repo.gitRoot : ""
                    color: root.mutedColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    textFormat: Text.PlainText
                    elide: Text.ElideMiddle
                }
            }

            Rectangle {
                width: parent.width
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: root.borderColor
            }

            Item {
                width: parent.width
                height: Theme.controlXl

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
                visible: root.creating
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

                Item {
                    x: 8
                    y: 34
                    width: 110
                    height: 14

                    Rectangle {
                        x: 0
                        width: 12
                        height: 12
                        radius: 2
                        anchors.verticalCenter: parent.verticalCenter
                        color: root.createCheckout
                            ? Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.18)
                            : "transparent"
                        border.width: 1
                        border.color: root.createCheckout ? root.accent : root.borderColor

                        Rectangle {
                            anchors.centerIn: parent
                            width: 6
                            height: 6
                            radius: Theme.radiusFull
                            visible: root.createCheckout
                            color: root.accent
                        }
                    }

                    Text {
                        x: 18
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("创建后切换")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }

                    MouseArea {
                        Accessible.role: Accessible.CheckBox
                        Accessible.name: qsTr("创建后切换")
                        Accessible.checkable: true
                        Accessible.checked: root.createCheckout
                        anchors.fill: parent
                        enabled: !root.createPending
                        onClicked: root.createCheckout = !root.createCheckout
                    }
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

            ListView {
                id: branchList
                width: parent.width
                height: root.listHeight
                visible: height > 0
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

            Item {
                width: parent.width
                height: 7
            }
        }
            }
        }
    }
}
