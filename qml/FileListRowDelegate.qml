pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
import dae 1.0
import dae.m3 1.0
import "Localize.js" as Localize

// Recycled detail-list row delegate extracted from `FileList.qml`, extended
// with optional WDX custom metadata column cells (`shownCustomColumns`).
Item {
    id: row

    property FileList fileList: null
    property ListView listView: null
    property ToolTip cellToolTip: null

    required property int index
    required property string fileName
    required property string filePath
    required property string relativePath
    required property string sizeText
    required property bool isDir
    required property bool hidden
    required property bool readOnly
    required property string iconSource
    required property string category
    required property string extension
    required property string thumbnailSource
    required property string gitStatus
    required property bool createdFallback
    required property string tagNames
    required property string tagColors
    required property string groupLabel
    required property string typeName
    required property double modifiedAt
    required property double createdAt
    required property bool previousSelected
    required property bool nextSelected
    required property bool selected
    required property bool brokenLink
    required property string cloudState
    required property int treeDepth
    required property bool treeExpanded
    required property bool treeLoading
    required property string compareStatus
    required property string customValues

    readonly property var parsedCustomValues: row.fileList !== null
        && row.fileList.hasCustomColumns && row.customValues !== ""
        ? TextHelper.parseJsonObject(row.customValues) : null

    readonly property real treeIndent: row.fileList !== null && row.fileList.treeActive
        ? (16 + Math.min(row.treeDepth * 16, Math.max(0, row.fileList.nameColumnWidth - 96))) : 0
    readonly property string compareLabel: row.compareStatus === "onlyLeft"
        ? qsTranslate("FileList", "仅左侧")
        : (row.compareStatus === "onlyRight" ? qsTranslate("FileList", "仅右侧")
            : (row.compareStatus === "newer" ? qsTranslate("FileList", "较新")
                : (row.compareStatus === "older" ? qsTranslate("FileList", "较旧")
                    : (row.compareStatus === "diffHash" ? qsTranslate("FileList", "内容不同") : ""))))
    readonly property color compareBadgeColor: row.compareStatus === "newer"
        ? Theme.success
        : (row.compareStatus === "older" ? Theme.warning
            : (row.compareStatus === "diffHash" ? Theme.danger : Theme.accent))
    readonly property color compareWash: row.compareStatus === "newer"
        ? Theme.mix(Theme.success, Theme.surface, Theme.dark ? 0.85 : 0.92)
        : (row.compareStatus === "older"
            ? Theme.mix(Theme.warning, Theme.surface, Theme.dark ? 0.86 : 0.92)
            : (row.compareStatus === "diffHash"
                ? Theme.mix(Theme.danger, Theme.surface, Theme.dark ? 0.85 : 0.92)
                : ((row.compareStatus === "onlyLeft" || row.compareStatus === "onlyRight")
                    ? Theme.mix(Theme.accent, Theme.surface, Theme.dark ? 0.85 : 0.92)
                    : "transparent")))

    onEditingChanged: if (row.editing && row.fileList !== null) row.fileList.activeRenameIndent = row.treeIndent

    width: row.fileList !== null ? row.fileList.tableWidth : 0
    height: row.fileList !== null ? row.fileList.rowHeight : 32
    opacity: row.isCut ? 0.4 : 1

    property bool reusing: false
    property bool pooled: false
    property bool externalIconReady: false

    onIconSourceChanged: if (ExplorerPrefs.iconStyle === "system" && !row.showThumbnail) row.externalIconReady = false
    onThumbnailSourceChanged: if (row.showThumbnail) row.externalIconReady = false

    function finishReuse(): void {
        row.reusing = false
    }

    ListView.onPooled: {
        row.pooled = true
        row.reusing = true
        if (row.cellToolTip !== null)
            row.cellToolTip.hide()
        if (row.editing && row.fileList !== null)
            row.fileList.cancelRename()
    }
    ListView.onReused: {
        row.pooled = false
        row.reusing = true
        Qt.callLater(row.finishReuse)
    }

    readonly property bool dropTarget: row.fileList !== null && row.fileList.dropTargetPath !== ""
        && row.isDir && row.filePath === row.fileList.dropTargetPath
    readonly property bool dropBlocked: row.fileList !== null && row.fileList.dropBlockedRow === row.index
    readonly property bool editing: row.fileList !== null && row.fileList.renamePath !== ""
        && row.filePath === row.fileList.renamePath
    readonly property bool current: row.listView !== null && row.listView.currentIndex === row.index
    readonly property bool focusedCursor: row.listView !== null && row.fileList !== null
        && row.listView.activeFocus && row.fileList.keyboardCursor && row.current
    readonly property bool showThumbnail: ExplorerPrefs.rowThumbnails
        && !row.isDir && row.thumbnailSource !== ""
    readonly property bool hasGitStatus: row.gitStatus !== ""
    readonly property string gitLetter: row.gitStatus === "added" ? "A"
        : (row.gitStatus === "modified" ? "M"
            : (row.gitStatus === "untracked" ? "?" : ""))
    readonly property color gitBadgeColor: row.gitStatus === "modified"
        ? Theme.warning
        : (row.gitStatus === "added"
            ? Theme.success
            : Theme.accent)
    readonly property bool isCut: row.fileList !== null && row.fileList.cutSet[row.filePath] === true
    readonly property string warningText: row.brokenLink
        ? qsTranslate("FileList", "链接已失效")
        : (row.readOnly ? qsTranslate("FileList", "只读，无写入权限") : "")
    readonly property bool transferring: row.fileList !== null && row.fileList.transferSet[row.filePath] === true
    readonly property bool cloudPath: row.transferring && TextHelper.isRemoteUri(row.filePath)
    readonly property string statusMark: row.brokenLink
        ? "broken" : (row.readOnly ? "locked"
            : (row.cloudState !== "" ? "cloud"
                : (row.transferring ? (row.cloudPath ? "cloud" : "busy") : "")))
    readonly property bool flash: row.fileList !== null && row.fileList.flashPath !== ""
        && row.fileList.flashPath === row.filePath
    readonly property bool measuring: row.fileList !== null && row.isDir && row.selected
        && row.fileList.measuringSizes
    readonly property list<string> tagColorsList: row.tagColors !== ""
        ? row.tagColors.split(",") : (row.fileList !== null ? row.fileList.emptyList : [])
    readonly property list<string> tagNamesList: row.fileList !== null && row.fileList.showTagsCol && row.tagNames !== ""
        ? row.tagNames.split(", ") : (row.fileList !== null ? row.fileList.emptyList : [])
    readonly property int tagDotCount: Math.min(3, row.tagColorsList.length)
    readonly property real tagDotsWidth: row.tagDotCount === 0 ? 0
        : row.tagDotCount * 6 + (row.tagDotCount - 1) * 3 + 8
    readonly property bool hasPath: row.fileList !== null
        && (row.fileList.searchModel !== null
            || (row.fileList.tab !== null && row.fileList.tab.listing !== null
                && row.fileList.tab.listing.flattened))
        && row.relativePath !== "" && row.relativePath !== row.fileName
    readonly property bool separateExtension: ExplorerPrefs.showExtensions
        && row.extension !== ""
    readonly property string stemText: {
        if (!row.separateExtension)
            return row.fileList !== null ? row.fileList.displayName(row.fileName, row.extension) : row.fileName
        const suffix = "." + row.extension
        return row.fileName.endsWith(suffix)
            ? row.fileName.slice(0, -suffix.length) : row.fileName
    }
    readonly property string extensionText: row.separateExtension
        ? "." + row.extension : ""
    readonly property real nameBudget: Math.max(0,
        nameCell.width - row.tagDotsWidth - (row.hasPath ? 104 : 0))
    readonly property real extWidth: row.separateExtension && row.fileList !== null
        ? (1 + row.fileList.extensionAdvance(row.extensionText)) : 0
    readonly property real stemBudget: Math.max(0, row.nameBudget - row.extWidth)
    readonly property bool truncated: {
        if (!row.separateExtension)
            return false
        if (row.stemBudget <= 0)
            return row.stemText.length > 0
        return TextHelper.textExceedsBudget(
            row.stemText, Theme.typeRow, 450, Theme.uiFamily, row.stemBudget)
    }
    readonly property bool singleString: row.truncated
        && row.separateExtension && row.stemText.length < 14
    readonly property string stemDisplay: {
        if (row.fileList === null)
            return row.fileName
        if (!row.separateExtension || row.singleString)
            return row.fileList.displayName(row.fileName, row.extension)
        if (!row.truncated)
            return row.stemText
        return row.fileList.middleElide(row.fileName, row.stemText, row.extensionText)
    }

    Accessible.role: Accessible.ListItem
    Accessible.name: row.fileList !== null
        ? row.fileList.displayName(row.fileName, row.extension) : row.fileName
    Accessible.description: Localize.typeName(row.typeName)
        + (row.warningText !== "" ? " · " + row.warningText : "")
        + (row.transferring ? " · " + qsTranslate("FileList", "正在传输") : "")
    Accessible.selectable: true
    Accessible.selected: row.selected
    Accessible.onPressAction: if (row.fileList !== null) row.fileList.handleActivate(row.index)

    Rectangle {
        id: rowMask
        visible: row.fileList === null || !row.fileList.gpuRowLayer
            || row.dropTarget || row.focusedCursor || row.flash
            || (!row.selected
                && (rowHover.containsMouse || row.compareLabel !== ""))
        anchors.fill: parent
        anchors.leftMargin: 6
        anchors.rightMargin: 6
        anchors.topMargin: !row.dropTarget && row.selected && row.previousSelected
            ? -(row.fileList !== null ? row.fileList.selectionBleed : 0) : 1
        anchors.bottomMargin: !row.dropTarget && row.selected && row.nextSelected
            ? -(row.fileList !== null ? row.fileList.selectionBleed : 0) : 1
        topLeftRadius: !row.dropTarget && row.selected && row.previousSelected ? 0 : Theme.radiusMd
        topRightRadius: !row.dropTarget && row.selected && row.previousSelected ? 0 : Theme.radiusMd
        bottomLeftRadius: !row.dropTarget && row.selected && row.nextSelected ? 0 : Theme.radiusMd
        bottomRightRadius: !row.dropTarget && row.selected && row.nextSelected ? 0 : Theme.radiusMd
        color: row.flash
            ? (row.selected
                ? Theme.mix(Theme.accent, Theme.selection, Theme.dark ? 0.40 : 0.22)
                : Theme.accentSoftStrong)
            : (row.selected ? Theme.selection
                : row.dropTarget ? Theme.accentSoft
                : (rowHover.containsMouse ? Theme.hover
                    : (row.compareLabel !== "" ? row.compareWash : "transparent")))
        border.width: (row.dropTarget || row.focusedCursor) ? 2 : 0
        border.color: Theme.accent
        Accessible.ignored: true

        Behavior on color {
            enabled: Theme.motion && !row.reusing
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }
    }

    Loader {
        anchors.fill: rowMask
        active: row.dropBlocked
        visible: active
        Accessible.ignored: true

        sourceComponent: DashedFrame {
            stroke: Theme.inkTertiary
            radius: Theme.radiusMd
        }
    }

    Loader {
        id: treeDisclosure
        x: Math.max(8, row.treeIndent - 8)
        width: 20
        height: parent.height
        active: row.fileList !== null && row.fileList.treeActive && row.isDir
        visible: active
        z: 5
        Accessible.ignored: true

        sourceComponent: Item {
            anchors.fill: parent

            Glyph {
                anchors.centerIn: parent
                kind: row.treeLoading ? "refresh" : "chevronRight"
                width: 11
                height: 11
                tint: row.treeLoading
                    ? Theme.accent
                    : (treeDisclosureArea.containsMouse ? Theme.ink : Theme.inkTertiary)
                rotation: !row.treeLoading && row.treeExpanded ? 90 : 0

                Behavior on rotation {
                    enabled: Theme.motion && !row.reusing
                    NumberAnimation { duration: Theme.motionFast; easing.type: Easing.OutCubic }
                }
            }

            MouseArea {
                id: treeDisclosureArea
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                preventStealing: true
                Accessible.role: Accessible.Button
                Accessible.name: row.treeExpanded
                    ? qsTranslate("FileList", "折叠文件夹 %1").arg(row.fileName)
                    : qsTranslate("FileList", "展开文件夹 %1").arg(row.fileName)
                onPressed: function (mouse) { mouse.accepted = true }
                onClicked: function (mouse) {
                    mouse.accepted = true
                    if (row.fileList !== null && row.fileList.tab !== null && row.fileList.tab.listing !== null)
                        row.fileList.tab.listing.toggleTreeExpand(row.index)
                }
                onDoubleClicked: function (mouse) { mouse.accepted = true }
            }
        }
    }

    Image {
        id: glyphIcon
        x: 16 + row.treeIndent
        width: row.fileList !== null ? row.fileList.rowGlyphPixelEdge / Math.max(1, row.fileList.dpr) : 18
        height: width
        anchors.verticalCenter: parent.verticalCenter
        readonly property bool wanted: (row.showThumbnail
            || ExplorerPrefs.iconStyle === "system") ? !row.externalIconReady : true
        visible: wanted
        source: wanted && row.fileList !== null ? row.fileList.rowFileGlyphUrl(row.category, row.isDir) : ""
        sourceSize.width: row.fileList !== null ? row.fileList.rowGlyphPixelEdge : 18
        sourceSize.height: row.fileList !== null ? row.fileList.rowGlyphPixelEdge : 18
        fillMode: Image.Stretch
        smooth: true
        cache: true
        asynchronous: false
        Accessible.ignored: true
    }

    Loader {
        id: externalIconLoader
        x: 16 + row.treeIndent
        width: 18
        height: 18
        anchors.verticalCenter: parent.verticalCenter
        active: row.showThumbnail || ExplorerPrefs.iconStyle === "system"
        visible: active && (row.showThumbnail || row.externalIconReady)
        Accessible.ignored: true

        sourceComponent: Image {
            anchors.fill: parent
            source: row.showThumbnail ? row.thumbnailSource : row.iconSource
            sourceSize.width: Math.round((row.showThumbnail ? 36 : 18) * (row.fileList !== null ? row.fileList.dpr : 1))
            sourceSize.height: Math.round((row.showThumbnail ? 36 : 18) * (row.fileList !== null ? row.fileList.dpr : 1))
            fillMode: row.showThumbnail ? Image.PreserveAspectCrop : Image.PreserveAspectFit
            asynchronous: true
            smooth: true
            onStatusChanged: row.externalIconReady = (status === Image.Ready)
            Component.onDestruction: row.externalIconReady = false
        }
    }

    Loader {
        id: springRingLoader
        anchors.centerIn: glyphIcon
        width: glyphIcon.width + 8
        height: glyphIcon.height + 8
        z: 3
        active: row.fileList !== null && row.isDir && row.fileList.springPath !== ""
            && row.fileList.springPath === row.filePath
        visible: active
        Accessible.ignored: true

        sourceComponent: Shape {
            id: springArcShape
            anchors.fill: parent
            preferredRendererType: Shape.CurveRenderer

            property real progress: Theme.motion ? 0 : 1

            NumberAnimation on progress {
                running: Theme.motion
                from: 0
                to: 1
                duration: 600
                easing.type: Easing.Linear
            }

            ShapePath {
                fillColor: "transparent"
                strokeColor: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.25)
                strokeWidth: 2
                PathAngleArc {
                    centerX: springArcShape.width / 2
                    centerY: springArcShape.height / 2
                    radiusX: Math.min(springArcShape.width, springArcShape.height) / 2 - 1.5
                    radiusY: Math.min(springArcShape.width, springArcShape.height) / 2 - 1.5
                    startAngle: -90
                    sweepAngle: 360
                }
            }

            ShapePath {
                fillColor: "transparent"
                strokeColor: Theme.accent
                strokeWidth: 2
                capStyle: ShapePath.RoundCap
                PathAngleArc {
                    centerX: springArcShape.width / 2
                    centerY: springArcShape.height / 2
                    radiusX: Math.min(springArcShape.width, springArcShape.height) / 2 - 1.5
                    radiusY: Math.min(springArcShape.width, springArcShape.height) / 2 - 1.5
                    startAngle: -90
                    sweepAngle: 360 * springArcShape.progress
                }
            }
        }
    }

    Loader {
        x: glyphIcon.x + glyphIcon.width - 8
        y: glyphIcon.y + glyphIcon.height - 9
        width: 9
        height: 9
        active: row.statusMark !== ""
        visible: active
        Accessible.ignored: true

        sourceComponent: Item {
            anchors.fill: parent

            Glyph {
                anchors.centerIn: parent
                visible: row.statusMark === "broken"
                kind: "external"
                dpr: row.fileList !== null ? row.fileList.dpr : 1
                implicitWidth: 9
                implicitHeight: 9
                tint: Theme.danger
            }

            Item {
                anchors.centerIn: parent
                visible: row.statusMark === "locked"
                width: 7
                height: 8

                Rectangle {
                    x: 2
                    y: 0
                    width: 3
                    height: 4
                    radius: 1.5
                    color: "transparent"
                    border.width: 1
                    border.color: Theme.warning
                }

                Rectangle {
                    anchors.bottom: parent.bottom
                    width: parent.width
                    height: 5
                    radius: 1
                    color: Theme.warning
                }
            }

            Glyph {
                anchors.centerIn: parent
                visible: row.statusMark === "cloud"
                kind: "cloud"
                dpr: row.fileList !== null ? row.fileList.dpr : 1
                implicitWidth: 9
                implicitHeight: 9
                tint: Theme.accent
            }

            Rectangle {
                anchors.centerIn: parent
                visible: row.statusMark === "busy"
                width: 6
                height: 6
                radius: 3
                color: Theme.accent
            }
        }
    }

    Loader {
        id: measuringRing
        x: Math.max(0, detailsRow.x - 20)
        width: 12
        height: 12
        anchors.verticalCenter: parent.verticalCenter
        active: row.measuring && !row.pooled
        visible: active
        Accessible.ignored: true

        sourceComponent: ChromeSpinner {
            anchors.fill: parent
            color: Theme.accent
            strokeWidth: 1.5
            running: true
            reduceMotion: !Theme.motion
        }
    }

    Row {
        id: nameCell
        x: 42 + row.treeIndent
        width: Math.max(0, detailsRow.x - 8 - x
            - (rowTrailing.visible ? rowTrailing.width + 6 : 0))
        height: parent.height
        anchors.verticalCenter: parent.verticalCenter
        spacing: 0
        visible: !row.editing

        Text {
            id: stemLabel
            height: nameCell.height
            width: row.singleString
                ? row.nameBudget
                : Math.min(implicitWidth, row.stemBudget)
            verticalAlignment: Text.AlignVCenter
            text: row.fileList !== null && row.fileList.highlightNeedle !== ""
                ? row.fileList.highlighted(row.stemDisplay) : row.stemDisplay
            color: row.hidden ? Theme.inkTertiary : Theme.ink
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeRow
            font.weight: 450
            font.italic: row.category === "link"
            textFormat: row.fileList !== null && row.fileList.highlightNeedle !== ""
                ? Text.StyledText : Text.PlainText
            elide: Text.ElideMiddle
        }

        Text {
            id: extensionLabel
            visible: row.separateExtension && !row.singleString
            height: nameCell.height
            leftPadding: 1
            verticalAlignment: Text.AlignVCenter
            text: row.extensionText
            color: Theme.inkTertiary
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeCaption
            textFormat: Text.PlainText
        }

        Row {
            id: tagDotsRow
            visible: row.tagDotCount > 0
            height: nameCell.height
            leftPadding: 8
            spacing: 3

            Rectangle {
                visible: row.tagDotCount > 0
                width: 6
                height: 6
                radius: 3
                anchors.verticalCenter: parent.verticalCenter
                color: row.tagDotCount > 0 ? Theme.tagColorFor(row.tagColorsList[0]) : "transparent"
            }
            Rectangle {
                visible: row.tagDotCount > 1
                width: 6
                height: 6
                radius: 3
                anchors.verticalCenter: parent.verticalCenter
                color: row.tagDotCount > 1 ? Theme.tagColorFor(row.tagColorsList[1]) : "transparent"
            }
            Rectangle {
                visible: row.tagDotCount > 2
                width: 6
                height: 6
                radius: 3
                anchors.verticalCenter: parent.verticalCenter
                color: row.tagDotCount > 2 ? Theme.tagColorFor(row.tagColorsList[2]) : "transparent"
            }
        }

        Text {
            visible: row.hasPath
            height: nameCell.height
            leftPadding: 8
            width: row.hasPath ? Math.max(0, nameCell.width - stemLabel.width
                - (extensionLabel.visible ? extensionLabel.width : 0)
                - (tagDotsRow.visible ? tagDotsRow.width : 0)) : 0
            verticalAlignment: Text.AlignVCenter
            text: row.hasPath ? row.relativePath : ""
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
            textFormat: Text.PlainText
            elide: Text.ElideMiddle
        }
    }

    Loader {
        id: rowTrailing
        anchors.right: detailsRow.left
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        height: parent.height
        active: (row.compareLabel !== "" || row.warningText !== "") && !row.editing
        visible: active
        Accessible.ignored: true

        sourceComponent: Row {
            height: row.height
            spacing: 6

            Rectangle {
                id: rowCompareBadge
                visible: row.compareLabel !== ""
                height: 18
                implicitWidth: compareBadgeLabel.implicitWidth + 10
                radius: height / 2
                y: Math.round((parent.height - height) / 2)
                color: Theme.mix(row.compareBadgeColor, Theme.surface, Theme.dark ? 0.78 : 0.88)
                border.width: 1
                border.color: Theme.mix(row.compareBadgeColor, Theme.hairline, Theme.dark ? 0.55 : 0.65)
                Accessible.ignored: true

                Text {
                    id: compareBadgeLabel
                    anchors.centerIn: parent
                    text: row.compareLabel
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.DemiBold
                    color: row.compareBadgeColor
                }
            }

            Rectangle {
                visible: row.warningText !== ""
                width: 6
                height: 6
                radius: 3
                y: Math.round((parent.height - height) / 2)
                color: row.brokenLink ? Theme.danger : Theme.warning
            }

            Text {
                visible: row.warningText !== ""
                y: Math.round((parent.height - height) / 2)
                text: row.warningText
                color: row.brokenLink ? Theme.danger : Theme.warning
                font.pixelSize: Theme.typeMicro
                textFormat: Text.PlainText
            }
        }
    }

    Loader {
        x: (row.fileList !== null ? row.fileList.tableWidth : 0) - 16
        width: 12
        height: 12
        anchors.verticalCenter: parent.verticalCenter
        active: row.category === "link"
        visible: active
        Accessible.ignored: true

        sourceComponent: Glyph {
            anchors.fill: parent
            kind: "external"
            dpr: row.fileList !== null ? row.fileList.dpr : 1
            tint: row.brokenLink ? Theme.danger : Theme.inkTertiary
            Accessible.ignored: true
        }
    }

    Row {
        id: detailsRow
        x: row.fileList !== null ? row.fileList.detailsLeft : 0
        anchors.verticalCenter: parent.verticalCenter
        height: parent.height
        spacing: 0

        Text {
            id: sizeCell
            visible: row.fileList !== null && row.fileList.showSizeCol
            width: row.fileList !== null ? row.fileList.sizeColWidth : 88
            height: detailsRow.height
            rightPadding: row.fileList !== null ? row.fileList.columnGutter : 14
            horizontalAlignment: Text.AlignRight
            verticalAlignment: Text.AlignVCenter
            text: visible ? row.sizeText : ""
            color: Theme.inkSecondary
            font.pixelSize: Theme.typeCaption
            font.features: { "tnum": 1 }
            textFormat: Text.PlainText
            elide: Text.ElideRight
            Accessible.ignored: true
        }

        Item {
            id: typeCell
            visible: row.fileList !== null && row.fileList.showTypeCol
            width: row.fileList !== null ? row.fileList.typeColWidth : 104
            height: detailsRow.height

            Row {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.rightMargin: row.fileList !== null ? row.fileList.columnGutter : 14
                anchors.verticalCenter: parent.verticalCenter
                spacing: 6

                Text {
                    width: Math.min(implicitWidth,
                        Math.max(0, typeCell.width - (row.fileList !== null ? row.fileList.columnGutter : 14)
                            - (row.hasGitStatus ? 18 : 0)))
                    text: typeCell.visible ? Localize.typeName(row.typeName) : ""
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                    Accessible.ignored: true
                }

                Text {
                    visible: row.hasGitStatus
                    text: row.gitLetter
                    color: row.gitBadgeColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                    font.preferShaping: false
                    textFormat: Text.PlainText
                    Accessible.ignored: true
                }
            }
        }

        Text {
            id: modifiedCell
            visible: row.fileList !== null && row.fileList.showModifiedCol
            width: row.fileList !== null ? row.fileList.modifiedColWidth : 150
            height: detailsRow.height
            rightPadding: row.fileList !== null ? row.fileList.columnGutter : 14
            horizontalAlignment: Text.AlignRight
            verticalAlignment: Text.AlignVCenter
            text: visible && row.fileList !== null
                ? TextHelper.formatRelativeTime(
                    row.modifiedAt, row.fileList.absoluteTimestamps,
                    row.fileList.localeTag, row.fileList.yesterdayTemplate)
                : ""
            color: Theme.inkSecondary
            font.pixelSize: Theme.typeCaption
            font.features: { "tnum": 1 }
            textFormat: Text.PlainText
            elide: Text.ElideRight
            Accessible.ignored: true
        }

        Text {
            id: createdCell
            visible: row.fileList !== null && row.fileList.showCreatedCol
            width: row.fileList !== null ? row.fileList.createdColWidth : 150
            height: detailsRow.height
            rightPadding: row.fileList !== null ? row.fileList.columnGutter : 14
            horizontalAlignment: Text.AlignRight
            verticalAlignment: Text.AlignVCenter
            text: visible && row.fileList !== null
                ? (row.createdAt
                    ? TextHelper.formatRelativeTime(
                        row.createdAt, row.fileList.absoluteTimestamps,
                        row.fileList.localeTag, row.fileList.yesterdayTemplate)
                    : "—")
                : ""
            color: row.createdFallback ? Theme.inkTertiary : Theme.inkSecondary
            font.pixelSize: Theme.typeCaption
            font.features: { "tnum": 1 }
            textFormat: Text.PlainText
            elide: Text.ElideRight
            Accessible.ignored: true
        }

        Item {
            id: tagsCell
            visible: row.fileList !== null && row.fileList.showTagsCol
            width: row.fileList !== null ? row.fileList.tagsColWidth : 120
            height: detailsRow.height

            Loader {
                anchors.fill: parent
                active: tagsCell.visible && row.tagNamesList.length > 0
                visible: active
                Accessible.ignored: true

                sourceComponent: Row {
                    anchors.fill: parent
                    anchors.leftMargin: 4
                    anchors.rightMargin: row.fileList !== null ? row.fileList.columnGutter : 14
                    spacing: 4

                    Rectangle {
                        visible: row.tagNamesList.length > 0
                        width: Math.min(48, tagPill0.implicitWidth + 12)
                        height: 16
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusFull
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.outlineVariant

                        Row {
                            id: tagPill0
                            anchors.centerIn: parent
                            spacing: 3

                            Rectangle {
                                width: 5
                                height: 5
                                radius: 2.5
                                anchors.verticalCenter: parent.verticalCenter
                                color: Theme.tagColorFor(row.tagColorsList.length > 0 ? row.tagColorsList[0] : "")
                            }

                            Text {
                                width: Math.min(30, implicitWidth)
                                anchors.verticalCenter: parent.verticalCenter
                                text: row.tagNamesList.length > 0 ? row.tagNamesList[0] : ""
                                color: Theme.inkSecondary
                                font.pixelSize: Theme.typeMicro
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                            }
                        }
                    }

                    Rectangle {
                        visible: row.tagNamesList.length > 1
                        width: Math.min(48, tagPill1.implicitWidth + 12)
                        height: 16
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusFull
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.outlineVariant

                        Row {
                            id: tagPill1
                            anchors.centerIn: parent
                            spacing: 3

                            Rectangle {
                                width: 5
                                height: 5
                                radius: 2.5
                                anchors.verticalCenter: parent.verticalCenter
                                color: Theme.tagColorFor(row.tagColorsList.length > 1 ? row.tagColorsList[1] : "")
                            }

                            Text {
                                width: Math.min(30, implicitWidth)
                                anchors.verticalCenter: parent.verticalCenter
                                text: row.tagNamesList.length > 1 ? row.tagNamesList[1] : ""
                                color: Theme.inkSecondary
                                font.pixelSize: Theme.typeMicro
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                            }
                        }
                    }

                    Text {
                        visible: row.tagNamesList.length > 2
                        anchors.verticalCenter: parent.verticalCenter
                        text: "+" + (row.tagNamesList.length - 2)
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                        font.preferShaping: false
                        textFormat: Text.PlainText
                    }
                }
            }
        }

        // Dynamic WDX custom metadata columns (0 delegates when no WDX plugin is enabled).
        Repeater {
            model: row.fileList !== null ? row.fileList.shownCustomColumns : []

            delegate: Text {
                id: customCell
                required property var modelData
                width: Number(customCell.modelData.width || customCell.modelData.defaultWidth || 120)
                height: detailsRow.height
                rightPadding: row.fileList !== null ? row.fileList.columnGutter : 14
                horizontalAlignment: customCell.modelData.align === "right"
                    ? Text.AlignRight : Text.AlignLeft
                verticalAlignment: Text.AlignVCenter
                text: row.parsedCustomValues !== null && row.parsedCustomValues[customCell.modelData.id] !== undefined
                    ? String(row.parsedCustomValues[customCell.modelData.id]) : ""
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                textFormat: Text.PlainText
                elide: Text.ElideRight
                Accessible.ignored: true
            }
        }
    }

    function updateCellTooltip(mouseX: real): void {
        if (row.cellToolTip === null || row.fileList === null)
            return
        if (mouseX < detailsRow.x) {
            row.cellToolTip.hide()
            return
        }
        let cursorX = detailsRow.x
        if (row.fileList.showSizeCol) {
            if (mouseX < cursorX + row.fileList.sizeColWidth) {
                row.cellToolTip.hide()
                return
            }
            cursorX += row.fileList.sizeColWidth
        }
        if (row.fileList.showTypeCol) {
            if (mouseX < cursorX + row.fileList.typeColWidth) {
                row.cellToolTip.hide()
                return
            }
            cursorX += row.fileList.typeColWidth
        }
        if (row.fileList.showModifiedCol) {
            if (mouseX < cursorX + row.fileList.modifiedColWidth) {
                row.cellToolTip.scheduleFor(modifiedCell, TextHelper.formatFullTimestamp(row.modifiedAt))
                return
            }
            cursorX += row.fileList.modifiedColWidth
        }
        if (row.fileList.showCreatedCol) {
            if (mouseX < cursorX + row.fileList.createdColWidth) {
                row.cellToolTip.scheduleFor(createdCell, TextHelper.formatFullTimestamp(row.createdAt))
                return
            }
            cursorX += row.fileList.createdColWidth
        }
        if (row.fileList.showTagsCol && mouseX < cursorX + row.fileList.tagsColWidth) {
            if (row.tagNames !== "")
                row.cellToolTip.scheduleFor(tagsCell, row.tagNames)
            else
                row.cellToolTip.hide()
            return
        }
        row.cellToolTip.hide()
    }

    MouseArea {
        id: rowHover
        anchors.fill: parent
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton | Qt.RightButton
        cursorShape: ExplorerPrefs.singleClickOpen
            ? Qt.PointingHandCursor : Qt.ArrowCursor
        enabled: !row.editing
        onPressed: function (mouse) {
            if (row.cellToolTip !== null)
                row.cellToolTip.hide()
            if (row.fileList === null)
                return
            row.fileList.keyboardCursor = false
            if (mouse.button === Qt.LeftButton)
                row.fileList.prepareDrag(row.index, row.selected, mouse)
        }
        onPositionChanged: function (mouse) {
            if (row.fileList === null)
                return
            row.fileList.continueDrag(mouse)
            if (!row.fileList.dragStarted)
                row.updateCellTooltip(mouse.x)
        }
        onExited: if (row.cellToolTip !== null) row.cellToolTip.hide()
        onReleased: if (row.fileList !== null) row.fileList.dragArmed = false
        onCanceled: if (row.fileList !== null) row.fileList.dragArmed = false
        onClicked: function (mouse) {
            if (row.fileList === null)
                return
            if (mouse.button === Qt.LeftButton && row.fileList.suppressClick) {
                row.fileList.suppressClick = false
                return
            }
            if (mouse.button === Qt.RightButton) {
                if (!row.selected)
                    row.fileList.handleClick(row.index, false, false)
                const point = row.mapToItem(null, mouse.x, mouse.y)
                row.fileList.requestContext(row.filePath, row.isDir, point.x, point.y)
                return
            }
            const ctrl = (mouse.modifiers & Qt.ControlModifier) !== 0
            const shift = (mouse.modifiers & Qt.ShiftModifier) !== 0
            row.fileList.handleClick(row.index, ctrl, shift)
            if (ExplorerPrefs.singleClickOpen && !ctrl && !shift)
                row.fileList.handleActivate(row.index)
        }
        onDoubleClicked: function (mouse) {
            if (row.fileList !== null && mouse.button === Qt.LeftButton && !ExplorerPrefs.singleClickOpen)
                row.fileList.handleActivate(row.index)
        }
    }
}
