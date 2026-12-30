pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Secondary split-view pane (tab strip, locator, FileList) extracted from `ShellWindow.qml`.
Item {
    id: splitPane

    property bool dark: true
    property real dpr: 1
    property color accent: Theme.accent
    property color chromeColor: Theme.chrome
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property color hairline: Theme.hairline
    property bool narrowWindow: false
    property bool splitFocused: false
    property bool splitPathEditing: false
    property int splitActiveIndex: 0
    property var splitTabs: []
    property Tab splitTab: null
    property var shortcutMap: ({})
    property var enterArchivePath: null
    property var compareOpenHook: null
    property var tabLabelFn: null
    property string expandedCrumbPath: ""

    signal tabSelected(int index)
    signal tabClosed(int index)
    signal tabAdded()
    signal closeSplitRequested()
    signal navigateRequested(string path)
    signal upRequested()
    signal createFolderRequested()
    signal selectPatternRequested()
    signal renameRequested(string path, string name)
    signal rowContextRequested(string path, bool isDir, real x, real y)
    signal emptyContextRequested(real x, real y)
    signal selectionChangedRequested()
    signal remoteDeleteRequested(var paths)
    signal trashRequested(var paths)
    signal permanentDeleteRequested(var paths)
    signal remoteOpenRequested(string path)
    signal openTerminalRequested(string path)
    signal terminalJumpRequested()
    signal focusRequested()
    signal addressRequested()
    signal addressAccepted(string path)
    signal addressCanceled()
    signal breadcrumbAncestorsRequested(real x, real y, real w, real h, var names, var paths)
    signal breadcrumbChildrenRequested(real x, real y, real w, real h, string path)
    signal breadcrumbContextMenuRequested(real x, real y)
    signal filesDropped(var paths, string targetPath)

    readonly property alias list: splitListItem
    readonly property alias locator: splitLocatorItem

    /// §11.4: the pane's own tab strip. It is one row and
    /// scrolls horizontally like the primary one; the
    /// chips name their directory, close on middle click
    /// or their own ×, and keep the whole strip usable
    /// when several tabs are open in a narrow pane.
    Rectangle {
        id: splitStrip
        width: parent.width
        height: 32
        color: splitPane.chromeColor

        function reveal(chip: Item): void {
            if (chip.x < splitTabFlick.contentX)
                splitTabFlick.contentX = chip.x
            else if (chip.x + chip.width
                     > splitTabFlick.contentX + splitTabFlick.width)
                splitTabFlick.contentX = chip.x + chip.width
                    - splitTabFlick.width
        }

        Flickable {
            id: splitTabFlick
            anchors.left: parent.left
            anchors.leftMargin: 8
            anchors.right: splitTabPlus.left
            anchors.rightMargin: 6
            anchors.verticalCenter: parent.verticalCenter
            height: 24
            contentWidth: splitStripRow.width
            contentHeight: height
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: Flickable.HorizontalFlick

            Row {
                id: splitStripRow
                width: implicitWidth
                height: splitTabFlick.height
                spacing: 2

                Repeater {
                    model: splitPane.splitTabs

                    Rectangle {
                        id: splitChip
                        required property int index
                        required property var modelData

                        readonly property bool active:
                            splitPane.splitActiveIndex === splitChip.index
                        readonly property string label:
                            splitPane.tabLabelFn(splitChip.modelData)
                        readonly property bool closeShown:
                            splitChip.active || chipMouse.containsMouse
                            || splitChip.activeFocus
                        width: Math.min(176,
                            Math.max(88, splitChipText.implicitWidth + 32))
                        height: 24
                        radius: Theme.radiusSm
                        color: active ? Theme.selection
                            : (chipMouse.containsMouse ? Theme.hover : "transparent")
                        border.width: splitChip.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Accessible.role: Accessible.PageTab
                        Accessible.name: splitChip.modelData
                            ? splitChip.modelData.title : ""
                        Accessible.selectable: true
                        Accessible.selected: splitChip.active
                        Accessible.onPressAction:
                            splitPane.tabSelected(splitChip.index)

                        activeFocusOnTab: true
                        Keys.onReturnPressed:
                            splitPane.tabSelected(splitChip.index)
                        Keys.onSpacePressed:
                            splitPane.tabSelected(splitChip.index)
                        onActiveFocusChanged: {
                            if (activeFocus)
                                splitStrip.reveal(splitChip)
                        }

                        Text {
                            id: splitChipText
                            anchors.left: parent.left
                            anchors.leftMargin: 8
                            anchors.right: splitChipClose.left
                            anchors.rightMargin: 2
                            anchors.verticalCenter: parent.verticalCenter
                            text: splitChip.label
                            color: splitChip.active
                                ? Theme.selectionInk : splitPane.mutedColor
                            font.pixelSize: Theme.typeCaption
                            font.weight: splitChip.active
                                ? Theme.weightEmphasis : Font.Normal
                            elide: Text.ElideMiddle
                        }

                        Item {
                            id: splitChipClose
                            anchors.right: parent.right
                            anchors.rightMargin: 2
                            anchors.verticalCenter: parent.verticalCenter
                            width: 20
                            height: 20
                            visible: splitChip.closeShown

                            Accessible.role: Accessible.Button
                            Accessible.name: qsTr("关闭标签页")
                            Accessible.onPressAction:
                                splitPane.tabClosed(splitChip.index)

                            Rectangle {
                                anchors.fill: parent
                                radius: Theme.radiusFull
                                color: splitChipCloseMouse.containsMouse
                                    ? Theme.hover : "transparent"
                            }

                            Glyph {
                                anchors.centerIn: parent
                                width: 10
                                height: 10
                                kind: "close"
                                tint: splitChipCloseMouse.containsMouse
                                    ? splitPane.textColor : Theme.inkTertiary
                            }

                            MouseArea {
                                id: splitChipCloseMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                onClicked:
                                    splitPane.tabClosed(splitChip.index)
                            }
                        }

                        ToolTip {
                            text: splitChip.modelData
                                ? String(splitChip.modelData.title) : ""
                        }

                        MouseArea {
                            id: chipMouse
                            anchors.left: parent.left
                            anchors.right: splitChipClose.left
                            anchors.top: parent.top
                            anchors.bottom: parent.bottom
                            hoverEnabled: true
                            acceptedButtons: Qt.LeftButton
                                | Qt.MiddleButton
                            onClicked: function (mouse) {
                                if (mouse.button === Qt.MiddleButton)
                                    splitPane.tabClosed(splitChip.index)
                                else
                                    splitPane.tabSelected(splitChip.index)
                            }
                        }
                    }
                }
            }
        }

        WheelHandler {
            acceptedDevices: PointerDevice.Mouse
                | PointerDevice.TouchPad
            onWheel: function (event) {
                const step = event.pixelDelta.x !== 0
                    ? event.pixelDelta.x
                    : (event.angleDelta.x !== 0
                        ? event.angleDelta.x : event.angleDelta.y)
                splitTabFlick.contentX = Math.max(0,
                    Math.min(splitTabFlick.contentWidth - splitTabFlick.width,
                             splitTabFlick.contentX - step))
            }
        }

        Item {
            id: splitTabPlus
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            width: 22
            height: 22

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusFull
                color: splitPlusMouse.containsMouse
                    ? Theme.hover : "transparent"
                border.width: splitTabPlus.activeFocus ? 1 : 0
                border.color: Theme.accent
            }

            Glyph {
                anchors.centerIn: parent
                width: 12
                height: 12
                kind: "plus"
                tint: splitPlusMouse.containsMouse
                    ? splitPane.textColor : Theme.inkSecondary
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("在此窗格新建标签页")
            Accessible.onPressAction: splitPane.tabAdded()

            activeFocusOnTab: true
            Keys.onReturnPressed: splitPane.tabAdded()
            Keys.onSpacePressed: splitPane.tabAdded()

            MouseArea {
                id: splitPlusMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: splitPane.tabAdded()
            }
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: splitPane.hairline
        }
    }

    Rectangle {
        id: splitPathBar
        anchors.top: splitStrip.bottom
        width: parent.width
        height: Theme.shellNav
        color: Theme.toolbar
        /// Same rule as the primary bar: the pane's field
        /// completion list hangs over the pane's list.
        z: 20

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: splitPane.hairline
        }

        Item {
            id: splitClose
            anchors.right: parent.right
            anchors.rightMargin: 8
            anchors.verticalCenter: parent.verticalCenter
            width: 28
            height: 28

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("关闭分屏")
            Accessible.onPressAction: splitPane.closeSplitRequested()
            activeFocusOnTab: true
            Keys.onReturnPressed: splitPane.closeSplitRequested()
            Keys.onSpacePressed: splitPane.closeSplitRequested()

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusFull
                color: splitCloseMouse.containsMouse ? Theme.hover
                    : "transparent"
                border.width: splitClose.activeFocus ? 2 : 0
                border.color: Theme.accent
            }

            Glyph {
                anchors.centerIn: parent
                width: 12
                height: 12
                kind: "close"
                tint: splitCloseMouse.containsMouse
                    ? splitPane.textColor : splitPane.mutedColor
            }

            ToolTip { text: qsTr("关闭分屏") }

            MouseArea {
                id: splitCloseMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                acceptedButtons: Qt.LeftButton
                onClicked: splitPane.closeSplitRequested()
            }
        }

        /// The pane's own locator: a breadcrumb trail, the
        /// `⌄` sibling menus, the address editor and the
        /// segment drop targets, all against the pane's
        /// path instead of the primary tab's (§11.4).
        Locator {
            id: splitLocatorItem
            anchors.left: parent.left
            anchors.leftMargin: 8
            anchors.right: splitClose.left
            anchors.rightMargin: 12
            anchors.verticalCenter: parent.verticalCenter
            height: Theme.controlLg
            compactTrail: splitPane.narrowWindow
            mode: splitPane.splitPathEditing ? "address" : "breadcrumb"
            paneFocused: splitPane.splitFocused
            names: splitPane.splitTab !== null
                ? splitPane.splitTab.listing.breadcrumbNames : []
            paths: splitPane.splitTab !== null
                ? splitPane.splitTab.listing.breadcrumbPaths : []
            addressPath: splitPane.splitTab !== null
                ? splitPane.splitTab.listing.path : ""
            dark: splitPane.dark
            textColor: splitPane.textColor
            mutedColor: splitPane.mutedColor
            accent: splitPane.accent
            expandedPath: splitPane.expandedCrumbPath

            onCrumbActivated: function (path) {
                splitPane.navigateRequested(path)
            }
            onAncestorsRequested: function (x, y, w, h, names, paths) {
                splitPane.breadcrumbAncestorsRequested(x, y, w, h, names, paths)
            }
            onChildrenRequested: function (x, y, w, h, path) {
                splitPane.breadcrumbChildrenRequested(x, y, w, h, path)
            }
            onFilesDropped: function (paths, path) {
                splitPane.filesDropped(paths, path)
            }
            onContextMenuRequested: function (x, y) {
                splitPane.breadcrumbContextMenuRequested(x, y)
            }
            onAddressRequested: splitPane.addressRequested()
            onAddressAccepted: function (path) { splitPane.addressAccepted(path) }
            onAddressCanceled: splitPane.addressCanceled()
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(Screen.devicePixelRatio)
            color: splitPane.hairline
        }
    }

    FileList {
        id: splitListItem
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: splitPathBar.bottom
        anchors.bottom: parent.bottom
        visible: splitPane.splitTab !== null
        dpr: splitPane.dpr
        tab: splitPane.splitTab
        shortcutMap: splitPane.shortcutMap
        enterArchive: splitPane.enterArchivePath
        compareOpenHook: splitPane.compareOpenHook

        onNavigateRequested: function (path) {
            splitPane.navigateRequested(path)
        }
        onUpRequested: splitPane.upRequested()
        onRenameRequested: function (path, name) {
            splitPane.renameRequested(path, name)
        }
        onRenameSubmitted: function (path, text) {
            Workspace.renameEntry(path, text)
        }
        onCreateFolderRequested: splitPane.createFolderRequested()
        onSelectPatternRequested: splitPane.selectPatternRequested()
        onContextRequested: function (path, isDir, x, y) {
            splitPane.rowContextRequested(path, isDir, x, y)
        }
        onEmptyContextRequested: function (x, y) {
            splitPane.emptyContextRequested(x, y)
        }
        onSelectionChanged: splitPane.selectionChangedRequested()
        onRemoteDeleteRequested: function (paths) {
            splitPane.remoteDeleteRequested(paths)
        }
        onTrashRequested: function (paths) {
            splitPane.trashRequested(paths)
        }
        onPermanentDeleteRequested: function (paths) {
            splitPane.permanentDeleteRequested(paths)
        }
        onRemoteOpenRequested: function (path) {
            splitPane.remoteOpenRequested(path)
        }
        onOpenTerminalRequested: function (path) {
            splitPane.openTerminalRequested(path)
        }
        onTerminalJumpRequested: splitPane.terminalJumpRequested()

        // Focus follows the pointer; the pane itself carries
        // the accessible name.
        // a11y:decorative
        TapHandler {
            acceptedButtons: Qt.LeftButton
            onTapped: splitPane.focusRequested()
        }
    }
}
