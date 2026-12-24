pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Directory comparison banner extracted from `ShellWindow.qml`.
Rectangle {
    id: compareBanner

    property color hairline: Theme.hairline

    signal refreshCompareRequested()

    height: visible ? 38 : 0
    color: Theme.surface
    z: 22

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.ruleWidth(Screen.devicePixelRatio)
        color: compareBanner.hairline
    }

    Row {
        anchors.left: parent.left
        anchors.leftMargin: 12
        anchors.right: compareControls.left
        anchors.rightMargin: 10
        anchors.verticalCenter: parent.verticalCenter
        height: parent.height
        spacing: 8
        Accessible.ignored: true

        Rectangle {
            width: 7
            height: 7
            radius: 3.5
            y: Math.round((parent.height - height) / 2)
            color: CompareBridge.busy ? Theme.accent
                : (CompareBridge.error !== "" ? Theme.danger
                    : (CompareBridge.totalDiffs > 0 ? Theme.warning : Theme.success))
        }

        Text {
            width: Math.max(0, parent.width - 15)
            y: Math.round((parent.height - height) / 2)
            text: CompareBridge.error !== ""
                ? Localize.message(CompareBridge.error)
                : (CompareBridge.busy
                    ? qsTr("正在对比目录…")
                    : (CompareBridge.totalDiffs === 0
                        ? qsTr("两栏目录完全一致")
                        : Localize.message(CompareBridge.summaryText)))
            color: CompareBridge.error !== "" ? Theme.danger : Theme.ink
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeCaption
            elide: Text.ElideRight
        }
    }

    Row {
        id: compareControls
        anchors.right: parent.right
        anchors.rightMargin: 10
        anchors.verticalCenter: parent.verticalCenter
        height: 26
        spacing: 6
        Accessible.ignored: true

        M3Chip {
            anchors.verticalCenter: parent.verticalCenter
            pill: true
            label: qsTr("只看差异")
            active: CompareBridge.diffOnly
            tip: qsTr("只看差异")
            onClicked: CompareBridge.setDiffOnly(!CompareBridge.diffOnly)
        }

        M3Chip {
            anchors.verticalCenter: parent.verticalCenter
            pill: true
            label: qsTr("SHA-256 校验")
            active: CompareBridge.checkHashes
            tip: qsTr("切换 SHA-256 内容哈希校验")
            onClicked: {
                CompareBridge.setCheckHashes(!CompareBridge.checkHashes)
                compareBanner.refreshCompareRequested()
            }
        }

        M3Button {
            anchors.verticalCenter: parent.verticalCenter
            size: "sm"
            variant: "outlined"
            enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
            label: qsTr("左 → 右")
            tip: qsTr("同步左栏差异到右栏")
            Accessible.name: qsTr("同步左栏差异到右栏")
            onClicked: CompareBridge.requestSyncPlan("leftToRight")
        }

        M3Button {
            anchors.verticalCenter: parent.verticalCenter
            size: "sm"
            variant: "outlined"
            enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
            label: qsTr("右 → 左")
            tip: qsTr("同步右栏差异到左栏")
            Accessible.name: qsTr("同步右栏差异到左栏")
            onClicked: CompareBridge.requestSyncPlan("rightToLeft")
        }

        M3Button {
            anchors.verticalCenter: parent.verticalCenter
            size: "sm"
            variant: "tonal"
            enabled: !CompareBridge.busy && CompareBridge.totalDiffs > 0
            label: qsTr("双向同步")
            tip: qsTr("双向同步较新与缺失文件")
            Accessible.name: qsTr("双向同步较新与缺失文件")
            onClicked: CompareBridge.requestSyncPlan("bidirectional")
        }

        Rectangle {
            id: closeCompareBtn
            anchors.verticalCenter: parent.verticalCenter
            width: 26
            height: 26
            radius: Theme.radiusFull
            color: closeCompareMouse.containsMouse || activeFocus ? Theme.hover : "transparent"
            border.width: activeFocus ? 2 : 0
            border.color: Theme.primary
            activeFocusOnTab: compareBanner.visible
            Keys.onReturnPressed: CompareBridge.clear()
            Keys.onSpacePressed: CompareBridge.clear()
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("关闭目录对比")
            Accessible.onPressAction: CompareBridge.clear()

            Glyph {
                anchors.centerIn: parent
                kind: "close"
                width: 12
                height: 12
                tint: Theme.inkSecondary
            }

            ToolTip { text: qsTr("关闭目录对比") }

            MouseArea {
                id: closeCompareMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: CompareBridge.clear()
            }
        }
    }
}
