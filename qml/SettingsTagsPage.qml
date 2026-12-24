pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Tag definitions page extracted from `SettingsPanel.qml`.
Item {
    id: tagsPage

    property int tagRevision: 0
    property string tagError: ""
    property string tagTaskStatus: ""
    property bool tagTaskFailed: false
    property int draftTagIndex: 0

    signal createRequested(string name, string color)
    signal updateRequested(string id, string name, string color)
    signal removeRequested(string id)
    signal exportRequested()
    signal importRequested()
    signal rebuildRequested()
    signal clearTaskStatusRequested()

    function clearDraft(): void {
        draftName.text = ""
    }


    readonly property var tags: {
        if (tagsPage.tagRevision >= 0) {
            try {
                return JSON.parse(TagStore.tagsJson)
            } catch (error) {
                return []
            }
        }
        return []
    }

    readonly property int measure: Math.min(Theme.readingMaxWidth, Math.max(320, tagsPage.width - 48))

    SettingsPageHeader {
        id: tagsHeader
        x: 24
        y: 20
        width: tagsPage.measure
        title: qsTr("标签")
        glyph: "tag"
    }

    Rectangle {
        id: tagCreateCard
        x: 24
        y: tagsHeader.y + tagsHeader.height
        width: tagsPage.measure
        height: tagCreateFlow.implicitHeight + 24
        radius: Theme.radiusSegOuter
        color: Theme.raised

        Flow {
            id: tagCreateFlow
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 16
            anchors.rightMargin: 16
            anchors.verticalCenter: parent.verticalCenter
            spacing: 12

            M3TextField {
                id: draftName
                width: Math.min(200, Math.max(120, tagCreateCard.width - 32))
                fieldHeight: Theme.controlLg
                tabStop: true
                accessibleName: qsTr("新标签名称")
                placeholder: qsTr("输入标签名称")
                onAccepted: tagsPage.createRequested(draftName.text,
                    Theme.tagPaletteLight[tagsPage.draftTagIndex])
            }

            Row {
                height: Theme.controlLg
                spacing: 8

                Repeater {
                    model: [0, 1, 2, 3, 4, 5, 6, 7]

                    SettingsTagSwatch {
                        required property int modelData
                        anchors.verticalCenter: parent.verticalCenter
                        option: modelData
                        selected: tagsPage.draftTagIndex === modelData
                        onClicked: tagsPage.draftTagIndex = modelData
                    }
                }
            }

            M3Button {
                variant: "filled"
                size: "lg"
                label: qsTr("添加")
                onClicked: tagsPage.createRequested(draftName.text,
                    Theme.tagPaletteLight[tagsPage.draftTagIndex])
            }
        }
    }

    Rectangle {
        id: tagErrorBanner
        x: 24
        y: tagCreateCard.y + tagCreateCard.height + 10
        width: tagsPage.measure
        height: tagErrorLabel.implicitHeight + 16
        visible: tagsPage.tagError !== ""
        radius: Theme.radiusMd
        color: Theme.errorContainer

        Text {
            id: tagErrorLabel
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 14
            anchors.rightMargin: 14
            anchors.verticalCenter: parent.verticalCenter
            text: tagsPage.tagError
            color: Theme.inkOnErrorContainer
            font.pixelSize: Theme.typeCaption
            wrapMode: Text.Wrap
        }
    }

    Rectangle {
        x: 24
        y: tagCreateCard.y + tagCreateCard.height + 14
        width: tagsPage.measure
        height: 76
        visible: tagsPage.tags.length === 0 && tagsPage.tagError === ""
        radius: Theme.radiusSegOuter
        color: Theme.raised

        Row {
            anchors.centerIn: parent
            spacing: 10

            Glyph {
                anchors.verticalCenter: parent.verticalCenter
                width: 18
                height: 18
                kind: "tag"
                tint: Theme.inkOnSurfaceVariant
            }

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("暂无标签")
                color: Theme.inkOnSurfaceVariant
                font.pixelSize: Theme.typeBody
            }
        }
    }

    ListView {
        id: tagList
        x: 24
        y: (tagsPage.tagError !== ""
            ? tagErrorBanner.y + tagErrorBanner.height
            : tagCreateCard.y + tagCreateCard.height) + 12
        width: tagsPage.measure
        height: Math.max(0, tagFooter.y - y - 12)
        clip: true
        reuseItems: true
        cacheBuffer: 320
        boundsBehavior: Flickable.StopAtBounds
        model: tagsPage.tags
        spacing: 2

        delegate: Rectangle {
            id: tagRow
            required property int index
            required property var modelData

            readonly property bool isFirst: tagRow.index === 0
            readonly property bool isLast: tagRow.index === tagsPage.tags.length - 1
            readonly property real topCorner: isFirst
                ? Theme.radiusSegOuter : Theme.radiusSegInner
            readonly property real bottomCorner: isLast
                ? Theme.radiusSegOuter : Theme.radiusSegInner

            width: ListView.view.width
            height: 54
            topLeftRadius: tagRow.topCorner
            topRightRadius: tagRow.topCorner
            bottomLeftRadius: tagRow.bottomCorner
            bottomRightRadius: tagRow.bottomCorner
            color: Theme.raised

            ListView.onPooled: {
                if (nameInput.activeFocus)
                    nameInput.focus = false
            }
            ListView.onReused: nameInput.text = tagRow.modelData.name

            Rectangle {
                x: 16
                width: 10
                height: 10
                radius: width / 2
                anchors.verticalCenter: parent.verticalCenter
                color: Theme.tagColorFor(tagRow.modelData.color)
            }

            Rectangle {
                id: nameField
                x: 38
                width: Math.max(96, Math.min(200, tagRow.width - 436))
                height: Theme.controlLg
                anchors.verticalCenter: parent.verticalCenter
                radius: Theme.radiusSm
                color: Theme.surfaceContainer
                border.width: nameInput.activeFocus ? 2 : 0
                border.color: Theme.accent

                TextInput {
                    id: nameInput
                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("标签名称")
                    anchors.fill: parent
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    color: Theme.ink
                    font.pixelSize: Theme.typeBody
                    selectByMouse: true
                    activeFocusOnTab: true
                    Component.onCompleted: text = tagRow.modelData.name
                }
            }

            Row {
                id: tagRowSwatches
                x: nameField.x + nameField.width + 14
                height: parent.height
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Repeater {
                    model: [0, 1, 2, 3, 4, 5, 6, 7]

                    SettingsTagSwatch {
                        required property int modelData
                        anchors.verticalCenter: parent.verticalCenter
                        option: modelData
                        selected: Theme.tagColorIndex(tagRow.modelData.color)
                            === modelData
                        onClicked: tagsPage.updateRequested(tagRow.modelData.id,
                            nameInput.text,
                            Theme.tagPaletteLight[modelData])
                    }
                }
            }

            Rectangle {
                x: tagRowSwatches.x + tagRowSwatches.width + 14
                visible: tagRow.width >= 580
                anchors.verticalCenter: parent.verticalCenter
                width: tagCountLabel.implicitWidth + 14
                height: 22
                radius: 11
                color: Theme.surfaceContainer

                Text {
                    id: tagCountLabel
                    anchors.centerIn: parent
                    text: qsTr("%1 项").arg(tagRow.modelData.count)
                    color: Theme.inkOnSurfaceVariant
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                }
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 4

                M3Button {
                    variant: "text"
                    size: "md"
                    label: qsTr("保存")
                    onClicked: tagsPage.updateRequested(tagRow.modelData.id,
                                              nameInput.text,
                                              tagRow.modelData.color)
                }

                M3Button {
                    variant: "text"
                    size: "md"
                    label: qsTr("删除")
                    onClicked: tagsPage.removeRequested(tagRow.modelData.id)
                }
            }
        }
    }

    ScrollBar {
        target: tagList
        anchors.right: parent.right
        anchors.rightMargin: 12
        y: tagList.y
        height: tagList.height
    }

    Column {
        id: tagFooter
        x: 24
        y: tagsPage.height - implicitHeight - 16
        width: tagsPage.measure
        spacing: 10

        Rectangle {
            width: Math.min(parent.width, tagTaskLabel.implicitWidth + 52)
            height: Math.max(30, tagTaskLabel.implicitHeight + 14)
            visible: tagsPage.tagTaskStatus !== ""
            radius: Theme.radiusMd
            color: tagsPage.tagTaskFailed
                ? Theme.errorContainer : Theme.secondaryContainer

            Text {
                id: tagTaskLabel
                anchors.left: parent.left
                anchors.right: tagTaskClose.left
                anchors.leftMargin: 14
                anchors.rightMargin: 6
                anchors.verticalCenter: parent.verticalCenter
                text: tagsPage.tagTaskStatus
                color: tagsPage.tagTaskFailed
                    ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
                font.pixelSize: Theme.typeCaption
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
            }

            Item {
                id: tagTaskClose
                anchors.right: parent.right
                anchors.rightMargin: 6
                anchors.verticalCenter: parent.verticalCenter
                width: 22
                height: 22
                activeFocusOnTab: tagsPage.tagTaskStatus !== ""
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("关闭")
                Accessible.onPressAction: tagsPage.tagTaskStatus = ""
                Keys.onReturnPressed: tagsPage.tagTaskStatus = ""
                Keys.onSpacePressed: tagsPage.tagTaskStatus = ""

                Rectangle {
                    anchors.fill: parent
                    radius: height / 2
                    color: tagTaskCloseMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: tagTaskClose.activeFocus ? 2 : 0
                    border.color: Theme.primary
                }

                Glyph {
                    anchors.centerIn: parent
                    width: 10
                    height: 10
                    kind: "close"
                    tint: tagsPage.tagTaskFailed
                        ? Theme.inkOnErrorContainer : Theme.inkOnSecondaryContainer
                }

                MouseArea {
                    id: tagTaskCloseMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: tagsPage.tagTaskStatus = ""
                }
            }
        }

        Row {
            spacing: 8

            M3Button {
                variant: "tonal"
                size: "lg"
                label: qsTr("导出…")
                onClicked: tagsPage.exportRequested()
            }
            M3Button {
                variant: "tonal"
                size: "lg"
                label: qsTr("导入…")
                onClicked: tagsPage.importRequested()
            }
            M3Button {
                variant: "tonal"
                size: "lg"
                label: qsTr("重建索引")
                onClicked: tagsPage.rebuildRequested()
            }
        }
    }
}
