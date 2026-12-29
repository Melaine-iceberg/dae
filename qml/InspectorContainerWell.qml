pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Folder summary, archive tree preview, and fallback icon cards extracted from `Inspector.qml`.
Column {
    id: containerWrap

    property var inspector: null
    property PreviewController controller: null
    property PropertiesController detailsController: null

    readonly property alias archiveList: archiveList

    width: parent ? parent.width : 0
    spacing: 12

    Rectangle {
        visible: containerWrap.inspector !== null && containerWrap.inspector.showsFolder
        width: parent.width
        height: containerWrap.inspector !== null ? containerWrap.inspector.wellHeight : 128
        radius: Theme.radiusMd
        color: containerWrap.inspector !== null ? containerWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Column {
            anchors.centerIn: parent
            spacing: 6

            FileIcon {
                anchors.horizontalCenter: parent.horizontalCenter
                edge: 72
                category: "folder"
                path: containerWrap.inspector !== null ? containerWrap.inspector.directoryPath : ""
                outline: Theme.inkSecondary
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                text: containerWrap.controller !== null && containerWrap.controller.loading
                    ? qsTranslate("Inspector", "读取中…")
                    : (containerWrap.controller !== null && containerWrap.controller.childCount === 0
                        ? qsTranslate("Inspector", "空文件夹")
                        : qsTranslate("Inspector", "%n 项", "", containerWrap.controller !== null ? containerWrap.controller.childCount : 0))
                color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                font.features: { "tnum": 1 }
            }
        }
    }

    Rectangle {
        id: archiveCard
        visible: containerWrap.inspector !== null && containerWrap.inspector.showsArchive
        width: parent.width
        height: containerWrap.inspector !== null ? containerWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: containerWrap.inspector !== null ? containerWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Item {
            id: archiveHeader
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 30

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(Screen.devicePixelRatio)
                color: containerWrap.inspector !== null ? containerWrap.inspector.hairline : Theme.hairline
            }

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 10
                anchors.right: archiveBrowseBtn.visible ? archiveBrowseBtn.left : parent.right
                anchors.rightMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                spacing: 6

                Rectangle {
                    visible: containerWrap.controller !== null && containerWrap.controller.archiveFormat !== ""
                    width: formatLabel.implicitWidth + 10
                    height: 18
                    radius: Theme.radiusXs
                    color: Theme.surfaceContainer
                    anchors.verticalCenter: parent.verticalCenter

                    Text {
                        id: formatLabel
                        anchors.centerIn: parent
                        text: containerWrap.controller !== null ? containerWrap.controller.archiveFormat : ""
                        color: containerWrap.inspector !== null ? containerWrap.inspector.mutedColor : Theme.inkSecondary
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeMicro
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                    }
                }

                Text {
                    width: Math.max(0, parent.width - (containerWrap.controller !== null && containerWrap.controller.archiveFormat !== "" ? formatLabel.implicitWidth + 16 : 0))
                    anchors.verticalCenter: parent.verticalCenter
                    text: containerWrap.inspector !== null ? containerWrap.inspector.archiveSummaryText() : ""
                    color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
                    font.pixelSize: Theme.typeCaption
                    font.features: { "tnum": 1 }
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }
            }

            Text {
                id: archiveBrowseBtn
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                visible: containerWrap.controller !== null && containerWrap.inspector !== null
                    && containerWrap.controller.archiveBrowsable && !containerWrap.inspector.remote
                text: qsTranslate("Inspector", "浏览")
                color: archiveBrowseMouse.containsMouse ? Theme.accentHover
                    : (containerWrap.inspector !== null ? containerWrap.inspector.accent : Theme.accent)
                font.pixelSize: Theme.typeCaption
                font.weight: Font.Medium
                textFormat: Text.PlainText

                MouseArea {
                    id: archiveBrowseMouse
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTranslate("Inspector", "浏览压缩包")
                    anchors.fill: parent
                    anchors.margins: -4
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (containerWrap.inspector !== null && containerWrap.controller !== null) containerWrap.inspector.openRequested("archive:" + containerWrap.controller.path + "!", true)
                }
            }
        }

        Column {
            anchors.centerIn: parent
            anchors.verticalCenterOffset: 15
            width: Math.min(parent.width - 32, 220)
            spacing: 6
            visible: containerWrap.controller !== null && containerWrap.inspector !== null
                && (containerWrap.controller.archiveEncrypted || containerWrap.controller.archiveError !== ""
                    || containerWrap.inspector.archiveEntries.length === 0)

            Glyph {
                anchors.horizontalCenter: parent.horizontalCenter
                width: 28
                height: 28
                kind: "archive"
                tint: Theme.inkTertiary
            }

            Text {
                width: parent.width
                horizontalAlignment: Text.AlignHCenter
                text: containerWrap.controller !== null && containerWrap.controller.archiveEncrypted
                    ? qsTranslate("Inspector", "此压缩包已加密")
                    : (containerWrap.controller !== null && containerWrap.controller.archiveError !== ""
                        ? Localize.message(containerWrap.controller.archiveError)
                        : qsTranslate("Inspector", "空压缩包"))
                color: containerWrap.inspector !== null ? containerWrap.inspector.mutedColor : Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
            }

            Text {
                width: parent.width
                visible: containerWrap.controller !== null && containerWrap.controller.archiveEncrypted
                horizontalAlignment: Text.AlignHCenter
                text: qsTranslate("Inspector", "解压时输入密码后即可查看内容")
                color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
            }
        }

        ListView {
            id: archiveList
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: archiveHeader.bottom
            anchors.bottom: parent.bottom
            anchors.topMargin: 4
            anchors.bottomMargin: containerWrap.controller !== null && containerWrap.controller.archiveTruncated ? 22 : 4
            visible: containerWrap.controller !== null && containerWrap.inspector !== null
                && !containerWrap.controller.archiveEncrypted && containerWrap.controller.archiveError === ""
                && containerWrap.inspector.archiveEntries.length > 0
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            reuseItems: true
            model: containerWrap.inspector !== null ? containerWrap.inspector.archiveEntries : []

            delegate: Item {
                id: archiveRow
                required property var modelData
                readonly property int rowDepth: Math.min(6, modelData.depth || 0)

                width: archiveList.width
                height: 24

                Accessible.role: Accessible.ListItem
                Accessible.name: archiveRow.modelData.isDir
                    ? archiveRow.modelData.name + "/"
                    : (archiveRow.modelData.name || "")
                Accessible.description: archiveRow.modelData.sizeText || ""

                Rectangle {
                    anchors.fill: parent
                    anchors.leftMargin: 4
                    anchors.rightMargin: 4
                    radius: Theme.radiusXs
                    color: archiveRowMouse.containsMouse ? Theme.hover : "transparent"
                }

                Glyph {
                    id: archiveRowIcon
                    x: 10 + archiveRow.rowDepth * 14
                    anchors.verticalCenter: parent.verticalCenter
                    width: 14
                    height: 14
                    kind: containerWrap.inspector !== null
                        ? containerWrap.inspector.archiveRowGlyph(archiveRow.modelData.isDir,
                                                                   archiveRow.modelData.category)
                        : "file"
                    tint: archiveRow.modelData.isDir ? Theme.folderOutline
                        : (containerWrap.inspector !== null ? containerWrap.inspector.mutedColor : Theme.inkSecondary)
                }

                Text {
                    id: archiveRowSize
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    text: archiveRow.modelData.sizeText || ""
                    color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                }

                Text {
                    anchors.left: archiveRowIcon.right
                    anchors.leftMargin: 6
                    anchors.right: archiveRowSize.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    text: archiveRow.modelData.isDir
                        ? archiveRow.modelData.name + "/"
                        : archiveRow.modelData.name
                    color: archiveRow.modelData.isDir
                        ? (containerWrap.inspector !== null ? containerWrap.inspector.textColor : Theme.ink)
                        : (containerWrap.inspector !== null ? containerWrap.inspector.mutedColor : Theme.inkSecondary)
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeCaption
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                MouseArea {
                    id: archiveRowMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: containerWrap.controller !== null && containerWrap.inspector !== null
                        && containerWrap.controller.archiveBrowsable && !containerWrap.inspector.remote
                        ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onDoubleClicked: {
                        if (containerWrap.controller === null || containerWrap.inspector === null
                                || !containerWrap.controller.archiveBrowsable || containerWrap.inspector.remote)
                            return
                        const inner = String(archiveRow.modelData.innerPath || "")
                        if (archiveRow.modelData.isDir) {
                            containerWrap.inspector.openRequested("archive:" + containerWrap.controller.path + "!/" + inner, true)
                        } else {
                            const slash = inner.lastIndexOf("/")
                            const parentInner = slash >= 0 ? "/" + inner.slice(0, slash) : ""
                            containerWrap.inspector.openRequested("archive:" + containerWrap.controller.path + "!" + parentInner, true)
                        }
                    }
                }
            }
        }

        ScrollBar {
            target: archiveList
            anchors.right: parent.right
            anchors.rightMargin: 2
            anchors.top: archiveHeader.bottom
            anchors.bottom: parent.bottom
        }

        Text {
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 6
            visible: containerWrap.controller !== null && containerWrap.controller.archiveTruncated
            text: qsTranslate("Inspector", "仅显示前 200 项")
            color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }

    Rectangle {
        visible: containerWrap.inspector !== null && containerWrap.inspector.showsFallback
        width: parent.width
        height: containerWrap.inspector !== null ? containerWrap.inspector.wellHeight : 128
        radius: Theme.radiusMd
        color: containerWrap.inspector !== null ? containerWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Column {
            anchors.centerIn: parent
            spacing: 6

            FileIcon {
                anchors.horizontalCenter: parent.horizontalCenter
                edge: 72
                category: containerWrap.detailsController !== null && containerWrap.detailsController.category !== ""
                    ? containerWrap.detailsController.category : "file"
                path: containerWrap.detailsController !== null ? containerWrap.detailsController.path : ""
                outline: Theme.inkTertiary
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(implicitWidth, (containerWrap.inspector !== null ? containerWrap.inspector.width : 300) - 48)
                horizontalAlignment: Text.AlignHCenter
                text: containerWrap.controller !== null && Localize.message(containerWrap.controller.kindText) !== ""
                    ? Localize.message(containerWrap.controller.kindText) : qsTranslate("Inspector", "文件")
                color: containerWrap.inspector !== null ? containerWrap.inspector.faintColor : Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                elide: Text.ElideRight
                textFormat: Text.PlainText
            }
        }
    }
}
