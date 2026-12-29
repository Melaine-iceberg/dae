pragma ComponentBehavior: Bound
import QtQuick
import QtQml.Models
import dae 1.0

// Plain text, virtualized Markdown, highlighted code/hex, and WLX extension
// preview wells extracted from `Inspector.qml`.
Column {
    id: textWrap

    property var inspector: null
    property PreviewController controller: null
    property MarkdownModel markdownModel: null

    readonly property alias plainScroller: plainScroller
    readonly property alias markdownList: markdownList
    readonly property alias richScroller: richScroller
    readonly property alias extensionScroller: extensionScroller

    width: parent ? parent.width : 0
    spacing: 12

    // WLX extension preview well (`plain` / sanitized `html`). Markdown output
    // reuses the virtualized `markdownList` below with a provider badge.
    Rectangle {
        visible: textWrap.inspector !== null && textWrap.inspector.showsExtensionPreview
        width: parent.width
        height: textWrap.inspector !== null ? textWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: textWrap.inspector !== null ? textWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Rectangle {
            id: extHeader
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 26
            color: Theme.surfaceContainerHigh

            Text {
                anchors.left: parent.left
                anchors.leftMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                text: textWrap.controller !== null ? textWrap.controller.extensionPreviewProvider : ""
                color: textWrap.inspector !== null ? textWrap.inspector.mutedColor : Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                font.weight: Font.Medium
                elide: Text.ElideRight
                textFormat: Text.PlainText
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(textWrap.inspector !== null ? textWrap.inspector.previewDpr : 1)
                color: textWrap.inspector !== null ? textWrap.inspector.hairline : Theme.hairline
            }
        }

        Flickable {
            id: extensionScroller
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: extHeader.bottom
            anchors.bottom: parent.bottom
            anchors.margins: 1
            contentWidth: textWrap.controller !== null && textWrap.controller.extensionPreviewKind === "html"
                ? width : Math.max(width, extPlainText.implicitWidth + 20)
            contentHeight: textWrap.controller !== null && textWrap.controller.extensionPreviewKind === "html"
                ? Math.max(height, extHtmlText.contentHeight + 16)
                : Math.max(height, extPlainText.implicitHeight + 16)
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Text {
                id: extPlainText
                x: 10
                y: 8
                visible: textWrap.controller !== null && textWrap.controller.extensionPreviewKind !== "html"
                text: textWrap.controller !== null ? textWrap.controller.extensionPreviewText : ""
                color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                font.family: Theme.monoFamily
                font.pixelSize: Theme.typeCaption
                lineHeight: Theme.leadingProse
                wrapMode: Text.NoWrap
                textFormat: Text.PlainText
            }

            TextEdit {
                id: extHtmlText
                x: 10
                y: 8
                width: Math.max(0, extensionScroller.width - 20)
                height: Math.max(contentHeight, extensionScroller.height - 16)
                visible: textWrap.controller !== null && textWrap.controller.extensionPreviewKind === "html"
                readOnly: true
                selectByMouse: true
                text: textWrap.controller !== null ? textWrap.controller.extensionPreviewText : ""
                color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                selectionColor: textWrap.inspector !== null ? textWrap.inspector.accent : Theme.accent
                selectedTextColor: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
                wrapMode: TextEdit.Wrap
                textFormat: TextEdit.RichText
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTranslate("Inspector", "预览内容")
            }
        }

        Text {
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 6
            visible: textWrap.controller !== null && textWrap.controller.extensionPreviewTruncated
            text: qsTranslate("Inspector", "内容过长，仅显示开头部分")
            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }

    Rectangle {
        visible: textWrap.inspector !== null && textWrap.inspector.showsText
        width: parent.width
        height: textWrap.inspector !== null ? textWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: textWrap.inspector !== null ? textWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Flickable {
            id: plainScroller
            anchors.fill: parent
            anchors.margins: 1
            contentWidth: Math.max(width, plainRows.implicitWidth)
            contentHeight: Math.max(height, plainRows.implicitHeight)
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: Flickable.HorizontalAndVerticalFlick

            Row {
                id: plainRows
                x: 8
                y: 6
                spacing: 8

                Text {
                    width: 24
                    text: textWrap.inspector !== null ? textWrap.inspector.lineNumbers : ""
                    color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
                    horizontalAlignment: Text.AlignRight
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeCaption
                    lineHeight: Theme.leadingProse
                    font.features: { "tnum": 1 }
                }

                Text {
                    text: textWrap.inspector !== null ? textWrap.inspector.plainText : ""
                    color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeCaption
                    lineHeight: Theme.leadingProse
                    wrapMode: Text.NoWrap
                    textFormat: Text.PlainText
                }
            }
        }

        Text {
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 6
            visible: textWrap.inspector !== null && textWrap.controller !== null
                && (textWrap.controller.truncated || textWrap.inspector.plainCapped)
            text: textWrap.controller !== null && textWrap.controller.truncated
                ? qsTranslate("Inspector", "仅显示前 64 KB")
                : qsTranslate("Inspector", "仅显示前 500 行")
            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }

    Rectangle {
        id: markdownCard
        visible: textWrap.inspector !== null && textWrap.inspector.showsMarkdown
        width: parent.width
        height: textWrap.inspector !== null ? textWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: textWrap.inspector !== null ? textWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        ListView {
            id: markdownList
            anchors.fill: parent
            anchors.topMargin: 1
            anchors.bottomMargin: 1
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            topMargin: 10
            bottomMargin: 10
            spacing: 8
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            reuseItems: true
            cacheBuffer: 400
            model: textWrap.markdownModel

            delegate: DelegateChooser {
                id: markdownChooser
                role: "kind"

                DelegateChoice {
                    roleValue: "paragraph"

                    Text {
                        id: mdParagraph
                        required property string html

                        width: markdownList.width
                        text: mdParagraph.html
                        color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeCaption
                        lineHeight: 1.5
                        wrapMode: Text.Wrap
                        textFormat: Text.RichText
                        onLinkActivated: function (link) {
                            if (textWrap.inspector !== null)
                                textWrap.inspector.activateMarkdownLink(link)
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "heading"

                    Text {
                        id: mdHeading
                        required property string html
                        required property int level

                        width: markdownList.width
                        text: mdHeading.html
                        color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                        font.family: Theme.uiFamily
                        font.pixelSize: mdHeading.level === 1 ? 18
                            : mdHeading.level === 2 ? 15.5
                            : mdHeading.level === 3 ? 13.5
                            : 12.5
                        font.weight: Font.DemiBold
                        lineHeight: 1.3
                        wrapMode: Text.Wrap
                        textFormat: Text.RichText
                        onLinkActivated: function (link) {
                            if (textWrap.inspector !== null)
                                textWrap.inspector.activateMarkdownLink(link)
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "quote"

                    Item {
                        id: mdQuoteRow
                        required property string html
                        required property int level
                        readonly property int indent: Math.max(0, mdQuoteRow.level - 1) * 12

                        width: markdownList.width
                        height: mdQuoteText.implicitHeight

                        Rectangle {
                            x: mdQuoteRow.indent
                            y: 2
                            width: 2
                            height: Math.max(12, mdQuoteText.implicitHeight - 4)
                            radius: 1
                            color: textWrap.inspector !== null ? textWrap.inspector.hairline : Theme.hairline
                        }

                        Text {
                            id: mdQuoteText
                            x: mdQuoteRow.indent + 10
                            width: Math.max(0, mdQuoteRow.width - x)
                            text: mdQuoteRow.html
                            color: textWrap.inspector !== null ? textWrap.inspector.mutedColor : Theme.inkSecondary
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            lineHeight: 1.5
                            wrapMode: Text.Wrap
                            textFormat: Text.RichText
                            onLinkActivated: function (link) {
                                if (textWrap.inspector !== null)
                                    textWrap.inspector.activateMarkdownLink(link)
                            }
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "listItem"

                    Item {
                        id: mdListRow
                        required property string html
                        required property int level
                        required property string marker
                        readonly property int indent: Math.max(0, mdListRow.level) * 14

                        width: markdownList.width
                        height: Math.max(mdMarkerText.implicitHeight, mdListText.implicitHeight)

                        Text {
                            id: mdMarkerText
                            x: mdListRow.indent
                            width: 18
                            text: mdListRow.marker
                            color: mdListRow.marker === "☑"
                                ? (textWrap.inspector !== null ? textWrap.inspector.accent : Theme.accent)
                                : (textWrap.inspector !== null ? textWrap.inspector.mutedColor : Theme.inkSecondary)
                            horizontalAlignment: Text.AlignRight
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            lineHeight: 1.5
                            textFormat: Text.PlainText
                        }

                        Text {
                            id: mdListText
                            x: mdListRow.indent + 24
                            width: Math.max(0, mdListRow.width - x)
                            text: mdListRow.html
                            color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            lineHeight: 1.5
                            wrapMode: Text.Wrap
                            textFormat: Text.RichText
                            onLinkActivated: function (link) {
                                if (textWrap.inspector !== null)
                                    textWrap.inspector.activateMarkdownLink(link)
                            }
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "rule"

                    Item {
                        width: markdownList.width
                        height: 9

                        Rectangle {
                            anchors.verticalCenter: parent.verticalCenter
                            width: parent.width
                            height: Theme.ruleWidth(Screen.devicePixelRatio)
                            color: textWrap.inspector !== null ? textWrap.inspector.hairline : Theme.hairline
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "image"

                    Item {
                        id: mdImageBox
                        required property string imageUrl
                        required property string alt
                        property bool pooled: false

                        ListView.onPooled: mdImageBox.pooled = true
                        ListView.onReused: mdImageBox.pooled = false

                        width: markdownList.width
                        height: mdImage.status === Image.Error
                            ? mdImageAlt.implicitHeight
                            : (mdImage.sourceSize.width > 0 && mdImage.sourceSize.height > 0
                                ? Math.max(24, Math.round(mdImage.width
                                    * mdImage.sourceSize.height / mdImage.sourceSize.width))
                                : 120)

                        Image {
                            id: mdImage
                            visible: status !== Image.Error
                            width: Math.min(mdImageBox.width,
                                sourceSize.width > 0 ? sourceSize.width : mdImageBox.width)
                            height: mdImageBox.height
                            source: mdImageBox.pooled ? "" : mdImageBox.imageUrl
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                        }

                        Text {
                            id: mdImageAlt
                            visible: mdImage.status === Image.Error
                            width: mdImageBox.width
                            text: mdImageBox.alt !== "" ? mdImageBox.alt : qsTranslate("Inspector", "图片无法加载")
                            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
                            font.pixelSize: Theme.typeCaption
                            wrapMode: Text.Wrap
                            textFormat: Text.PlainText
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "code"

                    Rectangle {
                        id: codeCard
                        required property string html
                        required property string language

                        width: markdownList.width
                        height: codeEdit.contentHeight + 16
                        radius: Theme.radiusSm
                        color: textWrap.inspector !== null && textWrap.inspector.dark ? "#101216" : "#f7f7f9"
                        border.width: 1
                        border.color: textWrap.inspector !== null ? textWrap.inspector.hairline : Theme.hairline
                        clip: true

                        onHtmlChanged: codeFlick.contentX = 0
                        ListView.onReused: codeFlick.contentX = 0

                        Flickable {
                            id: codeFlick
                            anchors.fill: parent
                            anchors.margins: 1
                            contentWidth: Math.max(width, codeEdit.contentWidth + 20)
                            contentHeight: height
                            clip: true
                            boundsBehavior: Flickable.StopAtBounds
                            flickableDirection: Flickable.HorizontalFlick

                            WheelHandler {
                                acceptedModifiers: Qt.ShiftModifier
                                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad

                                onWheel: function (event) {
                                    const step = event.pixelDelta.x !== 0
                                        ? event.pixelDelta.x
                                        : (event.angleDelta.x !== 0
                                            ? event.angleDelta.x * 0.4
                                            : -event.angleDelta.y * 0.4)
                                    const maximum = Math.max(0, codeFlick.contentWidth - codeFlick.width)
                                    codeFlick.contentX = Math.max(0, Math.min(maximum, codeFlick.contentX + step))
                                    event.accepted = true
                                }
                            }

                            TextEdit {
                                id: codeEdit
                                Accessible.role: Accessible.StaticText
                                Accessible.name: codeCard.language !== ""
                                    ? qsTranslate("Inspector", "代码块：%1").arg(codeCard.language)
                                    : qsTranslate("Inspector", "代码块")
                                x: 10
                                y: 8
                                width: Math.max(codeFlick.width - 20, codeEdit.contentWidth)
                                height: Math.max(contentHeight, codeFlick.height - 16)
                                readOnly: true
                                selectByMouse: true
                                text: codeCard.html
                                color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                                selectionColor: textWrap.inspector !== null ? textWrap.inspector.accent : Theme.accent
                                selectedTextColor: Theme.inkOnAccent
                                font.pixelSize: Theme.typeCaption
                                textFormat: TextEdit.RichText
                            }
                        }

                        Text {
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.margins: 6
                            visible: codeCard.language !== ""
                            text: codeCard.language
                            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            textFormat: Text.PlainText
                        }
                    }
                }

                DelegateChoice {
                    roleValue: "table"

                    Flickable {
                        id: tableFlick
                        required property string html

                        width: markdownList.width
                        height: tableText.contentHeight + 4
                        contentWidth: Math.max(width, tableText.contentWidth)
                        contentHeight: height
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalFlick

                        onHtmlChanged: tableFlick.contentX = 0
                        ListView.onReused: tableFlick.contentX = 0

                        Text {
                            id: tableText
                            width: Math.max(tableFlick.width, tableText.contentWidth)
                            text: tableFlick.html
                            color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            textFormat: Text.RichText
                            onLinkActivated: function (link) {
                                if (textWrap.inspector !== null)
                                    textWrap.inspector.activateMarkdownLink(link)
                            }
                        }
                    }
                }
            }
        }

        ScrollBar {
            target: markdownList
            anchors.right: parent.right
            anchors.rightMargin: 2
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.topMargin: 4
            anchors.bottomMargin: 4
        }

        Rectangle {
            visible: textWrap.controller !== null
                && textWrap.controller.extensionPreviewKind === "markdown"
                && textWrap.controller.extensionPreviewProvider !== ""
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 6
            radius: Theme.radiusXs
            color: Theme.surfaceContainerHigh
            height: 18
            width: mdProviderText.implicitWidth + 10

            Text {
                id: mdProviderText
                anchors.centerIn: parent
                text: textWrap.controller !== null ? textWrap.controller.extensionPreviewProvider : ""
                color: textWrap.inspector !== null ? textWrap.inspector.mutedColor : Theme.inkSecondary
                font.pixelSize: Theme.typeMicro
                textFormat: Text.PlainText
            }
        }

        Text {
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 6
            visible: textWrap.controller !== null && textWrap.controller.truncated
            text: qsTranslate("Inspector", "仅显示前 64 KB")
            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }

    Rectangle {
        visible: textWrap.inspector !== null && textWrap.inspector.showsRich
        width: parent.width
        height: textWrap.inspector !== null ? textWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: textWrap.inspector !== null ? textWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Flickable {
            id: richScroller
            anchors.fill: parent
            anchors.margins: 1
            contentWidth: Math.max(width, richPreview.contentWidth + 20)
            contentHeight: Math.max(height, richPreview.contentHeight + 16)
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: Flickable.HorizontalAndVerticalFlick

            WheelHandler {
                acceptedModifiers: Qt.ShiftModifier
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad

                onWheel: function (event) {
                    const step = event.pixelDelta.x !== 0
                        ? event.pixelDelta.x
                        : (event.angleDelta.x !== 0
                            ? event.angleDelta.x * 0.4
                            : -event.angleDelta.y * 0.4)
                    const maximum = Math.max(0, richScroller.contentWidth - richScroller.width)
                    richScroller.contentX = Math.max(0, Math.min(maximum, richScroller.contentX + step))
                    event.accepted = true
                }
            }

            TextEdit {
                id: richPreview
                Accessible.role: Accessible.StaticText
                Accessible.name: qsTranslate("Inspector", "预览内容")
                x: 12
                y: 10
                width: Math.max(richScroller.width - 24, richPreview.contentWidth)
                height: Math.max(contentHeight, richScroller.height - 20)
                readOnly: true
                selectByMouse: true
                text: textWrap.controller !== null ? textWrap.controller.contentHtml : ""
                color: textWrap.inspector !== null ? textWrap.inspector.textColor : Theme.ink
                selectionColor: textWrap.inspector !== null ? textWrap.inspector.accent : Theme.accent
                selectedTextColor: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
                textFormat: TextEdit.RichText

                onLinkActivated: function (link) {
                    if (textWrap.inspector !== null)
                        textWrap.inspector.activateMarkdownLink(link)
                }
            }
        }

        Text {
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 6
            visible: textWrap.controller !== null && textWrap.controller.truncated
            text: qsTranslate("Inspector", "仅显示前 64 KB")
            color: textWrap.inspector !== null ? textWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }
}
