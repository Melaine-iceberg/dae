pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQml.Models
import dae 1.0

// The landing page (§11.1): a quiet, grouped list, not a board.
//
// Titles and instructions are gone. The page opens on 快速访问, then the
// groups the model publishes — 项目, 最近, 磁盘, 标签 — each on the same
// 40 dp row the file list and the trash mount. A section heading is 11 px
// tertiary type, not a card; a destination is never a sticky note.
Item {
    id: root

    property OverviewModel model: null
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property color hairline: Theme.hairline
    property string commandShortcut: "Ctrl+K"
    property real dpr: Screen.devicePixelRatio

    signal openRequested(string kind, string path)
    signal commandPaletteRequested()

    readonly property color contentColor: Theme.content

    readonly property int sideMargin: 24
    /// The list keeps the single-column readable measure shared with settings:
    /// home is a column of names, and stretching past `Theme.readingMaxWidth`
    /// stops being scannable.
    readonly property int contentMax: Theme.readingMaxWidth
    readonly property int contentWidth: Math.max(320,
        Math.min(width - sideMargin * 2, contentMax))
    readonly property int sectionGap: 26

    SortFilterProxyModel {
        id: quickAccessModel
        model: root.model
        filters: [
            ValueFilter {
                roleName: "section"
                value: "Favorites"
            }
        ]
    }

    component OverviewSection: Column {
        final property Item firstEntry: null
    }

    function takeFocus(): void {
        if (quickAccessRepeater.count > 0) {
            const firstChip = quickAccessRepeater.itemAt(0)
            if (firstChip !== null) {
                firstChip.forceActiveFocus()
                return
            }
        }
        for (let index = 0; index < sectionsRepeater.count; index += 1) {
            const sectionItem = sectionsRepeater.itemAt(index) as OverviewSection
            if (sectionItem !== null && sectionItem.firstEntry !== null) {
                sectionItem.firstEntry.forceActiveFocus()
                return
            }
        }
    }

    function glyphKind(icon: string): string {
        switch (icon) {
        case "home": return "home"
        case "desktop": return "desktop"
        case "documents": return "documents"
        case "downloads": return "downloads"
        case "pictures": return "pictures"
        case "music": return "music"
        case "videos": return "videos"
        case "star":
        case "favorite": return "star"
        case "project": return "folder"
        case "tag": return "tag"
        case "drive": return "drive"
        case "file": return "file"
        default: return "folder"
        }
    }

    function openNote(kind: string, path: string, isDir: bool): void {
        if (kind === "tag")
            root.openRequested("tag", path)
        else if (kind === "recent" && !isDir)
            root.openRequested("file", path)
        else
            root.openRequested("navigate", path)
    }

    function sectionLabel(value: string): string {
        switch (value) {
        case "Projects": return qsTr("项目")
        case "Favorites": return qsTr("已固定")
        case "Recent": return qsTr("最近")
        case "Tags": return qsTr("标签")
        case "Drives": return qsTr("磁盘")
        default: return value
        }
    }

    function placeLabel(icon: string): string {
        switch (icon) {
        case "home": return qsTr("主目录")
        case "desktop": return qsTr("桌面")
        case "documents": return qsTr("文档")
        case "downloads": return qsTr("下载")
        case "pictures": return qsTr("图片")
        case "music": return qsTr("音乐")
        case "videos": return qsTr("视频")
        default: return ""
        }
    }

    function detailLabel(value: string): string {
        const count = /^(\d+) items?$/.exec(value)
        if (count)
            return qsTr("%n 项", "", Number(count[1]))
        return value
    }

    function changeLabel(value: string): string {
        if (value === "Clean")
            return qsTr("干净")
        if (value === "Untracked")
            return qsTr("未跟踪")
        const count = /^(\d+) changes?$/.exec(value)
        if (count)
            return qsTr("%n 项变更", "", Number(count[1]))
        return value
    }

    function timeLabel(value: string): string {
        if (value === "Today")
            return qsTr("今天")
        if (value === "Yesterday")
            return qsTr("昨天")
        const days = /^(\d+) days ago$/.exec(value)
        if (days)
            return qsTr("%n 天前", "", Number(days[1]))
        return value
    }

    /// §11.1 reads a recent row as name · relative path · time. The row shows
    /// the item's own path with the home prefix dropped (`code\dae`); anything
    /// outside home stays absolute (`K:\backup`). Recents spell separators as
    /// `/` even on Windows, so the comparison normalizes them.
    function relativePath(value: string): string {
        const home = String(Workspace.homeDirectory)
        if (home === "" || value.length <= home.length)
            return value
        const slashed = function(text) { return text.replace(/\\/g, "/") }
        const separator = value.charAt(home.length)
        if (separator !== "/" && separator !== "\\")
            return value
        const head = slashed(value.substring(0, home.length))
        if (Qt.platform.os === "windows"
                ? head.toLowerCase() !== slashed(home).toLowerCase()
                : head !== slashed(home))
            return value
        return value.substring(home.length + 1)
    }

    /// `NTFS · 265 GB / 476 GB` → the filled part of the capacity bar.
    function driveParts(detail: string): var {
        const chunks = detail.split(" · ")
        const filesystem = chunks.length > 0 ? chunks[0] : ""
        const capacity = chunks.length > 1 ? chunks[1] : ""
        const sizes = capacity.split(" / ")
        return {
            filesystem: filesystem,
            free: sizes.length > 0 ? sizes[0] : "",
            total: sizes.length > 1 ? sizes[1] : ""
        }
    }

    function sizeBytes(text: string): real {
        // Sidebar models spell binary units as `GiB`, so the optional `i`
        // before the `B` is what makes these figures parse at all.
        const match = /^([\d.]+)\s*([KMGTP]?)i?B$/i.exec(text.trim())
        if (match === null)
            return 0
        const exponent = ["", "K", "M", "G", "T", "P"].indexOf(match[2].toUpperCase())
        return Number(match[1]) * Math.pow(1024, exponent)
    }

    function driveRatio(detail: string): real {
        const parts = root.driveParts(detail)
        const free = root.sizeBytes(parts.free)
        const total = root.sizeBytes(parts.total)
        if (total <= 0)
            return 0
        return Math.max(0, Math.min(1, 1 - free / total))
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    Flickable {
        id: board

        anchors.fill: parent
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        contentWidth: width
        contentHeight: stack.height + 48
        /// Startup split, same contract as the explorer views: the model marks
        /// its publish point in Rust, this is the layout half.
        onContentHeightChanged: if (root.visible && root.model !== null
                                    && root.model.count > 0 && stack.height > 0)
            Startup.mark("qml-first-list")

        Column {
            id: stack

            x: Math.round((board.width - root.contentWidth) / 2)
            y: 24
            width: root.contentWidth
            spacing: root.sectionGap

            /// ── 快速访问 ─────────────────────────────────────────────────
            Column {
                width: parent.width
                spacing: 8
                visible: quickAccessRepeater.count > 0

                Text {
                    text: qsTr("快速访问")
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                }

                Flow {
                    width: parent.width
                    spacing: 8

                    Repeater {
                        id: quickAccessRepeater
                        model: quickAccessModel

                        delegate: Rectangle {
                            id: chip

                            required property int index
                            required property string kind
                            required property string name
                            required property string path
                            required property string icon
                            required property bool isDir
                            readonly property bool hovered: chipHover.containsMouse

                            implicitWidth: chipRow.implicitWidth + 26
                            height: Theme.controlLg
                            radius: chipHover.pressed ? Theme.radiusButtonPress : height / 2
                            color: chipHover.pressed ? Theme.selection
                                : (chipHover.containsMouse ? Theme.hover : Theme.surfaceContainer)
                            border.width: chip.activeFocus ? 2 : Theme.edgeWidth
                            border.color: chip.activeFocus ? Theme.accent : Theme.outlineVariant

                            ToolTip { text: chip.path }

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                            Behavior on radius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }

                            InkRipple {
                                id: chipRipple
                                radius: chip.radius
                            }

                            activeFocusOnTab: chip.visible
                            Accessible.role: Accessible.Button
                            Accessible.name: root.placeLabel(chip.icon) !== ""
                                ? root.placeLabel(chip.icon) : chip.name
                            Accessible.onPressAction: root.openNote(chip.kind, chip.path, chip.isDir)
                            Keys.onReturnPressed: { chipRipple.pulse(); root.openNote(chip.kind, chip.path, chip.isDir) }
                            Keys.onEnterPressed: { chipRipple.pulse(); root.openNote(chip.kind, chip.path, chip.isDir) }
                            Keys.onSpacePressed: { chipRipple.pulse(); root.openNote(chip.kind, chip.path, chip.isDir) }

                            RowLayout {
                                id: chipRow
                                anchors.centerIn: parent
                                spacing: 8

                                Glyph {
                                    Layout.preferredWidth: 15
                                    Layout.preferredHeight: 15
                                    dpr: root.dpr
                                    kind: root.glyphKind(chip.icon)
                                    tint: chipHover.pressed ? Theme.selectionInk : Theme.inkSecondary
                                }

                                Text {
                                    text: root.placeLabel(chip.icon) !== ""
                                        ? root.placeLabel(chip.icon)
                                        : chip.name
                                    color: chipHover.pressed ? Theme.selectionInk : Theme.ink
                                    font.pixelSize: Theme.typeRow
                                    font.weight: chipHover.containsMouse ? Theme.weightStrong : Font.Normal
                                    textFormat: Text.PlainText
                                }
                            }

                            MouseArea {
                                id: chipHover
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onPressed: function (mouse) { chipRipple.burst(mouse.x, mouse.y) }
                                onReleased: chipRipple.release()
                                onCanceled: chipRipple.release()
                                onClicked: root.openNote(chip.kind, chip.path, chip.isDir)
                            }
                        }
                    }
                }
            }

            /// ── 项目 / 最近 / 磁盘 / 标签 ────────────────────────────────
            Repeater {
                id: sectionsRepeater
                model: ["Projects", "Recent", "Drives", "Tags"]

                delegate: OverviewSection {
                    id: section

                    required property string modelData
                    required property int index
                    firstEntry: sectionEntries.count > 0
                        ? sectionEntries.itemAt(0) : null

                    width: stack.width
                    spacing: 6
                    visible: sectionEntries.count > 0

                    SortFilterProxyModel {
                        id: sectionProxy
                        model: root.model
                        filters: [
                            ValueFilter {
                                roleName: "section"
                                value: section.modelData
                            }
                        ]
                    }

                    Text {
                        text: root.sectionLabel(section.modelData)
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                        font.weight: Font.Medium
                        textFormat: Text.PlainText
                    }

                    Repeater {
                        id: sectionEntries
                        model: sectionProxy

                        delegate: ListRow {
                            id: entry

                            required property string kind
                            required property string name
                            required property string path
                            required property string detail
                            required property string icon
                            required property bool isDir
                            required property string branch
                            required property string changeText
                            required property string timeText
                            required property int index

                            width: section.width
                            rowHeight: Theme.rowSpacious
                            contentInset: 8
                            dpr: root.dpr
                            focusable: true
                            keyboardCursor: entry.activeFocus

                            title: entry.name
                            subtitle: entry.kind === "drive"
                                ? root.driveParts(entry.detail).filesystem
                                : (entry.kind === "recent"
                                    ? root.relativePath(entry.path) : "")
                            subtitleInline: entry.kind === "recent"
                            titleMonospace: entry.kind === "recent"
                            iconCategory: entry.isDir ? "folder" : "file"
                            showIcon: entry.kind === "project"
                                || entry.kind === "recent"
                                || entry.kind === "favorite"
                            showLeading: entry.kind === "tag"
                                || entry.kind === "drive"
                            iconEdge: 18
                            meta: entry.kind === "recent"
                                ? root.timeLabel(entry.timeText)
                                : (entry.kind === "tag"
                                    ? root.detailLabel(entry.detail) : "")
                            metaWidth: entry.kind === "recent" ? 84 : 120
                            accessibleName: entry.title
                            accessibleDescription: entry.kind === "recent"
                                ? entry.detail : entry.meta

                            leading: Item {
                                width: 18
                                height: 18
                                visible: entry.kind === "tag"
                                    || entry.kind === "drive"

                                Glyph {
                                    anchors.centerIn: parent
                                    width: 18
                                    height: 18
                                    dpr: root.dpr
                                    kind: root.glyphKind(entry.icon)
                                    tint: Theme.inkSecondary
                                }
                            }

                            /// A project row reads name · branch · changes. The
                            /// branch and the diff count are one sentence, not
                            /// two chips: the row is a destination, not a card.
                            /// Drives end in their free/total figures.
                            trailing: Item {
                                width: entry.kind === "project"
                                    ? projectFacts.implicitWidth
                                    : (entry.kind === "drive" ? 150 : 0)
                                height: 18

                                Text {
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    visible: entry.kind === "drive"
                                    text: {
                                        const parts = root.driveParts(entry.detail)
                                        return parts.total === ""
                                            ? "" : parts.free + " / " + parts.total
                                    }
                                    color: Theme.inkTertiary
                                    font.family: Theme.monoFamily
                                    font.pixelSize: Theme.typeCaption
                                    font.preferShaping: false
                                    textFormat: Text.PlainText
                                    horizontalAlignment: Text.AlignRight
                                }

                                Row {
                                    id: projectFacts
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: 12

                                    Text {
                                        text: entry.branch
                                        visible: entry.branch !== ""
                                        color: Theme.inkSecondary
                                        font.family: Theme.monoFamily
                                        font.pixelSize: Theme.typeCaption
                                        textFormat: Text.PlainText
                                        elide: Text.ElideRight
                                    }

                                    Text {
                                        text: root.changeLabel(entry.changeText)
                                        visible: entry.changeText !== ""
                                        color: Theme.inkTertiary
                                        font.family: Theme.monoFamily
                                        font.pixelSize: Theme.typeCaption
                                        textFormat: Text.PlainText
                                    }
                                }
                            }

                            /// Drives carry a 160 × 3 capacity bar between the
                            /// name and the figures (§11.1).
                            Item {
                                readonly property int barWidth: root.contentWidth < 520 ? 80 : 160
                                width: entry.kind === "drive" ? barWidth : 0
                                height: 22
                                visible: entry.kind === "drive"
                                Layout.alignment: Qt.AlignVCenter

                                Rectangle {
                                    readonly property real ratio: root.driveRatio(entry.detail)
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width
                                    height: 4
                                    radius: height / 2
                                    color: Theme.outlineVariant
                                    Accessible.ignored: true

                                    Rectangle {
                                        width: Math.round(parent.width * parent.ratio)
                                        height: parent.height
                                        radius: height / 2
                                        color: parent.ratio > 0.95 ? Theme.danger
                                            : (parent.ratio > 0.85 ? Theme.warning : Theme.primary)
                                        Accessible.ignored: true
                                    }
                                }
                            }

                            onClicked: root.openNote(entry.kind, entry.path, entry.isDir)
                            onDoubleClicked: root.openNote(entry.kind, entry.path, entry.isDir)
                            onActivated: root.openNote(entry.kind, entry.path, entry.isDir)
                        }
                    }
                }
            }
        }
    }

    /// The board is the page's only scroller; one bar covers it.
    ScrollBar {
        target: board
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: parent.top
        anchors.bottom: parent.bottom
    }
}
