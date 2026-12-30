pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "DialogFocus.js" as DialogFocus
import "Localize.js" as Localize

// The transfer-conflict dialog: one collision at a time, with the Tauri shell's
// three answers and its "apply to all" escape hatch.
//
// Several jobs can be asking at once — the slots run whole jobs in parallel —
// so `Workspace` queues their prompts and this file renders the front one.
// The job on screen is `Workspace.conflictJobId`; every answer and dismissal
// carries it, and when the front job resolves the next job's question repaints
// this same dialog. `conflictIndex` alone still drives visibility (no
// `open()`/`close()` pair to keep in sync): it advances within one job's
// batch, and drops to 0 only when no prompt is left.
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    /// The tick belongs to the question on screen, not to the transfer: it
    /// is cleared whenever the dialog goes away or the job on screen
    /// changes, so a later job starts fresh.
    property bool applyToAll: false

    visible: Workspace.conflictIndex > 0
    z: 1003
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("文件已存在")

    readonly property string verb: Workspace.conflictCut ? qsTr("移动") : qsTr("复制")
    readonly property int remaining: Workspace.conflictTotal - Workspace.conflictIndex
    readonly property color panelColor: Theme.raised
    readonly property color panelBorder: Theme.overlayLine
    readonly property color headingColor: Theme.ink
    readonly property color bodyColor: Theme.inkSecondary
    readonly property color mutedColor: Theme.inkSecondary

    onVisibleChanged: {
        if (visible) {
            modalFrame.activateModal()
        } else {
            root.applyToAll = false
            root.modalClosed()
        }
    }

    signal modalClosed()

    // A new job's question replacing this one is a new question; the tick
    // never carries across jobs, only within one job's own batch.
    Connections {
        target: Workspace
        function onConflictJobIdChanged() { root.applyToAll = false }
    }

    function answer(action: string): void {
        Workspace.resolveConflict(Workspace.conflictJobId, action, root.applyToAll)
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(520, root.width - 48)
        panelHeight: conflictBody.implicitHeight + 36
        radius: Theme.radiusXl

        // Dismissing the scrim cancels the whole batch, which is what the Tauri
        // shell's dialog did when it was closed: nothing is transferred.
        onScrimCanceled: Workspace.cancelConflict(Workspace.conflictJobId)
        onEscapePressed: Workspace.cancelConflict(Workspace.conflictJobId)

        Column {
            id: conflictBody
            x: 18
            y: 18
            width: parent.width - 36
            spacing: 12

            DialogHeader {
                width: parent.width
                title: qsTr("替换或跳过文件")
                subtitle: Workspace.conflictTotal > 1
                    ? qsTr("第 %1 / %2 个冲突")
                        .arg(Workspace.conflictIndex).arg(Workspace.conflictTotal)
                    : qsTr("“%1”已存在").arg(Workspace.conflictName)
                // Dismissing cancels the batch — the same answer the scrim
                // gives, because a half-answered transfer is not a state this
                // dialog can leave behind.
                onCloseRequested: Workspace.cancelConflict(Workspace.conflictJobId)
            }

            // Other jobs may be asking behind this one; saying so is the
            // difference between a queue and a surprise.
            Text {
                width: parent.width
                visible: Workspace.conflictWaiting > 0
                height: visible ? implicitHeight : 0
                text: qsTr("回答后还有 %n 个传输等待确认", "", Workspace.conflictWaiting)
                color: root.mutedColor
                font.pixelSize: Theme.typeCaption
                wrapMode: Text.WordWrap
            }

            Column {
                width: parent.width
                spacing: 2

                Text {
                    width: parent.width
                    text: qsTr("“%1”已存在于目标文件夹，请选择%2方式。")
                        .arg(Workspace.conflictName).arg(root.verb)
                    color: root.bodyColor
                    font.pixelSize: Theme.typeCaption
                    lineHeight: Theme.leadingTight
                    wrapMode: Text.WordWrap
                }
            }

            Row {
                width: parent.width
                spacing: 10

                ConflictSide {
                    width: (parent.width - parent.spacing) / 2
                    dark: root.dark
                    accent: root.accent
                    heading: qsTr("准备%1的项目").arg(root.verb)
                    name: Workspace.conflictName
                    category: Workspace.conflictSourceCategory
                    path: Workspace.conflictSourcePath
                    detail: Localize.message(Workspace.conflictSourceDetail)
                }

                ConflictSide {
                    width: (parent.width - parent.spacing) / 2
                    dark: root.dark
                    accent: root.accent
                    highlight: true
                    heading: qsTr("目标文件夹中的现有项目")
                    name: Workspace.conflictName
                    category: Workspace.conflictTargetCategory
                    path: Workspace.conflictTargetPath
                    detail: Localize.message(Workspace.conflictTargetDetail)
                }
            }

            Row {
                width: parent.width
                spacing: 8

                M3Button {
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("源较新时替换")
                    tip: qsTr("仅当源文件修改时间更新时替换目标")
                    onClicked: root.answer("replaceIfNewer")
                }

                M3Button {
                    size: "sm"
                    variant: "outlined"
                    label: qsTr("大小不同时替换")
                    tip: qsTr("仅当文件大小或类型不同时替换目标")
                    onClicked: root.answer("replaceIfDifferentSize")
                }
            }

            M3CheckBox {
                width: parent.width
                visible: root.remaining > 1
                height: visible ? Theme.controlSm : 0
                label: qsTr("应用到剩余全部（") + root.remaining + qsTr(" 个冲突）")
                labelColor: root.bodyColor
                checked: root.applyToAll
                onToggled: root.applyToAll = !root.applyToAll
            }

            Item {
                width: parent.width
                height: Theme.controlLg

                // "取消复制" cancels the batch rather than the one item: the
                // Tauri shell's wording made the same promise.
                M3Button {
                    id: cancelButton
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    size: "lg"
                    variant: "quiet"
                    label: qsTr("取消%1").arg(root.verb)
                    onClicked: Workspace.cancelConflict(Workspace.conflictJobId)
                }

                // One segmented choice instead of three loose buttons: the three
                // outcomes are mutually exclusive answers to the same question,
                // so they share a frame. Only a Replace that will also hit every
                // remaining conflict wears the destructive red — a single
                // replace is an ordinary action.
                Row {
                    id: choice
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 2

                    M3Button {
                        size: "lg"
                        variant: "outlined"
                        topRightCorner: Theme.radiusSegInner
                        bottomRightCorner: Theme.radiusSegInner
                        label: qsTr("跳过")
                        onClicked: root.answer("skip")
                    }

                    M3Button {
                        size: "lg"
                        variant: "outlined"
                        topLeftCorner: Theme.radiusSegInner
                        bottomLeftCorner: Theme.radiusSegInner
                        topRightCorner: Theme.radiusSegInner
                        bottomRightCorner: Theme.radiusSegInner
                        label: qsTr("两者保留")
                        onClicked: root.answer("keepBoth")
                    }

                    M3Button {
                        size: "lg"
                        variant: root.applyToAll ? "danger" : "primary"
                        topLeftCorner: Theme.radiusSegInner
                        bottomLeftCorner: Theme.radiusSegInner
                        label: qsTr("替换")
                        onClicked: root.answer("replace")
                    }
                }
            }
        }
    }
}
