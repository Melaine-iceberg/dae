pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Customizable navigation toolbar and Omnibox bar extracted from `ShellWindow.qml`.
Rectangle {
    id: pathBar

    property bool dark: true
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property bool canGoBack: false
    property bool canGoForward: false
    property bool folderActive: false
    property bool overviewActive: false
    property bool trashActive: false
    property bool settingsActive: false
    property bool remoteLocation: false
    property bool currentFavorite: false
    property int trashCount: 0
    property bool narrowWindow: false
    property bool sidebarShown: false
    property bool terminalActive: false
    property bool splitActive: false
    property bool splitFocused: false
    property bool pathEditing: false
    property bool searchOpen: false
    property bool searchBusy: false
    property string searchMode: "name"
    property string searchQuery: ""
    property string activePath: ""
    property string surfaceTitle: ""
    property string expandedCrumbPath: ""
    property var breadcrumbNames: []
    property var breadcrumbPaths: []
    property var toolbarLeadingItems: []
    property var toolbarExtraItems: []
    property var toolbarTrailingItems: []
    property bool searchFilterBarVisible: false
    property bool displayMenuShown: false
    property bool moreMenuShown: false
    property bool newMenuShown: false

    readonly property alias locator: locator
    readonly property alias leadingToolbarRepeater: leadingToolbarRepeater
    readonly property alias extraToolbarRepeater: extraToolbarRepeater
    readonly property alias trailingToolbarRepeater: trailingToolbarRepeater

    signal goBackRequested()
    signal goForwardRequested()
    signal goUpRequested()
    signal refreshRequested()
    signal openSearchRequested()
    signal closeSearchRequested()
    signal emptyTrashRequested()
    signal displayMenuRequested()
    signal moreMenuRequested()
    signal newFolderRequested()
    signal newMenuRequested(real x, real y)
    signal toggleTerminalRequested()
    signal toggleSidebarRequested()
    signal pathCopied()
    signal toolbarDragFinished(string group, int index, real sceneX)
    signal navigateRequested(string path)
    signal breadcrumbAncestorsRequested(real x, real y, var names, var paths)
    signal breadcrumbChildrenRequested(real x, real y, string path)
    signal breadcrumbContextMenuRequested(real x, real y)
    signal filesDropped(var paths, string targetPath)
    signal addressRequested()
    signal addressCanceled()
    signal searchEdited(string value)
    signal searchModeRequested(string mode)

    height: Theme.shellNav
    color: Theme.toolbar
    /// The address field's completion list hangs below the bar, so the
    /// bar has to paint above the body that follows it in the column.
    z: 20

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        visible: !pathBar.searchFilterBarVisible
        height: Theme.ruleWidth(Screen.devicePixelRatio)
        color: Theme.hairline
    }

    // The toolbar is a model, not a fixed row: every action is a
    // Loader over `toolbarLeadingItems`/`toolbarTrailingItems`, so a
    // drag reorders it and the order survives a restart. The nav
    // buttons keep their box when they cannot act, so the address bar
    // never shifts under the pointer. The action components are
    // declared first so both Repeaters can bind `sourceComponent`
    // directly during creation without `Qt.callLater`.
    function toolbarComponent(id) {
        switch (id) {
        case "back": return backToolbarComponent
        case "forward": return forwardToolbarComponent
        case "up": return upToolbarComponent
        case "refresh": return refreshToolbarComponent
        case "search": return searchToolbarComponent
        case "trash": return trashToolbarComponent
        case "view": return viewToolbarComponent
        case "more": return moreToolbarComponent
        case "newFolder": return newFolderToolbarComponent
        case "split": return splitToolbarComponent
        case "terminal": return terminalToolbarComponent
        case "copyPath": return copyPathToolbarComponent
        case "hidden": return hiddenToolbarComponent
        }
        return null
    }

    Component {
        id: backToolbarComponent
        Rectangle {
            width: Theme.toolbarButton
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            radius: width / 2
            color: pathBar.canGoBack && backMouse.containsMouse
                ? Theme.hover : "transparent"
            opacity: pathBar.canGoBack ? 1 : 0.34

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }

            InkRipple { id: backRipple; radius: Theme.toolbarButton / 2 }

            readonly property bool canGo: pathBar.canGoBack

            Glyph {
                anchors.centerIn: parent
                width: Theme.toolbarIcon
                height: Theme.toolbarIcon
                kind: "arrowLeft"
                tint: backMouse.containsMouse && parent.canGo
                    ? pathBar.textColor : pathBar.mutedColor
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("后退")

            activeFocusOnTab: canGo || activeFocus
            border.width: activeFocus ? 2 : 0
            border.color: Theme.accent
            Keys.onReturnPressed: {
                if (canGo) {
                    backRipple.pulse()
                    pathBar.goBackRequested()
                }
            }
            Keys.onSpacePressed: {
                if (canGo) {
                    backRipple.pulse()
                    pathBar.goBackRequested()
                }
            }

            MouseArea {
                id: backMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                enabled: parent.canGo
                onPressed: function (mouse) { backRipple.burst(mouse.x, mouse.y) }
                onReleased: backRipple.release()
                onCanceled: backRipple.release()
                onClicked: pathBar.goBackRequested()
            }

            ToolTip { text: qsTr("后退") }
        }
    }

    Component {
        id: forwardToolbarComponent
        Rectangle {
            width: Theme.toolbarButton
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            radius: width / 2
            color: pathBar.canGoForward && forwardMouse.containsMouse
                ? Theme.hover : "transparent"
            opacity: pathBar.canGoForward ? 1 : 0.34

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }

            InkRipple { id: forwardRipple; radius: Theme.toolbarButton / 2 }

            readonly property bool canGo: pathBar.canGoForward

            Glyph {
                anchors.centerIn: parent
                width: Theme.toolbarIcon
                height: Theme.toolbarIcon
                kind: "arrowRight"
                tint: forwardMouse.containsMouse && parent.canGo
                    ? pathBar.textColor : pathBar.mutedColor
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("前进")

            activeFocusOnTab: canGo || activeFocus
            border.width: activeFocus ? 2 : 0
            border.color: Theme.accent
            Keys.onReturnPressed: {
                if (canGo) {
                    forwardRipple.pulse()
                    pathBar.goForwardRequested()
                }
            }
            Keys.onSpacePressed: {
                if (canGo) {
                    forwardRipple.pulse()
                    pathBar.goForwardRequested()
                }
            }

            MouseArea {
                id: forwardMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                enabled: parent.canGo
                onPressed: function (mouse) { forwardRipple.burst(mouse.x, mouse.y) }
                onReleased: forwardRipple.release()
                onCanceled: forwardRipple.release()
                onClicked: pathBar.goForwardRequested()
            }

            ToolTip { text: qsTr("前进") }
        }
    }

    Component {
        id: upToolbarComponent
        Rectangle {
            width: Theme.toolbarButton
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            radius: width / 2
            color: pathBar.folderActive && upMouse.containsMouse
                ? Theme.hover : "transparent"
            opacity: pathBar.folderActive ? 1 : 0.34

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }

            InkRipple { id: upRipple; radius: Theme.toolbarButton / 2 }

            Glyph {
                anchors.centerIn: parent
                width: Theme.toolbarIcon
                height: Theme.toolbarIcon
                kind: "arrowUp"
                tint: upMouse.containsMouse && pathBar.folderActive
                    ? pathBar.textColor : pathBar.mutedColor
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("上一级")

            activeFocusOnTab: pathBar.folderActive || activeFocus
            border.width: activeFocus ? 2 : 0
            border.color: Theme.accent
            Keys.onReturnPressed: {
                if (pathBar.folderActive) {
                    upRipple.pulse()
                    pathBar.goUpRequested()
                }
            }
            Keys.onSpacePressed: {
                if (pathBar.folderActive) {
                    upRipple.pulse()
                    pathBar.goUpRequested()
                }
            }

            MouseArea {
                id: upMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                enabled: pathBar.folderActive
                onPressed: function (mouse) { upRipple.burst(mouse.x, mouse.y) }
                onReleased: upRipple.release()
                onCanceled: upRipple.release()
                onClicked: pathBar.goUpRequested()
            }

            ToolTip { text: qsTr("上一级") }
        }
    }

    Component {
        id: refreshToolbarComponent
        Rectangle {
            id: refreshToolbarButton
            width: Theme.toolbarButton
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            radius: width / 2
            color: pathBar.folderActive && refreshMouse.containsMouse
                ? Theme.hover : "transparent"
            opacity: pathBar.folderActive ? 1 : 0.34

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }

            InkRipple { id: refreshRipple; radius: Theme.toolbarButton / 2 }

            function trigger() {
                pathBar.refreshRequested()
            }

            Glyph {
                anchors.centerIn: parent
                width: Theme.toolbarIcon
                height: Theme.toolbarIcon
                kind: "refresh"
                tint: refreshMouse.containsMouse && pathBar.folderActive
                    ? pathBar.textColor : pathBar.mutedColor
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("刷新")

            activeFocusOnTab: pathBar.folderActive || activeFocus
            border.width: activeFocus ? 2 : 0
            border.color: Theme.accent
            Keys.onReturnPressed: {
                refreshRipple.pulse()
                trigger()
            }
            Keys.onSpacePressed: {
                refreshRipple.pulse()
                trigger()
            }

            MouseArea {
                id: refreshMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { refreshRipple.burst(mouse.x, mouse.y) }
                onReleased: refreshRipple.release()
                onCanceled: refreshRipple.release()
                onClicked: refreshToolbarButton.trigger()
            }

            ToolTip { text: qsTr("刷新") }
        }
    }

    // ── Search ────────────────────────────────────────────────────
    Component {
        id: searchToolbarComponent
        Item {
            id: searchSlot

            height: Theme.toolbarButton
            width: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            visible: pathBar.folderActive

            opacity: pathBar.remoteLocation ? 0.35 : 1

            activeFocusOnTab: !pathBar.remoteLocation || activeFocus
            Keys.onReturnPressed: {
                searchRipple.pulse()
                pathBar.openSearchRequested()
            }
            Keys.onSpacePressed: {
                searchRipple.pulse()
                pathBar.openSearchRequested()
            }

            Rectangle {
                anchors.fill: parent
                radius: width / 2
                color: pathBar.searchOpen
                    ? Theme.selection
                    : (searchIconMouse.containsMouse ? Theme.hover : "transparent")
                border.width: searchSlot.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                InkRipple { id: searchRipple; radius: Theme.toolbarButton / 2 }

                Glyph {
                    anchors.centerIn: parent
                    width: Theme.toolbarIcon
                    height: Theme.toolbarIcon
                    kind: "search"
                    tint: pathBar.searchOpen ? Theme.selectionInk
                        : (searchIconMouse.containsMouse && !pathBar.remoteLocation
                            ? pathBar.textColor : pathBar.mutedColor)
                }

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("搜索")

                MouseArea {
                    id: searchIconMouse
                    anchors.fill: parent
                    enabled: !pathBar.remoteLocation
                    hoverEnabled: true
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onPressed: function (mouse) { searchRipple.burst(mouse.x, mouse.y) }
                    onReleased: searchRipple.release()
                    onCanceled: searchRipple.release()
                    onClicked: pathBar.openSearchRequested()
                }

                ToolTip { text: qsTr("搜索") }
            }
        }
    }

    // ── Trash ─────────────────────────────────────────────────────
    // Emptying the bin is a text action that only exists here, and only
    // while there is something to empty. The hover is the only place it
    // turns dangerous.
    Component {
        id: trashToolbarComponent
        Rectangle {
            id: trashClear
            // Longer translations (e.g. "Очистить", "空にする") widen
            // this text action instead of overflowing a fixed 44 dp.
            width: visible ? Math.max(48, trashClearLabel.implicitWidth + 24) : 0
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            radius: height / 2
            visible: pathBar.trashActive && pathBar.trashCount > 0
            color: trashClearMouse.containsMouse ? Theme.hover : "transparent"

            Text {
                id: trashClearLabel
                anchors.centerIn: parent
                text: qsTr("清空")
                color: trashClearMouse.containsMouse ? Theme.danger : pathBar.mutedColor
                font.pixelSize: Theme.typeCaption
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("清空回收站")

            activeFocusOnTab: trashClear.visible || trashClear.activeFocus
            border.width: trashClear.activeFocus ? 2 : 0
            border.color: Theme.accent
            Keys.onReturnPressed: pathBar.emptyTrashRequested()
            Keys.onSpacePressed: pathBar.emptyTrashRequested()

            ToolTip { text: qsTr("清空回收站…") }

            MouseArea {
                id: trashClearMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: pathBar.emptyTrashRequested()
            }
        }
    }

    // ── View ──────────────────────────────────────────────────────
    // An M3 Expressive connected button group switches the view
    // directly (list / grid / column), the way Finder and Files put a
    // segmented view switcher in the toolbar; the trailing chevron
    // opens the full display menu (sort, group, density, columns).
    Component {
        id: viewToolbarComponent
        Item {
            id: viewSlot
            width: viewGroup.implicitWidth + 24
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height
            visible: pathBar.folderActive

            ButtonGroup {
                id: viewGroup
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                segmentHeight: Theme.toolbarButton
                iconEdge: 18
                model: [
                    { id: "list", glyph: "list", tip: qsTr("列表视图") },
                    { id: "grid", glyph: "grid", tip: qsTr("网格视图") },
                    { id: "column", glyph: "column", tip: qsTr("分栏视图") }
                ]
                currentId: ExplorerPrefs.viewMode
                onSelected: function (id) { ExplorerPrefs.setString("viewMode", id) }
            }

            Item {
                id: viewMenuButton
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                width: 24
                height: Theme.toolbarButton

                activeFocusOnTab: pathBar.folderActive || activeFocus
                Keys.onReturnPressed: pathBar.displayMenuRequested()
                Keys.onSpacePressed: pathBar.displayMenuRequested()

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: viewMenuMouse.containsMouse || pathBar.displayMenuShown
                        ? Theme.hover : "transparent"
                    border.width: viewMenuButton.activeFocus ? 2 : 0
                    border.color: Theme.accent

                    Glyph {
                        anchors.centerIn: parent
                        width: 11
                        height: 11
                        kind: "chevronDown"
                        tint: viewMenuMouse.containsMouse || pathBar.displayMenuShown
                            ? pathBar.textColor : pathBar.mutedColor
                    }
                }

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("显示菜单")
                Accessible.onPressAction: pathBar.displayMenuRequested()

                MouseArea {
                    id: viewMenuMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: pathBar.displayMenuRequested()
                }

                ToolTip { text: qsTr("排序、分组与密度") }
            }
        }
    }

    // ── More ──────────────────────────────────────────────────────
    // Refresh, the visibility toggles, filters and settings live here
    // now that the sidebar gives up its hamburger and the status bar
    // gives up its settings text.
    Component {
        id: moreToolbarComponent
        Item {
            id: moreSlot
            width: Theme.toolbarButton
            height: Theme.toolbarButton
            implicitWidth: width
            implicitHeight: height

            activeFocusOnTab: true
            Keys.onReturnPressed: {
                moreRipple.pulse()
                moreSlot.openMenu()
            }
            Keys.onSpacePressed: {
                moreRipple.pulse()
                moreSlot.openMenu()
            }

            function openMenu() {
                pathBar.moreMenuRequested()
            }

            Rectangle {
                anchors.fill: parent
                radius: width / 2
                color: moreMouse.containsMouse || pathBar.moreMenuShown
                    ? Theme.hover : "transparent"
                border.width: moreSlot.activeFocus ? 2 : 0
                border.color: Theme.accent

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                InkRipple { id: moreRipple; radius: Theme.toolbarButton / 2 }

                Glyph {
                    anchors.centerIn: parent
                    width: Theme.toolbarIcon
                    height: Theme.toolbarIcon
                    kind: "more"
                    tint: moreMouse.containsMouse || pathBar.moreMenuShown
                        ? pathBar.textColor : pathBar.mutedColor
                }
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("更多")
            Accessible.onPressAction: moreSlot.openMenu()

            MouseArea {
                id: moreMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { moreRipple.burst(mouse.x, mouse.y) }
                onReleased: moreRipple.release()
                onCanceled: moreRipple.release()
                onClicked: moreSlot.openMenu()
            }

            ToolTip { text: qsTr("更多") }
        }
    }

    component ToolbarExtraButton: Item {
        id: extraBtn
        property string glyph: "folder"
        property string tip: ""
        property bool active: false
        property bool available: true
        /// Whether the action belongs on the bar for this surface.
        /// `visible` is not enough: a narrow window or open search
        /// hides the Loader, and that hides the child item's
        /// `visible` too, while the overflow menu still needs to
        /// know which folded actions exist.
        property bool present: true
        signal triggered()

        visible: present
        width: visible ? Theme.toolbarButton : 0
        height: Theme.toolbarButton
        implicitWidth: width
        implicitHeight: height
        opacity: available ? 1 : 0.42
        activeFocusOnTab: visible && available
        Keys.onReturnPressed: if (available) { extraRipple.pulse(); triggered() }
        Keys.onSpacePressed: if (available) { extraRipple.pulse(); triggered() }

        Accessible.role: Accessible.Button
        Accessible.name: extraBtn.tip
        Accessible.checkable: true
        Accessible.checked: extraBtn.active
        Accessible.onPressAction: if (extraBtn.available) extraBtn.triggered()

        Rectangle {
            anchors.fill: parent
            radius: width / 2
            color: extraBtn.active
                ? Theme.accentSoft
                : (extraMouse.containsMouse && extraBtn.available ? Theme.hover : "transparent")
            border.width: extraBtn.activeFocus ? 2 : 0
            border.color: Theme.accent

            InkRipple { id: extraRipple; radius: Theme.toolbarButton / 2 }

            Glyph {
                anchors.centerIn: parent
                width: Theme.toolbarIcon
                height: Theme.toolbarIcon
                kind: extraBtn.glyph
                tint: extraBtn.active ? Theme.accent : pathBar.mutedColor
            }
        }

        MouseArea {
            id: extraMouse
            anchors.fill: parent
            hoverEnabled: true
            enabled: extraBtn.available
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
            onPressed: function (mouse) { extraRipple.burst(mouse.x, mouse.y) }
            onReleased: extraRipple.release()
            onCanceled: extraRipple.release()
            onClicked: extraBtn.triggered()
        }

        ToolTip { text: extraBtn.tip }
    }

    Component {
        id: newFolderToolbarComponent
        ToolbarExtraButton {
            present: pathBar.folderActive && !pathBar.remoteLocation
            glyph: "plus"
            tip: qsTr("新建文件夹")
            onTriggered: pathBar.newFolderRequested()
        }
    }

    Component {
        id: splitToolbarComponent
        ToolbarExtraButton {
            present: pathBar.folderActive
            glyph: "split"
            tip: qsTr("分栏")
            active: ExplorerPrefs.splitEnabled
            onTriggered: ExplorerPrefs.setBool("splitEnabled", !ExplorerPrefs.splitEnabled)
        }
    }

    Component {
        id: terminalToolbarComponent
        ToolbarExtraButton {
            present: pathBar.folderActive && !pathBar.remoteLocation
            glyph: "terminal"
            tip: qsTr("终端")
            active: pathBar.terminalActive
            onTriggered: pathBar.toggleTerminalRequested()
        }
    }

    Component {
        id: copyPathToolbarComponent
        ToolbarExtraButton {
            present: pathBar.folderActive && pathBar.activePath !== ""
            glyph: "copy"
            tip: qsTr("复制当前路径")
            onTriggered: {
                if (Workspace.copyText(pathBar.activePath))
                    pathBar.pathCopied()
            }
        }
    }

    Component {
        id: hiddenToolbarComponent
        ToolbarExtraButton {
            present: pathBar.folderActive
            glyph: "eye"
            tip: qsTr("显示隐藏文件")
            active: ExplorerPrefs.showHiddenFiles
            onTriggered: ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
        }
    }

    // Narrow-window (< 840 dp) sidebar drawer trigger: gives a clear
    // top-left affordance whenever the docked rail auto-collapses.
    M3Button {
        id: narrowSidebarBtn
        anchors.left: parent.left
        anchors.leftMargin: 6
        anchors.verticalCenter: parent.verticalCenter
        visible: pathBar.narrowWindow && !pathBar.settingsActive
        variant: pathBar.sidebarShown ? "tonal" : "icon"
        size: "lg"
        glyph: "panel"
        tip: pathBar.sidebarShown ? qsTr("收起侧栏") : qsTr("展开侧栏")
        onClicked: pathBar.toggleSidebarRequested()
    }

    Row {
        id: leadingToolbar
        anchors.left: narrowSidebarBtn.visible ? narrowSidebarBtn.right : parent.left
        anchors.leftMargin: narrowSidebarBtn.visible ? 2 : 8
        anchors.verticalCenter: parent.verticalCenter
        // A positioner does not take its implicit width as `width`;
        // the path field anchors to this row's right edge.
        width: implicitWidth
        spacing: 2

        Repeater {
            id: leadingToolbarRepeater
            model: pathBar.toolbarLeadingItems
            delegate: Loader {
                id: leadingToolbarLoader
                required property int index
                required property string modelData
                sourceComponent: pathBar.toolbarComponent(modelData)

                DragHandler {
                    target: null
                    xAxis.enabled: true
                    yAxis.enabled: false
                    property real pressX: 0
                    onActiveChanged: {
                        if (active) {
                            pressX = centroid.scenePosition.x
                        } else {
                            pathBar.toolbarDragFinished("leading",
                                                   leadingToolbarLoader.index,
                                                   pressX + activeTranslation.x)
                        }
                    }
                }
            }
        }
    }

    Item {
        id: navSeparator
        anchors.left: leadingToolbar.right
        anchors.leftMargin: 0
        anchors.verticalCenter: parent.verticalCenter
        width: 0
        height: 16
        visible: false
    }

    Item {
        id: pathField
        anchors.left: navSeparator.right
        anchors.leftMargin: 6
        anchors.right: toolbarRightCluster.left
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        // Chrome Desktop Omnibox pill height.
        height: Theme.locationBarHeight

        // One Chrome-style capsule Omnibox, three modes + surface state.
        Locator {
            id: locator
            anchors.fill: parent
            compactTrail: pathBar.narrowWindow
            mode: !pathBar.folderActive ? "surface"
                : (pathBar.searchOpen ? "search"
                    : (pathBar.pathEditing ? "address" : "breadcrumb"))
            interactive: pathBar.folderActive
            surfaceTitle: pathBar.surfaceTitle
            surfaceGlyph: pathBar.settingsActive ? "gear"
                : (pathBar.trashActive ? "trash" : "home")
            isRemote: pathBar.remoteLocation
            isFavorite: pathBar.currentFavorite
            names: pathBar.breadcrumbNames
            paths: pathBar.breadcrumbPaths
            dark: pathBar.dark
            accent: pathBar.accent
            textColor: pathBar.textColor
            mutedColor: pathBar.mutedColor
            paneFocused: pathBar.splitActive && !pathBar.splitFocused
            addressPath: pathBar.activePath
            searchMode: pathBar.searchMode
            searchBusy: pathBar.searchBusy
            searchText: pathBar.searchQuery
            expandedPath: pathBar.expandedCrumbPath

            onCrumbActivated: function (path) {
                pathBar.navigateRequested(path)
            }
            onAncestorsRequested: function (x, y, names, paths) {
                pathBar.breadcrumbAncestorsRequested(x, y, names, paths)
            }
            onChildrenRequested: function (x, y, path) {
                pathBar.breadcrumbChildrenRequested(x, y, path)
            }
            onFilesDropped: function (paths, path) {
                pathBar.filesDropped(paths, path)
            }
            onContextMenuRequested: function (x, y) {
                pathBar.breadcrumbContextMenuRequested(x, y)
            }
            onAddressRequested: pathBar.addressRequested()
            onAddressAccepted: function (path) {
                pathBar.navigateRequested(path)
            }
            onAddressCanceled: pathBar.addressCanceled()
            onSearchEdited: function (value) {
                pathBar.searchEdited(value)
            }
            onSearchCleared: pathBar.searchEdited("")
            onSearchDismissed: pathBar.closeSearchRequested()
            onModeRequested: function (mode) { pathBar.searchModeRequested(mode) }
            onFavoriteToggled: {
                if (pathBar.folderActive && pathBar.activePath !== "")
                    Workspace.toggleFavorite(pathBar.activePath)
            }
            onCopyPathRequested: {
                if (pathBar.folderActive && pathBar.activePath !== "" && Workspace.copyText(pathBar.activePath))
                    pathBar.pathCopied()
            }
        }
    }

    // The trailing actions are the same model as the leading ones,
    // mirrored on the other side of the address bar. The address field
    // is measured against this box, so the box — not the row — is what
    // moves: opening search, or a narrow window, folds the extras into
    // "更多" and the field takes the room they used (§A3, §B1).
    // Right-side toolbar cluster: primary "新建" split button and the
    // customizable trailing actions (which already own the view mode
    // switcher + display menu chevron). Secondary chrome yields while
    // searching so the Omnibox capsule expands smoothly across the bar.
    Row {
        id: toolbarRightCluster

        anchors.right: parent.right
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        spacing: Theme.space100

        M3SplitButton {
            id: newSplitButton
            anchors.verticalCenter: parent.verticalCenter
            visible: pathBar.folderActive && !pathBar.remoteLocation && !pathBar.searchOpen
            compact: pathBar.narrowWindow
            menuOpen: pathBar.newMenuShown
            tone: "filled"
            onPrimaryClicked: pathBar.newFolderRequested()
            onMenuRequested: function (x, y) { pathBar.newMenuRequested(x, y) }
        }

        Item {
            id: trailingToolbar

            readonly property real targetWidth: trailingRow.implicitWidth
            /// The width the box last left, so the next change knows how far
            /// it travels (§B2). It only moves when the target does, which
            /// keeps the duration stable while the animation runs.
            property real settledWidth: 0

            anchors.verticalCenter: parent.verticalCenter
            width: trailingToolbar.targetWidth
            height: trailingRow.implicitHeight

            onTargetWidthChanged: trailingToolbar.settledWidth = trailingToolbar.width

            Behavior on width {
                enabled: Theme.motion
                NumberAnimation {
                    duration: Theme.motionFor(
                        Math.abs(trailingToolbar.targetWidth
                                 - trailingToolbar.settledWidth),
                        trailingToolbar.targetWidth)
                    easing.type: Easing.OutCubic
                }
            }

            Row {
                id: trailingRow
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                width: implicitWidth
                spacing: 2

                Repeater {
                    id: extraToolbarRepeater
                    model: pathBar.toolbarExtraItems
                    delegate: Loader {
                        required property string modelData
                        sourceComponent: pathBar.toolbarComponent(modelData)
                        visible: !pathBar.searchOpen && !pathBar.narrowWindow
                    }
                }

                Repeater {
                    id: trailingToolbarRepeater
                    model: pathBar.toolbarTrailingItems
                    delegate: Loader {
                        id: trailingToolbarLoader
                        required property int index
                        required property string modelData
                        sourceComponent: pathBar.toolbarComponent(modelData)

                        DragHandler {
                            target: null
                            xAxis.enabled: true
                            yAxis.enabled: false
                            property real pressX: 0
                            onActiveChanged: {
                                if (active) {
                                    pressX = centroid.scenePosition.x
                                } else {
                                    pathBar.toolbarDragFinished("trailing",
                                                           trailingToolbarLoader.index,
                                                           pressX + activeTranslation.x)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
