pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Structured preview toolbar, in-place quick text editor, CSV/TSV table,
// JSON/YAML collapsible tree, and Font specimen extracted from `Inspector.qml`.
Column {
    id: structuredWrap

    property var inspector: null
    property PreviewController controller: null

    width: parent ? parent.width : 0
    spacing: 12

    function focusEditor(): void {
        editArea.forceActiveFocus()
    }

    function editorText(): string {
        return editArea.text
    }

    function setEditorText(text: string): void {
        editArea.text = text
    }

    Row {
        width: parent.width
        spacing: 6
        visible: structuredWrap.inspector !== null && structuredWrap.controller !== null
            && structuredWrap.inspector.single
            && (structuredWrap.controller.structuredKind !== "" || structuredWrap.controller.canEdit)

        M3Chip {
            visible: structuredWrap.controller !== null && structuredWrap.inspector !== null
                && structuredWrap.controller.structuredKind !== "" && !structuredWrap.inspector.editingText
            label: structuredWrap.controller !== null && structuredWrap.controller.structuredKind === "table"
                ? qsTranslate("Inspector", "表格") : qsTranslate("Inspector", "结构树")
            active: structuredWrap.inspector !== null && structuredWrap.inspector.structuredViewMode === "structured"
            checkWhenActive: false
            onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.structuredViewMode = "structured"
        }

        M3Chip {
            visible: structuredWrap.controller !== null && structuredWrap.inspector !== null
                && structuredWrap.controller.structuredKind !== "" && !structuredWrap.inspector.editingText
            label: qsTranslate("Inspector", "源码")
            active: structuredWrap.inspector !== null && structuredWrap.inspector.structuredViewMode === "raw"
            checkWhenActive: false
            onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.structuredViewMode = "raw"
        }

        Item {
            width: Math.max(4, parent.width - 230)
            height: 1
            visible: structuredWrap.inspector !== null && !structuredWrap.inspector.editingText
        }

        M3Button {
            variant: "tonal"
            size: "sm"
            visible: structuredWrap.controller !== null && structuredWrap.inspector !== null
                && structuredWrap.controller.canEdit && !structuredWrap.inspector.editingText
            label: qsTranslate("Inspector", "编辑")
            onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.beginEdit()
        }

        M3Button {
            variant: "filled"
            size: "sm"
            visible: structuredWrap.inspector !== null && structuredWrap.inspector.editingText
            enabled: structuredWrap.controller !== null && !structuredWrap.controller.editLoading && !structuredWrap.controller.editSaving
            label: structuredWrap.controller !== null && structuredWrap.controller.editSaving
                ? qsTranslate("Inspector", "保存中…") : qsTranslate("Inspector", "保存")
            onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.saveCurrentEdit()
        }

        M3Button {
            variant: "text"
            size: "sm"
            visible: structuredWrap.inspector !== null && structuredWrap.inspector.editingText
            enabled: structuredWrap.controller !== null && !structuredWrap.controller.editSaving
            label: qsTranslate("Inspector", "取消")
            onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.cancelEdit()
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            visible: structuredWrap.inspector !== null && structuredWrap.controller !== null
                && structuredWrap.inspector.editingText
                && (structuredWrap.inspector.editDirty || structuredWrap.controller.editError !== "")
            text: structuredWrap.controller !== null && structuredWrap.controller.editError !== ""
                ? Localize.message(structuredWrap.controller.editError)
                : qsTranslate("Inspector", "未保存")
            color: structuredWrap.controller !== null && structuredWrap.controller.editError !== ""
                ? Theme.danger : Theme.warning
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
            width: Math.max(0, parent.width - 150)
        }
    }

    Rectangle {
        visible: structuredWrap.inspector !== null && structuredWrap.inspector.editingText
        width: parent.width
        height: structuredWrap.inspector !== null ? structuredWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: structuredWrap.inspector !== null ? structuredWrap.inspector.wellColor : Theme.surfaceContainerLowest
        border.width: 1
        border.color: structuredWrap.inspector !== null ? structuredWrap.inspector.accent : Theme.accent
        clip: true

        Flickable {
            id: editScroller
            anchors.fill: parent
            anchors.margins: 8
            contentWidth: width
            contentHeight: Math.max(height, editArea.contentHeight + 16)
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            TextEdit {
                id: editArea
                width: editScroller.width
                height: Math.max(editScroller.height, contentHeight)
                color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                selectionColor: structuredWrap.inspector !== null ? structuredWrap.inspector.accent : Theme.accent
                selectedTextColor: Theme.inkOnAccent
                font.family: Theme.monoFamily
                font.pixelSize: Theme.typeCaption
                wrapMode: TextEdit.Wrap
                readOnly: structuredWrap.controller !== null
                    && (structuredWrap.controller.editLoading || structuredWrap.controller.editSaving)
                Accessible.role: Accessible.EditableText
                Accessible.name: qsTranslate("Inspector", "快速编辑文本")
                onTextChanged: {
                    if (structuredWrap.inspector !== null && structuredWrap.controller !== null
                            && !structuredWrap.inspector.loadingEditContent
                            && structuredWrap.inspector.editingText
                            && !structuredWrap.controller.editLoading)
                        structuredWrap.inspector.editDirty = true
                }
                Keys.onPressed: function (event) {
                    if (structuredWrap.inspector === null)
                        return
                    if ((event.modifiers & Qt.ControlModifier) && event.key === Qt.Key_S) {
                        structuredWrap.inspector.saveCurrentEdit()
                        event.accepted = true
                    } else if (event.key === Qt.Key_Escape) {
                        structuredWrap.inspector.cancelEdit()
                        event.accepted = true
                    }
                }
            }
        }

        Text {
            anchors.centerIn: parent
            visible: structuredWrap.controller !== null && structuredWrap.controller.editLoading
            text: qsTranslate("Inspector", "正在加载完整文件…")
            color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
        }
    }

    Rectangle {
        visible: structuredWrap.inspector !== null && structuredWrap.inspector.showsTable
        width: parent.width
        height: structuredWrap.inspector !== null ? structuredWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: structuredWrap.inspector !== null ? structuredWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        readonly property var headers: structuredWrap.inspector !== null && structuredWrap.inspector.parsedStructured
            ? (structuredWrap.inspector.parsedStructured.headers || []) : []
        readonly property var rows: structuredWrap.inspector !== null && structuredWrap.inspector.parsedStructured
            ? (structuredWrap.inspector.parsedStructured.rows || []) : []
        readonly property int colWidth: 108

        Flickable {
            id: structuredTableFlick
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: tableFooter.top
            contentWidth: Math.max(width, 36 + (parent.headers.length * 108))
            contentHeight: headerRowItem.height + tableRowsList.contentHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: Flickable.HorizontalAndVerticalFlick

            Rectangle {
                id: headerRowItem
                width: Math.max(structuredTableFlick.width, structuredTableFlick.contentWidth)
                height: 28
                color: Theme.inset
                z: 2

                Row {
                    anchors.fill: parent

                    Text {
                        width: 36
                        height: parent.height
                        verticalAlignment: Text.AlignVCenter
                        horizontalAlignment: Text.AlignHCenter
                        text: "#"
                        color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeMicro
                    }

                    Repeater {
                        model: structuredWrap.inspector !== null && structuredWrap.inspector.parsedStructured
                            ? (structuredWrap.inspector.parsedStructured.headers || []) : []
                        delegate: Text {
                            required property string modelData
                            width: 108
                            height: 28
                            leftPadding: 6
                            rightPadding: 6
                            verticalAlignment: Text.AlignVCenter
                            text: modelData
                            color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                            font.pixelSize: Theme.typeMicro
                            font.weight: Font.DemiBold
                            elide: Text.ElideRight
                            textFormat: Text.PlainText
                        }
                    }
                }
            }

            ListView {
                id: tableRowsList
                anchors.top: headerRowItem.bottom
                anchors.left: parent.left
                width: headerRowItem.width
                height: structuredTableFlick.height - headerRowItem.height
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                model: structuredWrap.inspector !== null && structuredWrap.inspector.parsedStructured
                    ? (structuredWrap.inspector.parsedStructured.rows || []) : []

                delegate: Rectangle {
                    id: tableRowItem
                    required property int index
                    required property var modelData
                    width: tableRowsList.width
                    height: 24
                    color: tableRowItem.index % 2 === 1 ? Theme.inset : "transparent"

                    Row {
                        anchors.fill: parent

                        Text {
                            width: 36
                            height: parent.height
                            verticalAlignment: Text.AlignVCenter
                            horizontalAlignment: Text.AlignHCenter
                            text: String(tableRowItem.index + 1)
                            color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                        }

                        Repeater {
                            model: tableRowItem.modelData
                            delegate: Text {
                                required property string modelData
                                width: 108
                                height: 24
                                leftPadding: 6
                                rightPadding: 6
                                verticalAlignment: Text.AlignVCenter
                                text: modelData
                                color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                                font.pixelSize: Theme.typeMicro
                                elide: Text.ElideRight
                                textFormat: Text.PlainText
                            }
                        }
                    }
                }
            }
        }

        Rectangle {
            id: tableFooter
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: 24
            color: Theme.inset

            Text {
                anchors.left: parent.left
                anchors.leftMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                text: structuredWrap.inspector !== null && structuredWrap.inspector.parsedStructured
                    ? qsTranslate("Inspector", "%1 行 · %2 列").arg(structuredWrap.inspector.parsedStructured.totalRows || 0)
                        .arg((structuredWrap.inspector.parsedStructured.headers || []).length)
                        + (structuredWrap.inspector.parsedStructured.truncated ? " · " + qsTranslate("Inspector", "已截断") : "")
                    : ""
                color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
            }
        }
    }

    Rectangle {
        visible: structuredWrap.inspector !== null && structuredWrap.inspector.showsTree
        width: parent.width
        height: structuredWrap.inspector !== null ? structuredWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: structuredWrap.inspector !== null ? structuredWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        Row {
            id: treeToolbar
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 6
            height: Theme.controlSm
            spacing: 6

            M3TextField {
                id: treeFilterField
                width: Math.max(80, parent.width - 110)
                fieldHeight: Theme.controlSm
                placeholder: qsTranslate("Inspector", "筛选键或值")
                accessibleName: qsTranslate("Inspector", "筛选结构树")
                text: structuredWrap.inspector !== null ? structuredWrap.inspector.treeFilterText : ""
                onEdited: if (structuredWrap.inspector !== null) structuredWrap.inspector.treeFilterText = treeFilterField.text
            }

            M3Button {
                variant: "text"
                size: "sm"
                label: qsTranslate("Inspector", "展开")
                onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.expandAllTreeNodes()
            }

            M3Button {
                variant: "text"
                size: "sm"
                label: qsTranslate("Inspector", "折叠")
                onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.collapseAllTreeNodes()
            }
        }

        ListView {
            id: treeList
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: treeToolbar.bottom
            anchors.topMargin: 4
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 4
            clip: true
            reuseItems: true
            boundsBehavior: Flickable.StopAtBounds
            model: structuredWrap.inspector !== null ? structuredWrap.inspector.visibleTreeNodes : []

            delegate: Item {
                id: treeNodeRow
                required property var modelData
                readonly property bool isCollapsed: structuredWrap.inspector !== null
                    && !!structuredWrap.inspector.collapsedTreeIds[modelData.id]

                width: treeList.width
                height: 22

                Row {
                    x: 8 + treeNodeRow.modelData.depth * 14
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.max(0, parent.width - x - 8)
                    spacing: 4

                    Item {
                        width: 12
                        height: 12
                        anchors.verticalCenter: parent.verticalCenter

                        Glyph {
                            anchors.centerIn: parent
                            visible: treeNodeRow.modelData.hasChildren
                            width: 10
                            height: 10
                            kind: "chevron"
                            rotation: treeNodeRow.isCollapsed ? 0 : 90
                            tint: structuredWrap.inspector !== null
                                ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                            Accessible.ignored: true

                            Behavior on rotation {
                                enabled: Theme.motion
                                NumberAnimation {
                                    duration: Theme.motionFast
                                    easing.type: Theme.motionEaseEffects
                                }
                            }
                        }
                    }

                    Text {
                        text: treeNodeRow.modelData.key + ":"
                        color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeMicro
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                    }

                    Text {
                        text: treeNodeRow.modelData.preview
                        color: structuredWrap.inspector !== null
                            ? structuredWrap.inspector.treeTypeColor(treeNodeRow.modelData.valueType)
                            : Theme.inkSecondary
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeMicro
                        elide: Text.ElideRight
                        textFormat: Text.PlainText
                        width: Math.max(0, parent.width - 100)
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: treeNodeRow.modelData.hasChildren
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    Accessible.role: Accessible.Button
                    Accessible.name: treeNodeRow.modelData.key
                    Accessible.onPressAction: if (structuredWrap.inspector !== null) structuredWrap.inspector.toggleTreeNode(treeNodeRow.modelData.id)
                    onClicked: if (structuredWrap.inspector !== null) structuredWrap.inspector.toggleTreeNode(treeNodeRow.modelData.id)
                }
            }
        }
    }

    Rectangle {
        id: fontWell
        visible: structuredWrap.inspector !== null && structuredWrap.inspector.showsFont
        width: parent.width
        height: structuredWrap.inspector !== null ? structuredWrap.inspector.contentWellHeight : 128
        radius: Theme.radiusMd
        color: structuredWrap.inspector !== null ? structuredWrap.inspector.wellColor : Theme.surfaceContainerLowest
        clip: true

        FontLoader {
            id: previewFontLoader
            source: structuredWrap.inspector !== null && structuredWrap.controller !== null
                && structuredWrap.inspector.showsFont && structuredWrap.controller.fontUrl !== ""
                ? structuredWrap.controller.fontUrl : ""
        }

        Flickable {
            anchors.fill: parent
            anchors.margins: 10
            contentWidth: width
            contentHeight: fontCol.implicitHeight + 12
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Column {
                id: fontCol
                width: parent.width
                spacing: 10

                Text {
                    width: parent.width
                    text: {
                        const info = structuredWrap.inspector !== null ? structuredWrap.inspector.parsedFontInfo : null
                        const fallback = structuredWrap.controller !== null ? structuredWrap.controller.name : ""
                        if (!info)
                            return fallback
                        return (info.family || fallback)
                            + (info.subfamily ? " · " + info.subfamily : "")
                    }
                    color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                    font.pixelSize: Theme.typeTitle
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                Text {
                    width: parent.width
                    visible: structuredWrap.inspector !== null && structuredWrap.inspector.parsedFontInfo !== null
                    text: {
                        const info = structuredWrap.inspector !== null ? structuredWrap.inspector.parsedFontInfo : null
                        if (!info)
                            return ""
                        const parts = [info.format]
                        if (info.glyphCount > 0)
                            parts.push(qsTranslate("Inspector", "%1 字形").arg(info.glyphCount))
                        if (info.weightClass > 0)
                            parts.push("w" + info.weightClass)
                        if (info.unitsPerEm > 0)
                            parts.push(info.unitsPerEm + " upm")
                        if (info.version)
                            parts.push(info.version)
                        return parts.join(" · ")
                    }
                    color: structuredWrap.inspector !== null ? structuredWrap.inspector.mutedColor : Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                }

                M3TextField {
                    id: fontSampleField
                    width: parent.width
                    fieldHeight: Theme.controlSm
                    text: structuredWrap.inspector !== null ? structuredWrap.inspector.fontSampleText : ""
                    placeholder: qsTranslate("Inspector", "输入预览示例文本")
                    accessibleName: qsTranslate("Inspector", "字体示例文本")
                    onEdited: if (structuredWrap.inspector !== null) structuredWrap.inspector.fontSampleText = fontSampleField.text
                }

                Text {
                    width: parent.width
                    visible: previewFontLoader.status !== FontLoader.Ready
                        && structuredWrap.controller !== null && structuredWrap.controller.fontUrl === ""
                    text: qsTranslate("Inspector", "当前格式仅显示字体元数据（未检测到 woff2_decompress）")
                    color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    wrapMode: Text.Wrap
                }

                Repeater {
                    model: [14, 20, 28, 40]

                    delegate: Column {
                        id: fontSizeSample
                        required property int modelData
                        width: fontCol.width
                        spacing: 2

                        Text {
                            text: fontSizeSample.modelData + " px"
                            color: structuredWrap.inspector !== null ? structuredWrap.inspector.faintColor : Theme.inkTertiary
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                        }

                        Text {
                            width: parent.width
                            text: structuredWrap.inspector !== null ? structuredWrap.inspector.fontSampleText : ""
                            color: structuredWrap.inspector !== null ? structuredWrap.inspector.textColor : Theme.ink
                            font.family: previewFontLoader.status === FontLoader.Ready
                                ? previewFontLoader.name : Theme.uiFamily
                            font.pixelSize: fontSizeSample.modelData
                            wrapMode: Text.Wrap
                            textFormat: Text.PlainText
                        }
                    }
                }

                Text {
                    width: parent.width
                    text: "ABCDEFGHIJKLMNOPQRSTUVWXYZ\nabcdefghijklmnopqrstuvwxyz\n0123456789 !@#$%^&*()-+=[]{}"
                    color: structuredWrap.inspector !== null ? structuredWrap.inspector.mutedColor : Theme.inkSecondary
                    font.family: previewFontLoader.status === FontLoader.Ready
                        ? previewFontLoader.name : Theme.uiFamily
                    font.pixelSize: 16
                    lineHeight: 1.4
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                }
            }
        }
    }
}
