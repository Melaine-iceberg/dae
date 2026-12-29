pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import dae.m3 1.0

// High-resolution image preview card with EXIF orientation, SVG vector
// rasterization, and Ctrl+wheel / double-click zoom extracted from `Inspector.qml`.
Rectangle {
    id: thumbnailCard

    property var inspector: null
    property PreviewController controller: null

    visible: thumbnailCard.inspector !== null && thumbnailCard.inspector.showsThumbnail
    width: parent ? parent.width : 0
    height: thumbnailCard.inspector !== null ? thumbnailCard.inspector.contentWellHeight : 128
    radius: Theme.radiusMd
    color: thumbnailCard.inspector !== null ? thumbnailCard.inspector.wellColor : Theme.surfaceContainerLowest
    clip: true

    readonly property bool showsImage: thumbnail.status === Image.Ready
        || (thumbnail.status === Image.Loading && thumbnail.hadImage)
    readonly property real fitWidth: Math.max(40, width - 16)
    readonly property real fitHeight: Math.max(40, height - 16)
    readonly property int nativeW: thumbnailCard.controller !== null && thumbnailCard.controller.imageNativeWidth > 0
        ? thumbnailCard.controller.imageNativeWidth
        : (thumbnail.implicitWidth > 0 ? thumbnail.implicitWidth : 0)
    readonly property int nativeH: thumbnailCard.controller !== null && thumbnailCard.controller.imageNativeHeight > 0
        ? thumbnailCard.controller.imageNativeHeight
        : (thumbnail.implicitHeight > 0 ? thumbnail.implicitHeight : 0)
    readonly property real zoom: thumbnailCard.inspector !== null ? thumbnailCard.inspector.imageZoom : 1.0
    readonly property real dpr: thumbnailCard.inspector !== null ? thumbnailCard.inspector.previewDpr : 1.0

    Flickable {
        id: imageFlick
        anchors.fill: parent
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        interactive: thumbnailCard.zoom > 1.01
        contentWidth: Math.max(width, Math.round(thumbnailCard.fitWidth * thumbnailCard.zoom) + 16)
        contentHeight: Math.max(height, Math.round(thumbnailCard.fitHeight * thumbnailCard.zoom) + 16)

        WheelHandler {
            acceptedModifiers: Qt.ControlModifier
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            onWheel: function (event) {
                if (thumbnailCard.inspector === null)
                    return
                const step = event.angleDelta.y > 0 ? 0.25 : -0.25
                thumbnailCard.inspector.imageZoom = Math.max(1.0, Math.min(4.0, Math.round((thumbnailCard.zoom + step) * 20) / 20))
                event.accepted = true
            }
        }

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.LeftButton
            Accessible.ignored: true
            onDoubleClicked: {
                if (thumbnailCard.inspector === null)
                    return
                thumbnailCard.inspector.imageZoom = thumbnailCard.zoom > 1.05 ? 1.0 : 2.0
                imageFlick.contentX = 0
                imageFlick.contentY = 0
            }
        }

        Item {
            width: imageFlick.contentWidth
            height: imageFlick.contentHeight

            Image {
                id: thumbnail
                anchors.centerIn: parent
                width: Math.round(thumbnailCard.fitWidth * thumbnailCard.zoom)
                height: Math.round(thumbnailCard.fitHeight * thumbnailCard.zoom)
                source: thumbnailCard.inspector !== null ? thumbnailCard.inspector.imagePreviewSource : ""
                sourceSize: thumbnailCard.controller !== null && thumbnailCard.controller.imageIsVector
                    ? Qt.size(
                        Math.min(4096, Math.max(256, Math.ceil(width * thumbnailCard.dpr / 64) * 64)),
                        Math.min(4096, Math.max(256, Math.ceil(height * thumbnailCard.dpr / 64) * 64)))
                    : Qt.size(0, 0)
                fillMode: Image.PreserveAspectFit
                autoTransform: true
                mipmap: true
                smooth: true
                asynchronous: true
                cache: false
                retainWhileLoading: true
                visible: thumbnailCard.showsImage

                property bool hadImage: false
                onStatusChanged: if (status === Image.Ready) hadImage = true
                onSourceChanged: if (source === "") hadImage = false
            }
        }
    }

    Rectangle {
        visible: thumbnailCard.showsImage && thumbnailCard.nativeW > 0 && thumbnailCard.nativeH > 0
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 8
        radius: height / 2
        height: 22
        width: imageInfoRow.implicitWidth + 14
        color: thumbnailCard.inspector !== null && thumbnailCard.inspector.dark ? "#cc101216" : "#ddeef1f5"
        border.width: Theme.ruleWidth(thumbnailCard.dpr)
        border.color: Theme.glassEdge

        Row {
            id: imageInfoRow
            anchors.centerIn: parent
            spacing: 6

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: thumbnailCard.nativeW + " × " + thumbnailCard.nativeH
                    + (thumbnailCard.zoom > 1.01 ? " · " + Math.round(thumbnailCard.zoom * 100) + "%" : "")
                color: thumbnailCard.inspector !== null && thumbnailCard.inspector.dark ? "#e6e9ef" : "#22262e"
                font.family: Theme.monoFamily
                font.pixelSize: Theme.typeMicro
                font.features: { "tnum": 1 }
            }

            Text {
                visible: thumbnailCard.zoom > 1.01
                anchors.verticalCenter: parent.verticalCenter
                text: qsTranslate("Inspector", "复位")
                color: thumbnailCard.inspector !== null ? thumbnailCard.inspector.accent : Theme.accent
                font.pixelSize: Theme.typeMicro

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTranslate("Inspector", "复位图片缩放")
                    onClicked: {
                        if (thumbnailCard.inspector !== null)
                            thumbnailCard.inspector.imageZoom = 1.0
                        imageFlick.contentX = 0
                        imageFlick.contentY = 0
                    }
                }
            }
        }
    }

    Rectangle {
        visible: thumbnailCard.controller !== null && thumbnailCard.controller.documentLoading
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.top: parent.top
        anchors.topMargin: 10
        height: 32
        width: docLoadThumbRow.implicitWidth + 16
        radius: height / 2
        color: thumbnailCard.inspector !== null && thumbnailCard.inspector.dark ? "#ee1f2329" : "#f2ffffff"
        border.width: Theme.ruleWidth(thumbnailCard.dpr)
        border.color: Theme.glassEdge

        Row {
            id: docLoadThumbRow
            anchors.centerIn: parent
            spacing: 8
            M3Loader {
                anchors.verticalCenter: parent.verticalCenter
                width: 22
                height: 22
                contained: true
                running: thumbnailCard.controller !== null && thumbnailCard.controller.documentLoading
            }
            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTranslate("Inspector", "正在渲染完整版面…")
                color: thumbnailCard.inspector !== null ? thumbnailCard.inspector.textColor : Theme.ink
                font.pixelSize: Theme.typeCaption
                font.weight: Font.Medium
            }
        }
    }

    Column {
        id: imageLoadingOverlay
        property bool showDelayed: false
        anchors.centerIn: parent
        visible: thumbnail.status === Image.Loading && imageLoadingOverlay.showDelayed
        spacing: 10

        Timer {
            interval: 160
            repeat: false
            running: thumbnail.status === Image.Loading
            onTriggered: imageLoadingOverlay.showDelayed = true
        }
        Connections {
            target: thumbnail
            function onStatusChanged(): void {
                if (thumbnail.status !== Image.Loading)
                    imageLoadingOverlay.showDelayed = false
            }
        }

        M3Loader {
            anchors.horizontalCenter: parent.horizontalCenter
            width: 48
            height: 48
            contained: true
            running: imageLoadingOverlay.visible
        }

        Rectangle {
            visible: !thumbnailCard.showsImage
            anchors.horizontalCenter: parent.horizontalCenter
            height: 24
            width: imgLoadLabel.implicitWidth + 16
            radius: height / 2
            color: thumbnailCard.inspector !== null && thumbnailCard.inspector.dark ? "#cc101216" : "#ddedf2fa"

            Text {
                id: imgLoadLabel
                anchors.centerIn: parent
                text: qsTranslate("Inspector", "正在加载高清图片…")
                color: thumbnailCard.inspector !== null ? thumbnailCard.inspector.mutedColor : Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
            }
        }
    }

    Text {
        anchors.centerIn: parent
        visible: !thumbnailCard.showsImage && thumbnail.status === Image.Error
        text: qsTranslate("Inspector", "无法生成缩略图")
        color: thumbnailCard.inspector !== null ? thumbnailCard.inspector.faintColor : Theme.inkTertiary
        font.pixelSize: Theme.typeCaption
    }
}
