pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// The folder tree under one sidebar volume.
//
// The tree itself is a virtualized `ListView`: `SidebarTreeModel` already
// flattened the expanded nodes into depth-tagged rows, so nesting here would
// only duplicate state. Expansion is owned by the model, which is what lets a
// collapsed volume come back the way the user left it after delegate
// recycling. Children are read only when a node is expanded.
Item {
    id: root

    property string rootPath: ""
    property string activePath: ""
    property bool showHidden: true
    property bool dark: true
    property string material: "none"
    property real dpr: Screen.devicePixelRatio
    /// Caps the embedded list height when hosted inside `Sidebar` so a
    /// thousand-folder expansion stays virtualized instead of sizing to
    /// `contentHeight`. `0` leaves the tree unbounded.
    property real maxTreeHeight: 0

    signal navigateRequested(string path)
    signal contextRequested(string path, real x, real y)
    /// A folder that could not be read, with the shell's own wording. The
    /// tree itself has nothing to show for that row, so the message travels
    /// up to the window's toast.
    signal errorRequested(string message)

    readonly property color panelColor: Theme.backdropTint(material, dark, true)

    /// The row height is a constant, so the tree's height comes from the row
    /// count rather than from the delegates it currently holds. Measuring the
    /// delegates directly made the tree collapse to zero for one frame when the
    /// model reset on expand, which the sidebar showed as a flicker: every row
    /// below the volume jumped up and back down. This must stay equal to the
    /// delegate height below; a shorter figure here lets the last row paint
    /// under the next section's header.
    readonly property int rowHeight: Theme.densityRow(Theme.rowDefault)
    readonly property real contentTotalHeight: treeModel.count * root.rowHeight
    readonly property real listHeight: root.maxTreeHeight > 0
        ? Math.min(contentTotalHeight, Math.max(root.rowHeight, root.maxTreeHeight - notice.height))
        : contentTotalHeight
    implicitHeight: listHeight + notice.height

    function pathEquals(left: string, right: string): bool {
        if (left === "" || right === "")
            return false
        let a = left.replace(/[\\/]+$/, "")
        let b = right.replace(/[\\/]+$/, "")
        if (Qt.platform.os === "windows") {
            a = a.toLowerCase()
            b = b.toLowerCase()
        }
        return a === b
    }

    function reload(): void {
        if (root.rootPath === "")
            return
        treeModel.load(root.rootPath, root.showHidden)
    }

    /// The folder's own name for the failure message. Paths arrive with either
    /// separator, and a drive or filesystem root has no trailing segment worth
    /// showing, so the path itself is the fallback.
    function leafName(path: string): string {
        const parts = path.split(/[\\/]/)
        for (let index = parts.length - 1; index >= 0; index -= 1) {
            if (parts[index] !== "")
                return parts[index]
        }
        return path
    }

    onRootPathChanged: reload()
    // Re-reading resets the expansion set, because the model filters hidden
    // folders as it reads rather than remembering both views. The preference
    // changes rarely enough that a collapsed tree is the honest trade.
    onShowHiddenChanged: reload()

    SidebarTreeModel {
        id: treeModel
    }

    Connections {
        target: treeModel

        function onReadFailed(path: string, message: string): void {
            root.errorRequested(message !== ""
                ? qsTr("无法展开“%1”：%2").arg(root.leafName(path)).arg(message)
                : qsTr("无法展开“%1”").arg(root.leafName(path)))
        }
    }

    ListView {
        id: treeList

        width: root.width
        height: root.listHeight
        model: treeModel
        reuseItems: true
        cacheBuffer: 256
        clip: true
        interactive: contentHeight > height + 1
        boundsBehavior: Flickable.StopAtBounds

        delegate: Item {
            id: node

            required property string treeName
            required property string treePath
            required property int depth
            required property bool expanded
            required property bool mayHaveChildren
            required property bool loaded
            property bool reusing: false

            width: treeList.width
            height: root.rowHeight

            readonly property bool current: root.pathEquals(node.treePath, root.activePath)
            readonly property bool hovered: nodeMouse.containsMouse || treeChevronMouse.containsMouse
            readonly property int indent: Math.min(16 + node.depth * 13,
                                                   Math.max(16, treeList.width - 108))

            ListView.onPooled: {
                node.reusing = true
                treeRowRipple.release()
            }
            ListView.onReused: node.reusing = false

            /// A row stands for a folder. The tree view's own chevron is a
            /// separate control, so the row says what it is and where it
            /// leads rather than swallowing the expand action with it.
            Accessible.role: Accessible.TreeItem
            Accessible.name: node.treeName
            Accessible.description: node.treePath
            Accessible.selectable: true
            Accessible.selected: node.current
            Accessible.expandable: node.mayHaveChildren
            Accessible.expanded: node.expanded
            Accessible.onPressAction: root.navigateRequested(node.treePath)

            Rectangle {
                id: treePlate
                x: 8
                width: parent.width - 16
                height: parent.height
                radius: height / 2
                color: node.current
                    ? Theme.selection
                    : (node.hovered ? Theme.hover : "transparent")

                Behavior on color {
                    enabled: Theme.motion && !node.reusing
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                InkRipple {
                    id: treeRowRipple
                    radius: treePlate.height / 2
                }
            }

            Item {
                x: node.indent
                width: 14
                height: parent.height
                visible: node.mayHaveChildren
                // The row's click area fills the node, so the chevron hit
                // target has to sit above it or expanding a folder would
                // always navigate instead.
                z: 1

                /// The disclosure triangle is its own button: left and right
                /// on a tree row are open and close in every tree control,
                /// and a pointer that presses the chevron expects only the
                /// branch to react.
                Accessible.role: Accessible.Button
                Accessible.name: node.expanded ? qsTr("折叠") : qsTr("展开")
                Accessible.onPressAction: treeModel.toggle(node.treePath)

                Glyph {
                    anchors.centerIn: parent
                    width: 12
                    height: 12
                    kind: "chevron"
                    dpr: root.dpr
                    tint: node.expanded || node.hovered
                        ? Theme.inkSecondary : Theme.inkTertiary
                    rotation: node.expanded ? 90 : 0
                    Behavior on rotation {
                        enabled: Theme.motion && !node.reusing
                        NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                }

                MouseArea {
                    id: treeChevronMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton
                    cursorShape: Qt.PointingHandCursor
                    onClicked: treeModel.toggle(node.treePath)
                }
            }

            Glyph {
                x: node.indent + 16
                anchors.verticalCenter: parent.verticalCenter
                width: 14
                height: 14
                kind: "folder"
                dpr: root.dpr
                tint: node.current ? Theme.selectionInk
                    : (node.hovered ? Theme.ink : Theme.inkSecondary)
            }

            Text {
                id: treeNameText
                anchors.left: parent.left
                anchors.leftMargin: node.indent + 36
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                text: node.treeName
                color: node.current ? Theme.selectionInk : Theme.inkSecondary
                font.pixelSize: Theme.typeBody
                font.weight: node.current ? Theme.weightEmphasis : Font.Normal
                elide: Text.ElideRight
                textFormat: Text.PlainText

                ToolTip {
                    text: treeNameText.truncated ? node.treeName : ""
                }
            }

            MouseArea {
                id: nodeMouse

                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor
                onPressed: function (event) {
                    if (event.button === Qt.LeftButton) {
                        const pt = treePlate.mapFromItem(nodeMouse, event.x, event.y)
                        treeRowRipple.burst(pt.x, pt.y)
                    }
                }
                onReleased: treeRowRipple.release()
                onCanceled: treeRowRipple.release()
                onClicked: function (event) {
                    if (event.button === Qt.RightButton) {
                        const point = node.mapToItem(null, event.x, event.y)
                        root.contextRequested(node.treePath, point.x, point.y)
                    } else {
                        root.navigateRequested(node.treePath)
                    }
                }
            }
        }
    }

    ScrollBar {
        target: treeList
        anchors.right: parent.right
        anchors.rightMargin: 2
        y: treeList.y
    }

    // Empty and error states live under the rows, at the first indent level,
    // so they do not masquerade as a folder. The status string is owned by the
    // model ("No subfolders" / "Could not read folder" / "Loading folder…").
    Text {
        id: notice

        anchors.top: treeList.bottom
        x: 31
        width: parent.width - 41
        height: visible ? 20 : 0
        visible: treeModel.count === 0 && (treeModel.busy || treeModel.loaded)
        text: Localize.message(treeModel.status)
        color: Theme.inkTertiary
        font.pixelSize: Theme.typeMicro
        textFormat: Text.PlainText
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }
}
