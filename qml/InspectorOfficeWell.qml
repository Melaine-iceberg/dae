pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import dae.m3 1.0
import "Localize.js" as Localize

// Extracted Office document preview card extracted from `Inspector.qml`.
Rectangle {
    id: officeCard

    property var inspector: null
    property PreviewController controller: null

    readonly property alias scroller: officeScroller

    visible: officeCard.inspector !== null && officeCard.inspector.showsOffice
    width: parent ? parent.width : 0
    height: officeCard.inspector !== null ? officeCard.inspector.contentWellHeight : 128
    radius: Theme.radiusMd
    color: officeCard.inspector !== null ? officeCard.inspector.wellColor : Theme.surfaceContainerLowest
    clip: true

    Rectangle {
        id: officeBanner
        visible: officeCard.controller !== null && officeCard.inspector !== null
            && ((officeCard.controller.documentLoading && officeCard.controller.hasOffice)
                || (officeCard.controller.hasDocument && officeCard.inspector.forceOfficeText))
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: officeCard.controller !== null && officeCard.controller.documentLoading ? 38 : 30
        color: Theme.surfaceContainerHigh

        Row {
            anchors.left: parent.left
            anchors.leftMargin: 10
            anchors.verticalCenter: parent.verticalCenter
            anchors.verticalCenterOffset: officeCard.controller !== null && officeCard.controller.documentLoading ? -2 : 0
            spacing: 8

            M3Loader {
                visible: officeCard.controller !== null && officeCard.controller.documentLoading
                anchors.verticalCenter: parent.verticalCenter
                width: 24
                height: 24
                contained: true
                running: visible
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: officeCard.controller !== null && officeCard.controller.documentLoading
                    ? qsTranslate("Inspector", "正在渲染完整版面，先显示文本内容…")
                    : qsTranslate("Inspector", "当前显示提取的纯文本")
                color: officeCard.controller !== null && officeCard.controller.documentLoading
                    ? (officeCard.inspector !== null ? officeCard.inspector.textColor : Theme.ink)
                    : (officeCard.inspector !== null ? officeCard.inspector.mutedColor : Theme.inkSecondary)
                font.pixelSize: Theme.typeCaption
                font.weight: officeCard.controller !== null && officeCard.controller.documentLoading
                    ? Font.Medium : Font.Normal
            }
        }

        Text {
            visible: officeCard.inspector !== null && officeCard.controller !== null
                && (officeCard.controller.hasDocument || officeCard.inspector.nativeAvailableForCurrent)
                && officeCard.inspector.forceOfficeText
            anchors.right: parent.right
            anchors.rightMargin: 10
            anchors.verticalCenter: parent.verticalCenter
            text: qsTranslate("Inspector", "返回版面预览")
            color: officeCard.inspector !== null ? officeCard.inspector.accent : Theme.accent
            font.pixelSize: Theme.typeMicro
            font.weight: Font.Medium

            MouseArea {
                anchors.fill: parent
                anchors.margins: -4
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.Button
                Accessible.name: qsTranslate("Inspector", "返回版面预览")
                onClicked: if (officeCard.inspector !== null) officeCard.inspector.forceOfficeText = false
            }
        }

        M3Progress {
            visible: officeCard.controller !== null && officeCard.controller.documentLoading
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            indeterminate: true
            wavy: true
            thickness: 3
            height: 6
        }

        Rectangle {
            visible: officeCard.controller !== null && !officeCard.controller.documentLoading
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(officeCard.inspector !== null ? officeCard.inspector.previewDpr : 1)
            color: officeCard.inspector !== null ? officeCard.inspector.hairline : Theme.hairline
        }
    }

    Column {
        anchors.centerIn: parent
        width: Math.min(parent.width - 32, 220)
        visible: officeCard.controller !== null && officeCard.controller.documentLoading && !officeCard.controller.hasOffice
        spacing: 12

        M3Loader {
            anchors.horizontalCenter: parent.horizontalCenter
            width: 48
            height: 48
            contained: true
            running: visible
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: qsTranslate("Inspector", "正在渲染完整版面")
            color: officeCard.inspector !== null ? officeCard.inspector.textColor : Theme.ink
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeBody
            font.weight: Font.Medium
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: qsTranslate("Inspector", "大文件可能需要几秒钟")
            color: officeCard.inspector !== null ? officeCard.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }

        M3Progress {
            anchors.horizontalCenter: parent.horizontalCenter
            width: Math.min(148, parent.width)
            indeterminate: true
            wavy: true
            thickness: 4
        }
    }

    Flickable {
        id: officeScroller
        visible: officeCard.controller !== null && !(officeCard.controller.documentLoading && !officeCard.controller.hasOffice)
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: officeBanner.visible ? officeBanner.bottom : parent.top
        anchors.bottom: parent.bottom
        anchors.margins: 1
        contentWidth: width
        contentHeight: officeText.contentHeight + 16
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        TextEdit {
            id: officeText
            x: 12
            y: 10
            width: parent.width - 24
            height: Math.max(contentHeight, parent.height - 20)
            readOnly: true
            selectByMouse: true
            text: officeCard.controller !== null
                ? (officeCard.controller.hasOffice ? officeCard.controller.officeHtml
                    : Localize.message(officeCard.controller.officeError))
                : ""
            color: officeCard.inspector !== null ? officeCard.inspector.textColor : Theme.ink
            selectionColor: officeCard.inspector !== null ? officeCard.inspector.accent : Theme.accent
            selectedTextColor: Theme.inkOnAccent
            font.pixelSize: Theme.typeCaption
            textFormat: officeCard.controller !== null && officeCard.controller.hasOffice
                ? TextEdit.RichText : TextEdit.PlainText
            wrapMode: TextEdit.Wrap

            Accessible.role: Accessible.StaticText
            Accessible.name: qsTranslate("Inspector", "文档预览")
            Accessible.description: officeCard.controller !== null && officeCard.controller.hasOffice
                ? qsTranslate("Inspector", "Office 文档正文")
                : (officeCard.controller !== null ? Localize.message(officeCard.controller.officeError) : "")
        }
    }

    Text {
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 6
        visible: officeCard.controller !== null && officeCard.controller.hasOffice && officeCard.controller.officeTruncated
        text: qsTranslate("Inspector", "内容过长，仅显示开头部分")
        color: officeCard.inspector !== null ? officeCard.inspector.faintColor : Theme.inkTertiary
        font.pixelSize: Theme.typeCaption
    }
}
