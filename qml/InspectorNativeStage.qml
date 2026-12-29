pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import dae.m3 1.0
import "Localize.js" as Localize

// Native OS `IPreviewHandler` stage and compact footer extracted from `Inspector.qml`.
Item {
    id: nativeWrap

    property var inspector: null
    property PreviewController controller: null
    property PropertiesController detailsController: null
    property Item headerItem: null
    property bool initialLoadingVisible: false

    readonly property alias nativePreview: nativePreview

    anchors.fill: parent

    Item {
        id: nativeStage
        visible: nativeWrap.inspector !== null && nativeWrap.inspector.showsNativePreview
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: nativeWrap.headerItem !== null ? nativeWrap.headerItem.bottom : parent.top
        anchors.bottom: nativeFooter.top
        clip: true

        Rectangle {
            anchors.fill: parent
            color: nativeWrap.inspector !== null ? nativeWrap.inspector.wellColor : Theme.surfaceContainerLowest
        }

        NativePreviewHost {
            id: nativePreview
            anchors.fill: parent
            path: nativeWrap.inspector !== null ? nativeWrap.inspector.nativeTargetPath : ""
            active: nativeWrap.inspector !== null && nativeWrap.inspector.showsNativePreview && nativeWrap.inspector.visible
            occluded: (nativeWrap.inspector !== null && nativeWrap.inspector.occluded) || nativeWrap.initialLoadingVisible
            dark: nativeWrap.inspector !== null ? nativeWrap.inspector.dark : true
            backgroundColor: nativeWrap.inspector !== null ? nativeWrap.inspector.wellColor : Theme.surfaceContainerLowest
            onEscapePressed: if (nativeWrap.inspector !== null) nativeWrap.inspector.escapePressed()
            onSpacePressed: if (nativeWrap.inspector !== null) nativeWrap.inspector.spacePressed()
            onStateChanged: {
                if (nativeWrap.inspector === null || nativeWrap.controller === null)
                    return
                if (nativePreview.failed && nativeWrap.inspector.nativeAvailableForCurrent
                        && !nativeWrap.inspector.forceOfficeText && !nativeWrap.controller.hasDocument
                        && !nativeWrap.controller.documentLoading) {
                    nativeWrap.controller.requestDocumentConversion()
                }
            }
        }

        Column {
            id: nativeLoadingOverlay
            property bool showDelayed: false
            anchors.centerIn: parent
            width: Math.min(parent.width - 32, 220)
            visible: nativePreview.loading && nativeLoadingOverlay.showDelayed
                && !nativeWrap.initialLoadingVisible
            spacing: 12

            Timer {
                interval: 140
                repeat: false
                running: nativePreview.loading
                onTriggered: nativeLoadingOverlay.showDelayed = true
            }
            Connections {
                target: nativePreview
                function onStateChanged(): void {
                    if (!nativePreview.loading)
                        nativeLoadingOverlay.showDelayed = false
                }
            }

            M3Loader {
                anchors.horizontalCenter: parent.horizontalCenter
                width: 48
                height: 48
                contained: true
                running: nativeLoadingOverlay.visible
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTranslate("Inspector", "正在加载原生预览…")
                color: nativeWrap.inspector !== null ? nativeWrap.inspector.textColor : Theme.ink
                font.family: Theme.uiFamily
                font.pixelSize: Theme.typeBody
                font.weight: Font.Medium
            }

            M3Progress {
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(148, parent.width)
                indeterminate: true
                wavy: true
                thickness: 4
            }
        }
    }

    Rectangle {
        id: nativeFooter
        visible: nativeWrap.inspector !== null && nativeWrap.inspector.showsNativePreview
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: visible ? (nativeWrap.inspector !== null && nativeWrap.inspector.plate ? 50 : 76) : 0
        color: nativeWrap.inspector !== null ? nativeWrap.inspector.panelColor : Theme.chrome

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: Theme.ruleWidth(nativeWrap.inspector !== null ? nativeWrap.inspector.previewDpr : 1)
            color: nativeWrap.inspector !== null ? nativeWrap.inspector.hairline : Theme.hairline
        }

        Column {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.leftMargin: 12
            anchors.rightMargin: 10
            spacing: 4

            Item {
                width: parent.width
                height: nativeWrap.inspector !== null && nativeWrap.inspector.plate ? 34 : 24

                Column {
                    anchors.left: parent.left
                    anchors.right: nativeTextModeBtn.visible
                        ? nativeTextModeBtn.left : parent.right
                    anchors.rightMargin: nativeTextModeBtn.visible ? 8 : 0
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 1

                    Text {
                        width: parent.width
                        text: nativeWrap.controller !== null && nativeWrap.controller.name !== ""
                            ? nativeWrap.controller.name
                            : (nativeWrap.inspector !== null && nativeWrap.inspector.paths.length === 1
                                ? nativeWrap.inspector.paths[0].split(/[\\/]/).pop() : "")
                        color: nativeWrap.inspector !== null ? nativeWrap.inspector.textColor : Theme.ink
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeCaption
                        font.weight: Font.Medium
                        elide: Text.ElideMiddle
                        textFormat: Text.PlainText
                    }

                    Text {
                        visible: nativeWrap.inspector !== null && nativeWrap.inspector.plate
                        width: parent.width
                        text: nativeWrap.controller !== null && nativeWrap.detailsController !== null
                            ? [
                                Localize.message(nativeWrap.controller.kindText),
                                nativeWrap.controller.sizeText,
                                nativeWrap.detailsController.modifiedText
                            ].filter(function (part) { return part !== "" }).join(" · ")
                            : ""
                        color: nativeWrap.inspector !== null ? nativeWrap.inspector.faintColor : Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                        font.features: { "tnum": 1 }
                        elide: Text.ElideRight
                        textFormat: Text.PlainText
                    }
                }

                M3Button {
                    id: nativeTextModeBtn
                    visible: nativeWrap.controller !== null && nativeWrap.controller.hasOffice
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    variant: "text"
                    size: "sm"
                    glyph: "text"
                    label: qsTranslate("Inspector", "纯文本")
                    tip: qsTranslate("Inspector", "查看提取的纯文本")
                    onClicked: if (nativeWrap.inspector !== null) nativeWrap.inspector.forceOfficeText = true
                }
            }

            Row {
                visible: nativeWrap.inspector !== null && !nativeWrap.inspector.plate
                width: parent.width
                height: Theme.controlMd
                spacing: Theme.space100

                M3Button {
                    id: nativeOpenBtn
                    variant: "tonal"
                    size: "sm"
                    label: qsTranslate("Inspector", "打开")
                    enabled: nativeWrap.inspector !== null && !nativeWrap.inspector.remote
                    onClicked: if (nativeWrap.inspector !== null && nativeWrap.controller !== null) nativeWrap.inspector.openRequested(nativeWrap.controller.path, false)
                }

                M3Button {
                    id: nativeRevealBtn
                    variant: "outlined"
                    size: "sm"
                    label: qsTranslate("Inspector", "定位")
                    enabled: nativeWrap.inspector !== null && !nativeWrap.inspector.remote
                    onClicked: if (nativeWrap.controller !== null) Workspace.reveal(nativeWrap.controller.path)
                }

                Item {
                    width: Math.max(0, parent.width - nativeOpenBtn.width
                        - nativeRevealBtn.width - nativePropsBtn.width
                        - parent.spacing * 3)
                    height: 1
                }

                M3Button {
                    id: nativePropsBtn
                    variant: "text"
                    size: "sm"
                    label: qsTranslate("Inspector", "全部属性")
                    trailingGlyph: "chevron"
                    onClicked: if (nativeWrap.inspector !== null && nativeWrap.controller !== null) nativeWrap.inspector.propertiesRequested(nativeWrap.controller.path)
                }
            }
        }
    }
}
