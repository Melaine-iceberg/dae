pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Floating quick-action pill between split panes extracted from `ShellWindow.qml`.
Rectangle {
    id: splitQuickBar

    property color hairline: Theme.hairline
    property bool transferActive: false
    property bool splitFocused: false

    signal transferRequested(string mode)
    signal swapRequested()
    signal compareRequested()

    z: 25
    width: 30
    height: splitQuickCol.implicitHeight + 10
    radius: Theme.radiusMd
    color: Theme.field
    border.width: 1
    border.color: splitQuickBar.hairline
    Accessible.ignored: true

    Column {
        id: splitQuickCol
        anchors.centerIn: parent
        spacing: 4

        Rectangle {
            id: quickCopyBtn
            width: 24
            height: 24
            radius: Theme.radiusSm
            color: quickCopyMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
            border.width: activeFocus ? 2 : 0
            border.color: Theme.primary
            opacity: splitQuickBar.transferActive ? 1 : 0.45
            activeFocusOnTab: splitQuickBar.visible && splitQuickBar.transferActive
            Keys.onReturnPressed: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("copy")
            Keys.onSpacePressed: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("copy")
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("复制到对侧窗格 (F5)")
            Accessible.onPressAction: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("copy")

            Glyph {
                anchors.centerIn: parent
                kind: splitQuickBar.splitFocused ? "arrowLeft" : "arrowRight"
                width: 13
                height: 13
                tint: Theme.ink
            }

            MouseArea {
                id: quickCopyMouse
                anchors.fill: parent
                hoverEnabled: true
                enabled: splitQuickBar.transferActive
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: splitQuickBar.transferRequested("copy")
            }

            ToolTip { text: qsTr("复制到对侧窗格 (F5)") }
        }

        Rectangle {
            id: quickMoveBtn
            width: 24
            height: 24
            radius: Theme.radiusSm
            color: quickMoveMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
            border.width: activeFocus ? 2 : 0
            border.color: Theme.primary
            opacity: splitQuickBar.transferActive ? 1 : 0.45
            activeFocusOnTab: splitQuickBar.visible && splitQuickBar.transferActive
            Keys.onReturnPressed: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("cut")
            Keys.onSpacePressed: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("cut")
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("移动到对侧窗格 (Ctrl+F5)")
            Accessible.onPressAction: if (splitQuickBar.transferActive) splitQuickBar.transferRequested("cut")

            Glyph {
                anchors.centerIn: parent
                kind: "cut"
                width: 13
                height: 13
                tint: Theme.ink
            }

            MouseArea {
                id: quickMoveMouse
                anchors.fill: parent
                hoverEnabled: true
                enabled: splitQuickBar.transferActive
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: splitQuickBar.transferRequested("cut")
            }

            ToolTip { text: qsTr("移动到对侧窗格 (Ctrl+F5)") }
        }

        Rectangle {
            id: quickSwapBtn
            width: 24
            height: 24
            radius: Theme.radiusSm
            color: quickSwapMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
            border.width: activeFocus ? 2 : 0
            border.color: Theme.primary
            activeFocusOnTab: splitQuickBar.visible
            Keys.onReturnPressed: splitQuickBar.swapRequested()
            Keys.onSpacePressed: splitQuickBar.swapRequested()
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("交换左右窗格目录")
            Accessible.onPressAction: splitQuickBar.swapRequested()

            Glyph {
                anchors.centerIn: parent
                kind: "refresh"
                width: 13
                height: 13
                tint: Theme.ink
            }

            MouseArea {
                id: quickSwapMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: splitQuickBar.swapRequested()
            }

            ToolTip { text: qsTr("交换左右窗格目录") }
        }

        Rectangle {
            id: quickSyncBtn
            width: 24
            height: 24
            radius: Theme.radiusSm
            color: ExplorerPrefs.syncBrowsing
                ? Theme.accentSoftStrong
                : (quickSyncMouse.containsMouse || activeFocus ? Theme.hover : "transparent")
            border.width: activeFocus ? 2 : (ExplorerPrefs.syncBrowsing ? 1 : 0)
            border.color: activeFocus ? Theme.primary : Theme.accent
            activeFocusOnTab: splitQuickBar.visible
            Keys.onReturnPressed: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
            Keys.onSpacePressed: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
            Accessible.role: Accessible.Button
            Accessible.name: ExplorerPrefs.syncBrowsing
                ? qsTr("关闭同步浏览") : qsTr("开启同步浏览")
            Accessible.onPressAction: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)

            Glyph {
                anchors.centerIn: parent
                kind: "link"
                width: 13
                height: 13
                tint: ExplorerPrefs.syncBrowsing ? Theme.accent : Theme.ink
            }

            MouseArea {
                id: quickSyncMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: ExplorerPrefs.setBool("syncBrowsing", !ExplorerPrefs.syncBrowsing)
            }

            ToolTip {
                text: ExplorerPrefs.syncBrowsing
                    ? qsTr("同步浏览：已开启") : qsTr("同步浏览：已关闭")
            }
        }

        Rectangle {
            id: quickCompareBtn
            width: 24
            height: 24
            radius: Theme.radiusSm
            color: CompareBridge.active
                ? Theme.accentSoftStrong
                : (quickCompareMouse.containsMouse || activeFocus ? Theme.hover : "transparent")
            border.width: activeFocus ? 2 : (CompareBridge.active ? 1 : 0)
            border.color: activeFocus ? Theme.primary : Theme.accent
            activeFocusOnTab: splitQuickBar.visible
            Keys.onReturnPressed: splitQuickBar.compareRequested()
            Keys.onSpacePressed: splitQuickBar.compareRequested()
            Accessible.role: Accessible.Button
            Accessible.name: CompareBridge.active
                ? qsTr("关闭目录对比") : qsTr("对比左右目录")
            Accessible.onPressAction: splitQuickBar.compareRequested()

            Glyph {
                anchors.centerIn: parent
                kind: "check"
                width: 13
                height: 13
                tint: CompareBridge.active ? Theme.accent : Theme.ink
            }

            MouseArea {
                id: quickCompareMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: splitQuickBar.compareRequested()
            }

            ToolTip {
                text: CompareBridge.active
                    ? qsTr("关闭目录对比") : qsTr("对比左右目录")
            }
        }
    }
}
