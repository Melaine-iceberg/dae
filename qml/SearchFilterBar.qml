pragma ComponentBehavior: Bound
import QtQuick

// The search field's filter row: how far the query reaches, how strictly it
// matches, and which kinds of file may answer.
//
// Before this file the shell carried two different bars. Content search had
// one — a regex toggle, a case toggle and a free-text glob box — and name
// search had none, so the cheaper and far more common search could not say how
// many rows it had found or narrow them at all. The row below is the one bar
// both modes share, and its content-only controls exist only while a content
// query is running, because that is the only backend that accepts a case flag
// and a file filter. A toggle that silently does nothing is worse than no
// toggle. Which mode is answering is the field's own trailing chip now (§A3),
// so the row does not repeat it.
//
// The type menu itself is not built here. The row knows the categories and
// their glob lists, but a popup has to be anchored in window coordinates, so
// the shell opens its own menu when the chip asks for one.
Item {
    id: root

    /// "name" or "content".
    property string mode: "name"
    property bool caseSensitive: false
    property bool regex: false
    property bool wholeWord: false
    property bool remoteLocation: false
    property bool globBarOpen: false
    property bool replaceBarOpen: false
    property bool hasCustomGlobs: false
    /// One of `typeOptions`' ids.
    property string typeId: "all"
    /// Where the name search looks: `here` (this folder only), `subfolders`
    /// (this folder and everything below it) or `all` (every volume). The
    /// first two are one root with a depth bound; the third is the platform
    /// index plus a walk. `current`/`volumes` are the pre-redesign spellings,
    /// still accepted because a saved search may carry them.
    property string scope: "subfolders"
    /// Whether the platform search index answered on this machine. False makes
    /// "所有位置" a full walk, which the bar says out loud.
    property bool indexAvailable: true
    property bool busy: false
    property bool hasHistory: false
    /// Rows (name mode) or files (content mode) the running query matched.
    property int matchCount: 0
    property string query: ""

    signal caseToggled()
    signal regexToggled()
    signal wholeWordToggled()
    signal globBarToggled()
    signal replaceBarToggled()
    /// The chip's own rectangle, in window coordinates.
    signal typeMenuRequested(real x, real y, real w, real h)
    signal scopeRequested(string scope)
    /// The field's history chip was pressed; the shell owns the popup.
    signal historyRequested(real x, real y, real w, real h)
    /// The live query should be stored under a name. The shell owns the prompt
    /// and the preference write.
    signal saveRequested()
    /// The name search's kind/date/size chips are the listing's own filter
    /// menu: one vocabulary and one popup, opened from here.
    signal filtersRequested(real x, real y, real w, real h)

    /// The categories a content query may be narrowed to. Each glob list is
    /// what the backend's file filter already accepts (`"*.ts, .rs"`), so this
    /// introduces no new filter dimension — only a shorter way to type one.
    readonly property var typeOptions: [
        { id: "all", glyph: "search", label: qsTr("全部类型"), glob: "" },
        { id: "doc", glyph: "text", label: qsTr("文档"),
          glob: "*.txt, *.md, *.pdf, *.doc, *.docx, *.rtf, *.csv" },
        { id: "image", glyph: "image", label: qsTr("图片"),
          glob: "*.png, *.jpg, *.jpeg, *.gif, *.webp, *.svg, *.bmp, *.heic, *.avif" },
        { id: "code", glyph: "code", label: qsTr("代码"),
          glob: "*.rs, *.ts, *.tsx, *.js, *.jsx, *.py, *.go, *.c, *.h, *.cc, *.cpp, *.hpp, *.java, *.kt, *.rb, *.php, *.swift, *.sh, *.lua, *.json, *.toml, *.yaml, *.yml, *.xml, *.html, *.css, *.scss, *.sql, *.qml" },
        { id: "archive", glyph: "archive", label: qsTr("压缩包"),
          glob: "*.zip, *.tar, *.gz, *.tgz, *.bz2, *.xz, *.7z, *.rar" },
        { id: "media", glyph: "media", label: qsTr("媒体"),
          glob: "*.mp3, *.flac, *.wav, *.m4a, *.ogg, *.mp4, *.mkv, *.mov, *.avi, *.webm" }
    ]

    /// True while the content-only controls have something to act on.
    readonly property bool contentMode: root.mode === "content"

    function optionAt(id: string): var {
        for (let index = 0; index < root.typeOptions.length; index += 1) {
            if (root.typeOptions[index].id === id)
                return root.typeOptions[index]
        }
        return root.typeOptions[0]
    }

    function typeLabel(id: string): string {
        return root.optionAt(id).label
    }

    function typeGlob(id: string): string {
        return root.optionAt(id).glob
    }

    /// Keeps a keyboard-focused chip inside the horizontally scrolling filter
    /// strip. The row is wider than the pane on small windows, and a focused
    /// control that is scrolled out of view is a control nobody can see.
    function revealChip(item: Item): void {
        if (item === null || item === undefined || item.width <= 0)
            return
        const left = item.x
        const right = left + item.width
        if (left < filterFlick.contentX)
            filterFlick.contentX = left
        else if (right > filterFlick.contentX + filterFlick.width)
            filterFlick.contentX = right - filterFlick.width
    }

    function openTypeMenu(): void {
        const point = typeChip.mapToItem(null, 0, 0)
        root.typeMenuRequested(point.x, point.y, typeChip.width, typeChip.height)
    }

    implicitWidth: row.implicitWidth + 140
    implicitHeight: Theme.controlLg

    Rectangle {
        anchors.fill: parent
        color: Theme.canvas
    }

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.ruleWidth(Screen.devicePixelRatio)
        color: Theme.hairline
    }

    /// The one chip (`M3Chip.qml`), plus the one behaviour this row owns: a
    /// keyboard-focused chip scrolls itself into the strip, which is wider
    /// than the pane on a small window.
    component Chip: M3Chip {
        id: chip

        onActiveFocusChanged: {
            if (activeFocus)
                root.revealChip(chip)
        }
    }

    Flickable {
        id: filterFlick
        anchors.left: parent.left
        anchors.leftMargin: 8
        anchors.right: summaryRow.left
        anchors.rightMargin: 8
        anchors.verticalCenter: parent.verticalCenter
        height: Theme.controlMd
        contentWidth: row.width
        contentHeight: height
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.HorizontalFlick

        Row {
            id: row
            width: implicitWidth
            height: filterFlick.height
            spacing: 6

        /// Scope selector: the three mutually exclusive places a name search
        /// can look (§10.7), grouped as a Material 2026 Connected Button Group
        /// so exclusive scope reads distinctly from additive filter chips.
        ButtonGroup {
            id: scopeGroup
            visible: root.mode === "name"
            segmentHeight: Theme.controlMd
            labelPad: 10
            currentId: {
                if (root.scope === "here")
                    return "here"
                if (root.scope === "all" || root.scope === "volumes")
                    return "all"
                return "subfolders"
            }
            model: root.remoteLocation
                ? [
                    { id: "here", label: qsTr("此文件夹") },
                    { id: "subfolders", label: qsTr("子文件夹") }
                ]
                : [
                    { id: "here", label: qsTr("此文件夹") },
                    { id: "subfolders", label: qsTr("子文件夹") },
                    { id: "all", label: qsTr("所有位置") }
                ]
            onSelected: function (id) { root.scopeRequested(id) }
        }

        Chip {
            id: filterChip
            label: qsTr("筛选")
            glyph: "filter"
            trailingGlyph: "chevronDown"
            visible: root.mode === "name"
            onClicked: {
                const point = filterChip.mapToItem(null, 0, 0)
                root.filtersRequested(point.x, point.y, filterChip.width, filterChip.height)
            }
        }

        /// The history lives in a menu rather than a popup under the field:
        /// the nav bar clips its children, and a list drawn outside it would
        /// be cut off at the first row.
        Chip {
            id: historyChip
            label: qsTr("历史")
            glyph: "clock"
            trailingGlyph: "chevronDown"
            visible: root.mode === "name" && root.hasHistory
            onClicked: {
                const point = historyChip.mapToItem(null, 0, 0)
                root.historyRequested(point.x, point.y, historyChip.width, historyChip.height)
            }
        }

        /// Saving the live query: one chip, one prompt. It only exists while
        /// there is a query to save, because an empty search has no meaning to
        /// restore.
        Chip {
            label: qsTr("保存")
            glyph: "star"
            visible: root.query.length > 0
            onClicked: root.saveRequested()
        }

        Chip {
            square: true
            visible: root.contentMode
            label: ".*"
            tip: qsTr("使用正则表达式")
            active: root.regex
            checkWhenActive: false
            onClicked: root.regexToggled()
        }

        Chip {
            square: true
            visible: root.contentMode
            label: "Aa"
            tip: qsTr("区分大小写")
            active: root.caseSensitive
            checkWhenActive: false
            onClicked: root.caseToggled()
        }

        Chip {
            square: true
            visible: root.contentMode
            label: "W"
            tip: qsTr("全词匹配")
            active: root.wholeWord
            checkWhenActive: false
            onClicked: root.wholeWordToggled()
        }

        Chip {
            visible: root.contentMode
            glyph: "filter"
            label: qsTr("路径筛选")
            tip: qsTr("自定义包含 / 排除通配符")
            active: root.globBarOpen || root.hasCustomGlobs
            checkWhenActive: false
            onClicked: root.globBarToggled()
        }

        Chip {
            visible: root.contentMode
            glyph: "edit"
            label: qsTr("替换")
            tip: qsTr("跨文件查找与替换预览")
            active: root.replaceBarOpen
            checkWhenActive: false
            onClicked: root.replaceBarToggled()
        }

        /// The type menu opens from a chip rather than a toggle, so it keeps
        /// its file mark and says where it leads with a trailing chevron.
        M3Chip {
            id: typeChip

            visible: root.contentMode
            readonly property bool filtered: root.typeId !== "all"
            glyph: "file"
            trailingGlyph: "chevronDown"
            label: root.typeLabel(root.typeId)
            tip: qsTr("按类型筛选：%1").arg(root.typeLabel(root.typeId))
            active: typeChip.filtered
            onClicked: root.openTypeMenu()
            onActiveFocusChanged: {
                if (activeFocus)
                    root.revealChip(typeChip)
            }
            onVisibleChanged: {
                if (!visible && activeFocus)
                    focus = false
            }
        }
        }

        WheelHandler {
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            onWheel: function (event) {
                const step = event.pixelDelta.x !== 0
                    ? event.pixelDelta.x
                    : (event.angleDelta.x !== 0 ? event.angleDelta.x : event.angleDelta.y)
                filterFlick.contentX = Math.max(0,
                    Math.min(filterFlick.contentWidth - filterFlick.width,
                             filterFlick.contentX - step))
            }
        }
    }

    /// §10.7: "所有位置" without a platform index is a recursive walk of every
    /// mounted volume. Saying so before the wait is the difference between a
    /// slow search and an apparently broken one.
    readonly property bool slowScope: root.mode === "name"
        && (root.scope === "all" || root.scope === "volumes")
        && !root.indexAvailable

    Row {
        id: summaryRow
        width: implicitWidth
        anchors.right: parent.right
        anchors.rightMargin: 12
        anchors.verticalCenter: parent.verticalCenter
        spacing: 12

        Text {
            id: syntaxHint

            anchors.verticalCenter: parent.verticalCenter
            visible: !root.contentMode && !root.slowScope && root.width >= 760
            text: qsTr("语法：*.rs · ext:pdf;docx · size:>50mb · dm:7d · -排除 · a|b")
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Text {
            id: slowHint

            anchors.verticalCenter: parent.verticalCenter
            visible: root.slowScope && root.width >= 920
            text: qsTr("索引不可用 · 逐个遍历，可能较慢")
            color: Theme.warning
            font.pixelSize: Theme.typeMicro
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Text {
            id: countText

            anchors.verticalCenter: parent.verticalCenter
            visible: root.width >= 520 || root.busy
            text: {
                if (root.busy)
                    return qsTr("搜索中…")
                if (root.query.length === 0 && root.typeId === "all")
                    return root.contentMode ? qsTr("输入以搜索文件内容")
                                           : qsTr("输入以筛选名称")
                return qsTr("%n 项匹配", "", root.matchCount)
            }
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
    }
}
