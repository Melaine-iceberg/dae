pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import dae.m3 1.0
import "Localize.js" as Localize
import "Shortcut.js" as ShortcutJS

// The explorer listing. Three presentations over one model: the detail list,
// the card grid and Miller columns. Only the list has a header; the other two
// describe the same rows with their own geometry. Selection lives on the tab
// object so it survives a tab switch, a view change and a torn-off tab.
Item {
    id: root

    property Tab tab: null
    /// Action id -> canonical binding, supplied by the shell from
    /// `settings.toml`. The keys below consult it instead of hardcoding
    /// modifiers; an empty value means the action is deliberately unbound.
    property var shortcutMap: ({})
    /// Set while a filename search is showing. The same delegate and selection
    /// code then work for search rows, which expose the listing's roles plus
    /// `relativePath`. Search always uses the list: sorting and drilling are
    /// listing operations, not result operations.
    property SearchModel searchModel: null
    /// The query and mode behind `searchModel`, supplied by the shell. The
    /// empty state names the query and offers a content search when the name
    /// search found nothing.
    property string searchQuery: ""
    property string searchMode: "name"

    readonly property var model: searchModel !== null ? searchModel
        : (tab !== null ? tab.listing : null)
    /// The tab is browsing a network backend, so local-only actions (OS open,
    /// recycle bin, thumbnail extraction) are routed through the window.
    readonly property bool writableArchive: tab !== null && tab.listing !== null
        && tab.listing.writableArchive
    readonly property bool treeActive: ExplorerPrefs.treeInList
        && viewMode === "list" && searchModel === null
    readonly property bool remote: tab !== null
        && (tab.listing.remote
            || /^(smb|sftp|ftp|webdav|webdavs|cloud):\/\//i.test(tab.listing.path))
    readonly property string viewMode: searchModel !== null ? "list" : ExplorerPrefs.viewMode
    /// Optional P6 GPU path: selected row plates are painted by one
    /// `dae.m3` scene-graph node behind the delegates; the QML `rowMask`
    /// remains for hover, drag, flash, focus and comparison states. Off by
    /// default (`ExplorerPrefs.gpuRowLayer`); the QML plate is the fallback.
    readonly property bool gpuRowLayer: ExplorerPrefs.gpuRowLayer
    readonly property string density: ExplorerPrefs.density
    /// Three steps on the 2 px grid. The header takes its paired value below
    /// so a row and the header above it cannot disagree by a half pixel while
    /// scrolling.
    readonly property int rowHeight: density === "compact" ? Theme.rowCompact
        : density === "spacious" ? Theme.rowSpacious : Theme.rowDefault
    /// The header is the row's paired step, the way the prototype pairs them:
    /// 28 / 32 / 36. A header that kept its own height would drift a pixel off
    /// the rows every time the density changed.
    readonly property int headerHeight: density === "compact" ? 28
        : density === "spacious" ? 36 : 32
    readonly property bool listHeaderVisible: viewMode === "list" && searchModel === null
    readonly property var customColumnDefs: {
        const rev = Extensions.revision
        void rev
        try {
            const parsed = JSON.parse(Extensions.columnsJson || "[]")
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }
    readonly property var shownCustomColumns: {
        if (root.customColumnDefs.length === 0 || root.searchModel !== null)
            return []
        const configured = (ExplorerPrefs.columns || "").split(",")
        const out = []
        for (let i = 0; i < root.customColumnDefs.length; i += 1) {
            const col = root.customColumnDefs[i]
            if (col && configured.indexOf(col.id) >= 0) {
                out.push({
                    id: String(col.id),
                    label: String(col.label || col.id),
                    width: Number(col.defaultWidth || 120),
                    defaultWidth: Number(col.defaultWidth || 120),
                    align: String(col.align || "left")
                })
            }
        }
        return out
    }
    readonly property var activeCustomColumnIds: {
        const out = []
        for (let i = 0; i < root.shownCustomColumns.length; i += 1)
            out.push(root.shownCustomColumns[i].id)
        return out
    }
    readonly property int detailsWidth: {
        let used = 0
        for (let index = 0; index < shownColumns.length; index += 1)
            used += effectiveColumnWidth(shownColumns[index])
        for (let index = 0; index < shownCustomColumns.length; index += 1)
            used += Number(shownCustomColumns[index].width || 120)
        return used
    }
    /// Maximum readable measure for the Name column (`Theme.listNameMaxWidth`)
    /// so desktop and fullscreen windows keep Size, Type, Modified, Created
    /// and Tags tightly grouped beside filenames (matching Explorer). Header
    /// background fills span the pane (`contentWidth`), while rows, hover
    /// plates, selection blocks and the marquee band stop at `tableWidth`.
    readonly property int nameMaxWidth: Theme.listNameMaxWidth
    /// How much of the pane the name column actually gets at this width.
    readonly property int nameColumnWidth: Math.max(0,
        Math.min(root.nameMaxWidth, width - 16 - detailsWidth - 8 - 16))
    /// Total painted span of the columns (capped by `nameMaxWidth` + details).
    readonly property int tableWidth: Math.min(width,
        16 + root.nameColumnWidth + 8 + detailsWidth + 16)
    /// Where the details block starts, measured from the pane's left edge.
    readonly property int detailsLeft: 16 + root.nameColumnWidth + 8
    /// The air between two details columns. Values stay on their column's
    /// right rule and the gutter keeps that rule from touching the next
    /// column's text, which is what the four columns packed at zero read as.
    readonly property int columnGutter: 14
    /// Rows, hover, section rules and the sticky header all use the pane's
    /// width; only the painted table is capped.
    readonly property int contentWidth: width
    /// The details columns as stored in preferences, padded to a stable length
    /// for positional widths.
    readonly property list<string> columnIds: ["type", "size", "modified", "created", "tags"]
    /// Display order (§7.1.2): size, type, modified, created, tags. Widths stay
    /// keyed by `columnIds`, so an existing preference keeps its meaning.
    readonly property list<string> columnOrder: ["size", "type", "modified", "created", "tags"]
    /// When the pane narrows, columns retreat in this order (§7.1.2): path
    /// (search only), created, tags, type, modified, size. The name column is
    /// the last thing standing.
    readonly property list<string> columnRetreat: ["created", "tags", "type", "modified", "size"]
    readonly property list<string> visibleColumns: {
        const configured = (ExplorerPrefs.columns || "").split(",")
        const out = []
        for (let index = 0; index < root.columnOrder.length; index += 1) {
            const id = root.columnOrder[index]
            if (configured.indexOf(id) >= 0)
                out.push(id)
        }
        return out
    }
    /// The name column keeps this much room (§7.1.2). Without the floor, a
    /// narrow pane squeezes the one column the table exists for into zero.
    readonly property int nameMinWidth: 260
    readonly property list<string> shownColumns: {
        const list = []
        for (let index = 0; index < visibleColumns.length; index += 1)
            list.push(visibleColumns[index])
        while (list.length > 0) {
            let used = 0
            for (let index = 0; index < list.length; index += 1)
                used += root.effectiveColumnWidth(list[index])
            if (root.width - 16 - 50 - used >= root.nameMinWidth)
                break
            for (let index = 0; index < root.columnRetreat.length; index += 1) {
                const drop = list.indexOf(root.columnRetreat[index])
                if (drop >= 0) {
                    list.splice(drop, 1)
                    break
                }
            }
        }
        return list
    }
    readonly property list<int> parsedColumnWidths: {
        const parts = (ExplorerPrefs.columnWidths || "").split(",")
        const widths = []
        for (let i = 0; i < root.columnIds.length; i += 1) {
            const parsed = parseInt(parts[i])
            widths.push(isNaN(parsed) ? 100 : parsed)
        }
        return widths
    }
    function columnWidthAt(index: int): int {
        if (index < 0 || index >= root.parsedColumnWidths.length)
            return 100
        return root.parsedColumnWidths[index]
    }
    function columnWidth(id: string): int {
        return root.columnWidthAt(root.columnIds.indexOf(id))
    }
    /// A resize drag updates the painted width here and only writes the
    /// preference on release: a document write per pointer move is a write per
    /// pixel, and the preference file is not a render target.
    property var columnOverrides: ({})
    function effectiveColumnWidth(id: string): int {
        const live = root.columnOverrides[id]
        return live === undefined ? root.columnWidth(id) : live
    }
    function columnVisible(id: string): bool {
        return root.shownColumns.indexOf(id) >= 0
    }
    readonly property bool showSizeCol: shownColumns.indexOf("size") >= 0
    readonly property bool showTypeCol: shownColumns.indexOf("type") >= 0
    readonly property bool showModifiedCol: shownColumns.indexOf("modified") >= 0
    readonly property bool showCreatedCol: shownColumns.indexOf("created") >= 0
    readonly property bool showTagsCol: shownColumns.indexOf("tags") >= 0
    readonly property int sizeColWidth: effectiveColumnWidth("size")
    readonly property int typeColWidth: effectiveColumnWidth("type")
    readonly property int modifiedColWidth: effectiveColumnWidth("modified")
    readonly property int createdColWidth: effectiveColumnWidth("created")
    readonly property int tagsColWidth: effectiveColumnWidth("tags")
    function setColumnWidth(id: string, width: real, live: bool): void {
        const index = root.columnIds.indexOf(id)
        if (index < 0)
            return
        const clamped = Math.round(Math.max(60, Math.min(420, width)))
        if (live === true) {
            const overrides = {}
            for (const key in root.columnOverrides)
                overrides[key] = root.columnOverrides[key]
            overrides[id] = clamped
            root.columnOverrides = overrides
            return
        }
        const parts = (ExplorerPrefs.columnWidths || "").split(",")
        while (parts.length < root.columnIds.length)
            parts.push("100")
        parts[index] = String(clamped)
        root.columnOverrides = ({})
        ExplorerPrefs.setString("columnWidths", parts.join(","))
    }
    function toggleColumn(id: string): void {
        const parts = (ExplorerPrefs.columns || "").split(",")
        const configured = []
        for (let index = 0; index < parts.length; index += 1) {
            if (parts[index].length > 0)
                configured.push(parts[index])
        }
        const index = configured.indexOf(id)
        if (index >= 0)
            configured.splice(index, 1)
        else
            configured.push(id)
        ExplorerPrefs.setString("columns", configured.join(","))
    }
    /// Double-click on a divider sizes the column to its heading plus the
    /// widest sample it can paint — not to the longest visible value, which
    /// would reflow the table every time a large file scrolled past.
    TextMetrics {
        id: columnAutoFitMetrics
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeCaption
    }
    function autoFitColumn(id: string): void {
        const samples = {
            "type": qsTr("PowerPoint 演示文稿"),
            "size": "888.8 MiB",
            "modified": qsTr("周三 14:32"),
            "created": qsTr("周三 14:32"),
            "tags": qsTr("工作, 重要")
        }
        const label = root.columnLabel(id) + "  "
        const sample = label.length > (samples[id] || "").length ? label : samples[id]
        columnAutoFitMetrics.text = sample || ""
        root.setColumnWidth(id, Math.ceil(columnAutoFitMetrics.advanceWidth) + 28, false)
    }
    function columnLabel(id: string): string {
        switch (id) {
        case "type": return qsTr("类型")
        case "size": return qsTr("大小")
        case "modified": return qsTr("修改时间")
        case "created": return qsTr("创建时间")
        case "tags": return qsTr("标签")
        default:
            for (let i = 0; i < root.customColumnDefs.length; i += 1) {
                if (root.customColumnDefs[i].id === id)
                    return String(root.customColumnDefs[i].label || id)
            }
            return id
        }
    }
    /// Section headers are a rendering of the model's `groupLabel`, translated
    /// here so the Rust side keeps language-neutral keys.
    ///
    /// §7.2: a name search marks the matched run with a 12 % accent wash
    /// behind the glyphs, not by recolouring them — the text keeps its ink so
    /// the name stays the row's strongest mark.
    readonly property string highlightNeedle: {
        if (root.searchModel === null)
            return ""
        const tokens = root.searchQuery.trim().split(/[\s|()]+/)
        for (let i = 0; i < tokens.length; i += 1) {
            const tok = tokens[i]
            if (!tok || tok === "OR" || tok.startsWith("-"))
                continue
            if (/^(ext|size|dm|modified|tag)[：:]/i.test(tok))
                continue
            const stripped = tok.replace(/^["']|["']$/g, "").replace(/[*?]/g, "")
            if (stripped !== "")
                return stripped
        }
        return ""
    }

    property real dpr: Screen.devicePixelRatio
    readonly property list<string> emptyList: []
    readonly property int rowGlyphPixelEdge: Math.max(12, Math.ceil(18 * root.dpr))
    /// One device pixel of overlap between adjacent selected rows. At 125 %
    /// and 175 % a 32 dp row is 40 / 56 px, but the row origin can land on a
    /// half pixel; two abutting masks then snap independently and leave a
    /// 1 px blended seam. Extending each selected mask by one device pixel
    /// under its selected neighbour hides that seam without changing the
    /// block's outer margin or rounded corners.
    readonly property real selectionBleed: 1 / Math.max(1, root.dpr)
    readonly property string rowFolderInkHex: Theme.folderOutline.toString().slice(-6)
    readonly property string rowFileInkHex: Theme.inkTertiary.toString().slice(-6)
    /// Memo tables filled from inside bindings (`extensionAdvance`,
    /// `rowFileGlyphUrl`, `relativeTime`). The container is created once and
    /// only ever mutated in place, never reassigned. A notifying `property`
    /// written from a binding that also reads it invalidates every dependent
    /// binding, and the glyph cache key used to carry the ink, which differs
    /// between folder and file rows: in a listing holding both, the two kinds
    /// of row flipped the key back and forth forever, each flip a "Binding
    /// loop detected" warning on stderr (over a million in one session) and
    /// the GUI thread stalled on the synchronous `WriteFile`.
    readonly property var _memo: ({})

    function extensionAdvance(extensionText: string): real {
        if (extensionText === "")
            return 0
        const family = Theme.uiFamily
        const size = Theme.typeCaption
        const memo = root._memo
        const key = family + "|" + size
        if (memo.extKey !== key) {
            memo.extKey = key
            memo.ext = ({})
        }
        let cached = memo.ext[extensionText]
        if (cached === undefined) {
            cached = Shell.measureAdvance(extensionText, size, Font.Normal, family)
            memo.ext[extensionText] = cached
        }
        return cached
    }

    function rowFileGlyphUrl(category: string, isDir: bool): string {
        const fam = category
        const size = root.rowGlyphPixelEdge
        const ink = isDir ? root.rowFolderInkHex : root.rowFileInkHex
        const memo = root._memo
        const key = (Theme.dark ? "1" : "0") + "|" + size
        if (memo.glyphKey !== key) {
            memo.glyphKey = key
            memo.glyphUrls = ({})
        }
        const cacheKey = (isDir ? "d:" : "f:") + ink + "|" + fam
        let url = memo.glyphUrls[cacheKey]
        if (url === undefined) {
            const fc = Theme.fileColor(fam).toString().slice(-6)
            url = "image://fileglyph/" + fam + "?size=" + size + "&ink=" + ink + "&fc=" + fc
            memo.glyphUrls[cacheKey] = url
        }
        return url
    }

    function escapeMarkup(text: string): string {
        return String(text)
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;")
    }

    readonly property string accentWashCssValue: {
        const color = Theme.accentSoft
        return "rgba(" + Math.round(color.r * 255) + ","
            + Math.round(color.g * 255) + ","
            + Math.round(color.b * 255) + "," + color.a.toFixed(3) + ")"
    }
    function accentWashCss(): string {
        return root.accentWashCssValue
    }

    /// `text` with every case-insensitive occurrence of the query wrapped in a
    /// background span. Empty needle returns the plain text, escaped.
    function highlighted(text: string): string {
        const needle = root.highlightNeedle
        const plain = String(text)
        if (needle === "")
            return root.escapeMarkup(plain)
        const haystack = plain.toLowerCase()
        const lower = needle.toLowerCase()
        let out = ""
        let cursor = 0
        while (cursor < plain.length) {
            const at = haystack.indexOf(lower, cursor)
            if (at < 0)
                break
            out += root.escapeMarkup(plain.substring(cursor, at))
            out += "<span style=\"background-color:" + root.accentWashCss() + "\">"
                + root.escapeMarkup(plain.substring(at, at + needle.length))
                + "</span>"
            cursor = at + needle.length
        }
        out += root.escapeMarkup(plain.substring(cursor))
        return out
    }

    function groupLabelText(label: string): string {
        // A search result's section is its relative directory, so no bucket
        // vocabulary applies; the root's own hits are the empty label.
        if (root.searchModel !== null)
            return label === "" ? qsTr("此文件夹") : label
        if (label === "")
            return qsTr("无标签")
        const key = ExplorerPrefs.groupKey
        if (key === "type") {
            const names = {
                "folder": qsTr("文件夹"), "link": qsTr("链接"),
                "image": qsTr("图片"), "video": qsTr("视频"),
                "audio": qsTr("音频"), "document": qsTr("文档"),
                "spreadsheet": qsTr("电子表格"), "presentation": qsTr("演示文稿"),
                "pdf": qsTr("PDF"), "text": qsTr("文本"), "code": qsTr("代码"),
                "archive": qsTr("压缩包"), "font": qsTr("字体"),
                "executable": qsTr("程序"), "other": qsTr("其他"),
                "file": qsTr("文件")
            }
            return names[label] || label
        }
        if (key === "modified")
            return label + qsTr(" 修改")
        if (key === "created")
            return label + qsTr(" 创建")
        return label
    }

    /// Section sizes, keyed by the model's raw group label. The one pass that
    /// fills `familyCounts` also fills this, so a header prints its own count
    /// without QML walking a 120k-row model. The search model publishes the
    /// same shape, grouped by result directory (§10.7).
    readonly property var groupCountMap: {
        if (root.model === null || root.model.groupCounts === undefined)
            return ({})
        let entries = []
        try {
            entries = JSON.parse(root.model.groupCounts)
        } catch (error) {
            return ({})
        }
        const map = ({})
        for (let index = 0; index < entries.length; index += 1)
            map[entries[index].label] = entries[index].count
        return map
    }
    /// §7.4: a lone section has nothing to announce, so its header is not
    /// painted at all. While a listing streams in the counts are not published
    /// yet; the headers stay visible until the finish can decide. A search
    /// result list is always sectioned by directory (§10.7), independent of
    /// the listing's own grouping preference.
    readonly property bool showSectionHeaders: root.searchModel !== null
        ? Object.keys(root.groupCountMap).length > 1
        : (ExplorerPrefs.groupKey !== ""
            && (Object.keys(root.groupCountMap).length > 1
                || (root.model !== null && !root.model.finished)))
    /// §A3: a search result list is sectioned by directory, and the group
    /// boundary is an 8 dp gap rather than a full-width rule — every row
    /// already carries its own edge, and a rule across each group reads as
    /// noise. A grouped listing keeps its rule.
    readonly property int sectionGap: root.searchModel !== null ? Theme.space100 : 0
    readonly property int sectionHeaderHeight: 30 + root.sectionGap
    /// The label the pinned header shows. It follows the first row under the
    /// column header, so a new section replaces the old label as it arrives.
    property string stickyGroupLabel: ""
    function updateStickyGroup(): void {
        if (!root.showSectionHeaders || root.viewMode !== "list"
                || root.model === null) {
            root.stickyGroupLabel = ""
            return
        }
        let row = list.indexAt(4, list.contentY + 2)
        // At the exact top of a section `indexAt` can land on the section
        // header itself; the first row below it belongs to the same section.
        if (row < 0)
            row = list.indexAt(4, list.contentY + root.sectionHeaderHeight)
        root.stickyGroupLabel = row >= 0 && root.model.groupLabelAt !== undefined
            ? root.model.groupLabelAt(row) : ""
    }
    onShowSectionHeadersChanged: Qt.callLater(root.updateStickyGroup)
    readonly property var cachedLocale: {
        const tag = Appearance.language
        if (!tag || tag === "system")
            return Qt.locale()
        const map = {
            "zh-CN": "zh_CN",
            "zh-TW": "zh_TW",
            "en": "en_US",
            "ja": "ja_JP",
            "ko": "ko_KR",
            "fr": "fr_FR",
            "de": "de_DE",
            "es": "es_ES",
            "ru": "ru_RU"
        }
        return Qt.locale(map[tag] !== undefined ? map[tag] : tag.replace("-", "_"))
    }

    /// The relative stamp the modified and created columns print (§7.1.4):
    /// today's time, "yesterday", a weekday inside seven days, then the
    /// localised short date. Computed from the raw epoch stamp in the user's
    /// time zone rather than from the model's UTC text, so "today" means the
    /// user's today. The day start and the label table live in `_memo` (see
    /// above): a rollover at midnight must not re-run every row's text.
    function relativeTime(milliseconds: double): string {
        if (!milliseconds || milliseconds <= 0)
            return "—"
        if (ExplorerPrefs.timestampFormat === "absolute")
            return root.fullTimestamp(milliseconds)
        const nowMs = Date.now()
        const memo = root._memo
        if (memo.dayStart === undefined || nowMs - memo.dayStart >= 86400000
                || nowMs < memo.dayStart) {
            const now = new Date(nowMs)
            memo.dayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
        }
        const then = new Date(milliseconds)
        const localTimeOfDay = ((then.getHours() * 60 + then.getMinutes()) * 60
            + then.getSeconds()) * 1000 + then.getMilliseconds()
        const startOfThen = milliseconds - localTimeOfDay
        const days = Math.round((memo.dayStart - startOfThen) / 86400000)
        if (days >= 0 && days < 7) {
            const hours = then.getHours()
            const mins = then.getMinutes()
            const time = (hours < 10 ? "0" : "") + hours + ":" + (mins < 10 ? "0" : "") + mins
            if (days === 0)
                return time
            if (days === 1)
                return qsTr("昨天 %1").arg(time)
            return then.toLocaleDateString(root.cachedLocale, "ddd") + " " + time
        }
        const loc = root.cachedLocale
        const locName = loc.name
        if (memo.dateLocale !== locName) {
            memo.dateLocale = locName
            memo.dateLabels = ({})
            memo.dateLabelCount = 0
        }
        const dayKey = then.getFullYear() * 512 + then.getMonth() * 32 + then.getDate()
        let label = memo.dateLabels[dayKey]
        if (label === undefined) {
            label = then.toLocaleDateString(loc)
            if (memo.dateLabelCount >= 256) {
                memo.dateLabels = ({})
                memo.dateLabelCount = 0
            }
            memo.dateLabels[dayKey] = label
            memo.dateLabelCount += 1
        }
        return label
    }
    /// The tooltip: the full local stamp, which is what a relative label hides.
    function fullTimestamp(milliseconds: double): string {
        if (!milliseconds || milliseconds <= 0)
            return "—"
        return Qt.formatDateTime(new Date(milliseconds), "yyyy-MM-dd HH:mm")
    }
    /// The filename's middle elision (§7.1.3): front 8 characters, an ellipsis,
    /// then the last 6 characters, which keeps the extension. A longer
    /// extension widens the tail so it is never cut; a stem shorter than the
    /// rule's 14 characters falls back to eliding the whole string, because
    /// keeping two fragments at that length reads worse than one.
    function middleElide(name: string, stem: string, extensionSuffix: string): string {
        const tailLength = Math.max(6, extensionSuffix.length)
        return stem.substring(0, 8) + "…" + name.substring(Math.max(0, name.length - tailLength))
    }
    /// The name without its extension, for the "show extensions" preference.
    /// The model still reports the full name, so sorting, search and rename
    /// are unaffected.
    function displayName(name: string, extension: string): string {
        if (ExplorerPrefs.showExtensions || extension === "")
            return name
        const suffix = "." + extension
        return name.endsWith(suffix)
            ? name.substring(0, name.length - suffix.length) : name
    }
    /// The printed heading is gone (§6.7.1): the shell's path is the heading,
    /// and the count lives in the status bar. Only the table remains.
    readonly property int listingTop: listHeaderVisible ? headerHeight : 0
    readonly property color contentColor: Theme.content
    readonly property color textColor: Theme.ink
    readonly property color hairline: Theme.hairline

    /// What the empty state says (§10.8). A listing status of "N items" is
    /// the model's success message; anything else that arrives with zero rows
    /// is an error worth showing instead of pretending the folder is empty.
    readonly property bool emptyVisible: model !== null && model.finished
        && model.loaded === 0
    readonly property bool emptyIsSearch: searchModel !== null
    /// Zero rows because the listing's name/kind/date/size chips hid them —
    /// not because the directory has nothing in it. The empty state must not
    /// tell the user the folder is empty, and must offer the way back.
    readonly property bool emptyIsFiltered: emptyVisible && searchModel === null
        && model !== null && (model.entryFiltersActive || model.instantFilter !== "") && !emptyIsError
    readonly property bool emptyIsError: {
        if (!emptyVisible || model === null || model.status === "")
            return false
        if (emptyIsSearch && model.status === "No matches")
            return false
        return !/^\d+ items?$/.test(model.status)
    }
    readonly property bool emptyIsMissing: emptyIsError
        && /not found|no longer exists|does not exist|cannot find|找不到|不存在/i.test(model.status)
    readonly property bool emptyIsPermission: emptyIsError
        && /denied|permission|access is denied|operation not permitted|权限|拒绝/i.test(model.status)
    readonly property bool emptyIsNetwork: emptyIsError
        && /connect|network|server|timed out|unreachable|连接|网络/i.test(model.status)
    readonly property string emptyTitle: {
        if (emptyIsError) {
            if (emptyIsMissing)
                return qsTr("这个位置已不存在")
            return emptyIsSearch ? qsTr("无法完成搜索") : qsTr("无法读取这个文件夹")
        }
        if (emptyIsSearch) {
            return root.searchQuery !== ""
                ? qsTr("没有匹配“%1”的文件").arg(root.searchQuery)
                : qsTr("没有匹配项")
        }
        if (emptyIsFiltered)
            return qsTr("没有匹配项")
        return qsTr("这个文件夹是空的")
    }
    readonly property string emptyHint: emptyIsError
        ? Localize.message(model.status)
        : emptyIsFiltered ? qsTr("当前筛选隐藏了这个文件夹里的所有项目。") : ""
    readonly property string emptyPrimaryLabel: {
        if (emptyIsSearch)
            return root.emptyIsError || root.searchMode === "content"
                ? qsTr("清除筛选") : qsTr("在此文件夹中搜索内容")
        if (emptyIsFiltered)
            return qsTr("清除筛选")
        if (emptyIsError)
            return root.emptyIsMissing ? qsTr("返回到上一级")
                : (root.emptyIsPermission && !root.remote)
                    ? qsTr("以管理员身份重试")
                    : root.emptyIsNetwork ? qsTr("重新连接") : qsTr("重试")
        return remote ? "" : qsTr("新建文件夹")
    }
    readonly property string emptySecondaryLabel: {
        if (emptyIsSearch)
            return root.emptyIsError || root.searchMode === "content"
                ? "" : qsTr("清除筛选")
        if (emptyIsFiltered)
            return ""
        if (emptyIsError)
            return root.emptyIsMissing ? "" : qsTr("复制错误详情")
        return !remote && (Workspace.clipboardMode !== "" || Workspace.clipboardPastable)
            ? qsTr("粘贴") : ""
    }

    /// A load gets a 2 dp indeterminate line only if it outlives one glance
    /// (§10.8); a quick directory must not flash a progress bar.
    readonly property bool listingLoading: model !== null && !model.finished
    property bool loadingLineVisible: false
    Timer {
        id: loadingDelay
        interval: 300
        repeat: false
        running: root.listingLoading
        onRunningChanged: root.loadingLineVisible = false
        onTriggered: root.loadingLineVisible = true
    }

    /// The first switch to the grid used to pay for ~31 visible delegates on
    /// the GUI thread (tens of milliseconds on a large directory). Once the
    /// detail list has been still for a moment, build the hidden grid off
    /// that critical path. `gridPrewarm` keeps the model bound only until the
    /// user actually opens the grid; an invalidation below drops it again so
    /// browsing in list view never pays hidden-grid work.
    property bool gridUsed: false
    property bool gridPrewarm: false
    Timer {
        id: gridPrewarmTimer
        interval: 1000
        // One-shot: a repeating Timer stopped from inside its own handler
        // leaves QQmlAnimationTimer registered with an empty job list on
        // Qt 6.12, and QSGRenderThread then ticks every vsync with nothing to
        // draw. The idle condition restarts this timer when the list settles.
        repeat: false
        running: root.visible && root.viewMode === "list" && root.searchModel === null
            && root.tab !== null && root.model !== null && !root.gridUsed
            && !root.gridPrewarm && !root.listingLoading
            && !list.moving && !list.flicking
            && root.renamePath === "" && !root.dragArmed
        onTriggered: {
            if (list.moving || list.flicking)
                return
            root.gridPrewarm = true
            gridSurface.instantiate()
        }
    }

    /// Set while a key press owns the cursor, so the focus ring never paints
    /// over a row the user just clicked. The prototype's `focuskb` class is
    /// the same distinction: keyboard movement shows the 1 px signal ring,
    /// the pointer does not.
    property bool keyboardCursor: false
    property string typeAheadBuffer: ""
    property bool instantFilterOpen: false
    readonly property bool instantFilterVisible: instantFilterBar.visible

    function openInstantFilter(seed: string): void {
        if (root.searchModel !== null || root.model === null || root.tab === null)
            return
        root.typeAheadBuffer = ""
        typeAheadTimer.stop()
        root.instantFilterOpen = true
        root.model.setInstantFilter(String(seed))
        instantFilterBar.setSeedAndFocus(String(seed))
    }

    function closeInstantFilter(): void {
        root.instantFilterOpen = false
        instantFilterBar.clearInput()
        if (root.model !== null && root.searchModel === null)
            root.model.setInstantFilter("")
        root.takeFocus()
    }

    /// Selected rows, read from whichever model is showing. The count is a
    /// property the model maintains as flags move, so this binding updates on
    /// the signal instead of walking the selection every time the status bar
    /// asks; the column view is the one surface that spreads its rows over
    /// several models, so it answers for the panes.
    readonly property int selectionCount: root.viewMode === "column"
        ? (columnView !== null ? columnView.selectionCount : 0)
        : (root.model !== null ? root.model.selectedCount : 0)
    /// The selected files' total size, formatted by the model that owns the
    /// selection. Folders contribute nothing until someone measures them, so
    /// the action bar never starts a directory walk just to print a summary.
    readonly property string selectionSizeText: root.viewMode === "column"
        ? (columnView !== null ? columnView.selectionSizeText : "")
        : (root.model !== null && root.model.selectedSizeText !== undefined
            ? root.model.selectedSizeText : "")

    /// The deferred views. Null until their mode has been shown once, which is
    /// also the only time they exist at all (see the `LazySurface`s below).
    readonly property FileGrid gridView: gridSurface.content as FileGrid
    readonly property ColumnView columnView: columnSurface.content as ColumnView

    property string pendingFocus: ""
    /// The path whose row paints the one-shot paste/create highlight, and the
    /// timer that fades it: §7.1.7's "just pasted" state lasts one glance, not
    /// until the next selection.
    property string flashPath: ""
    Timer {
        id: flashTimer
        interval: 480
        onTriggered: root.flashPath = ""
    }
    /// Cut rows are drawn at 40% (§7.1.7). The clipboard is one list for the
    /// window, so it is turned into a lookup once per change instead of being
    /// scanned by every visible delegate.
    readonly property var cutSet: {
        const paths = Workspace.clipboardMode === "cut" ? Workspace.clipboardPaths : []
        const set = ({})
        for (let index = 0; index < paths.length; index += 1)
            set[paths[index]] = true
        return set
    }
    /// Destinations of queued and accepted transfers. A row that is being
    /// written shows a cloud mark, which is the same signal a cloud provider's
    /// sync state would use; the queue and the scheduler's active target list
    /// change only when jobs arrive or settle, never on byte-progress ticks.
    readonly property var transferSet: {
        // qmllint disable missing-property
        const queued = Workspace.queuedTransferPaths
        const active = Workspace.activeTransferTargets
        // qmllint enable missing-property
        const set = ({})
        for (let index = 0; index < queued.length; index += 1)
            set[queued[index]] = true
        for (let index = 0; index < active.length; index += 1)
            set[active[index]] = true
        return set
    }
    /// A folder already has a size while the shell is measuring the selection,
    /// so selected directories paint a progress ring rather than a stale
    /// number (§7.1.7). `progressLabel` is the live field the shell sets when
    /// an operation starts and clears when it settles; `operationsJson` only
    /// lists finished operations, so it never showed the ring.
    readonly property bool measuringSizes: Workspace.progressLabel.indexOf("Calculating sizes") >= 0
    /// A reload is in flight and the viewport still has to be returned to the
    /// position `saveScroll` recorded. Cleared once the rows under it exist.
    property bool scrollPending: false
    /// The detail list's viewport, parked while another presentation shows.
    /// The list holds no model in grid/column mode (a reset there used to
    /// rebuild every hidden delegate for nothing), so its position is tracked
    /// here as it moves and restored when the reader returns to the list.
    property real parkedContentY: 0
    property int parkedIndex: -1
    property bool restoringParked: false
    function forgetParkedScroll(): void {
        root.parkedContentY = 0
        root.parkedIndex = -1
    }
    function restoreParkedScroll(): void {
        if (root.viewMode !== "list" || root.scrollPending
                || root.searchModel !== null || list.count <= 0)
            return
        if (root.parkedIndex >= 0)
            list.currentIndex = Math.min(root.parkedIndex, list.count - 1)
        if (root.parkedContentY > 0) {
            const row = Math.floor(root.parkedContentY / root.rowHeight)
            if (row >= list.count) {
                list.contentY = Math.max(0,
                    Math.min(root.parkedContentY, list.contentHeight - list.height))
            } else {
                // `Beginning` places the row; the pixel remainder keeps the
                // listing exactly where it was inside that row.
                list.positionViewAtIndex(row, ListView.Beginning)
                list.contentY += root.parkedContentY - row * root.rowHeight
            }
        }
        root.parkedContentY = list.contentY
        root.parkedIndex = list.currentIndex
    }
    onViewModeChanged: {
        root.cancelRename()
        if (viewMode === "grid") {
            root.gridUsed = true
            root.gridPrewarm = false
        } else if (root.gridPrewarm && !root.gridUsed) {
            root.gridPrewarm = false
        }
        if (viewMode !== "list")
            return
        root.restoringParked = true
        Qt.callLater(function () {
            root.restoreParkedScroll()
            root.restoringParked = false
        })
    }

    FileListDragController {
        id: dragController
        fileList: root
        listView: list
    }

    property alias dragArmed: dragController.dragArmed
    property alias dragStarted: dragController.dragStarted
    property alias suppressClick: dragController.suppressClick
    property alias dropSourcePaths: dragController.dropSourcePaths
    property alias dropTargetPath: dragController.dropTargetPath
    property alias dropAction: dragController.dropAction
    property alias springPath: dragController.springPath
    property alias dropBlockedReason: dragController.dropBlockedReason
    property alias dropBlockedRow: dragController.dropBlockedRow
    property alias dropBlockedPath: dragController.dropBlockedPath
    property alias dropPointerX: dragController.dropPointerX
    property alias dropPointerY: dragController.dropPointerY
    property alias dropBounce: dragController.dropBounce
    readonly property real dropBounceOffset: dragController.dropBounceOffset

    readonly property bool headerFocused: columnHeader.focusedCell !== null

    /// In-row rename (§10.4). The row's name cell becomes a `field` with a
    /// 1.5 dp accent border while `renamePath` names it; nothing is modal, and
    /// a name that already exists in this directory is reported before the
    /// user presses Enter. The commit itself belongs to the shell, because
    /// the undo record and the listing reload do.
    property string renamePath: ""
    property real activeRenameIndent: 0
    property string renameDraft: ""
    property string renameError: ""
    property string renameOriginalName: ""
    property string renameExtension: ""
    property bool renameIsDir: false
    /// The path and the time of the last plain click. A second click on the
    /// same, already-selected single row after the double-click window has
    /// closed is the classic "slow double click" rename.
    property string lastClickPath: ""
    property double lastClickTime: 0

    signal navigateRequested(string path)
    // Typed forwarding wrappers avoid Qt 6.12.1 AOT validation failures on
    // cross-file composite signal lookups (`IsComposite::Yes`, `IsSignal::Yes`).
    function requestNavigate(path: string): void { navigateRequested(path) }
    function requestContext(path: string, isDir: bool, x: real, y: real): void { contextRequested(path, isDir, x, y) }
    signal upRequested()
    signal renameRequested(string path, string name)
    /// The inline field was confirmed. The shell runs the rename, because the
    /// undo stack, the toast and the reload are the window's.
    signal renameSubmitted(string path, string text)
    signal createFolderRequested()
    signal selectPatternRequested()
    /// The empty search state's "clear search" action. The query and the field
    /// belong to the shell, so the view only asks.
    signal clearSearchRequested()
    /// The empty name-search state's "search the contents here" action.
    signal contentSearchRequested()
    /// A short confirmation for an action the view performed itself, such as
    /// copying an error message. The toast belongs to the shell.
    signal toastRequested(string message)
    signal contextRequested(string path, bool isDir, real x, real y)
    signal emptyContextRequested(real x, real y)
    signal selectionChanged()
    signal trashRequested(var paths)
    signal permanentDeleteRequested(var paths)
    signal remoteDeleteRequested(var paths)
    /// The Delete key moved rows to the recycle bin. The shell answers with the
    /// undo toast, because the undo stack is the window's, not the view's.
    signal trashed(int count)
    signal remoteOpenRequested(string path)
    /// Open the OS terminal at the current directory; the shell owns the
    /// command and the per-location gate.
    signal openTerminalRequested(string path)
    /// Ask the embedded terminal to `cd` into the active tab's folder, as an
    /// explicit user action (G-9): the panel refuses to *follow* navigation
    /// automatically; this is the keyboard way to ask for one jump.
    signal terminalJumpRequested()
    /// Toggle the preview panel for `path` (Space). The panel is the window's,
    /// but the key belongs to the focused list.
    signal previewRequested(string path)

    function selectedPathList(): list<string> {
        if (root.viewMode === "column")
            return columnView !== null ? columnView.selectedPathList() : root.emptyList
        return root.model !== null ? root.model.selectedPaths() : root.emptyList
    }

    /// The model that owns the selection the action bar is about to change.
    /// Miller columns have one model per column; asking the tab's root model
    /// for a path selected in a deeper column used to produce an index of -1.
    function selectionModel(paths: list<string>): var {
        if (root.viewMode === "column" && columnView !== null) {
            const first = paths.length > 0 ? paths[0] : columnView.currentPath()
            return columnView.modelForPath(first)
        }
        return root.model
    }

    function selectionIndex(model: var, path: string): int {
        return model !== null && model !== undefined ? model.indexOfPath(path) : -1
    }

    function selectionIsDirectory(path: string): bool {
        const model = root.selectionModel([path])
        const index = root.selectionIndex(model, path)
        return index >= 0 && model.isDirectoryAt(index)
    }

    /// The directory a selection-based command should write into. In Miller
    /// columns that is the active column, even when part of the selection
    /// lives in an earlier one; elsewhere it is the selected path's parent.
    function actionDirectory(paths: list<string>): string {
        if (root.viewMode === "column" && columnView !== null) {
            const current = columnView.currentModel()
            if (current !== null && current !== undefined
                    && String(current.path) !== "")
                return String(current.path)
        }
        const model = root.selectionModel(paths)
        if (model !== null && model !== undefined && String(model.path) !== "")
            return String(model.path)
        return root.tab !== null ? root.tab.listing.path : ""
    }

    /// Opens one selected path through the same route as Enter, so remote
    /// preview and archive entry are not bypassed by the footer.
    function activateSelectionPath(path: string): void {
        if (path === "")
            return
        if (root.viewMode === "column" && columnView !== null) {
            columnView.activatePath(path)
            return
        }
        const index = root.selectionIndex(root.model, path)
        if (index >= 0)
            root.handleActivate(index)
        else
            Workspace.openPath(path)
    }

    /// The model the keyboard is working in: the active Miller column, the
    /// search result model, or the tab's listing.
    function activeModel(): var {
        if (root.viewMode === "column" && columnView !== null) {
            const model = columnView.currentModel()
            if (model !== null && model !== undefined)
                return model
        }
        return root.model
    }

    function clearSelection(): void {
        if (root.viewMode === "column") {
            if (columnView !== null)
                columnView.clearSelection()
        } else if (root.model !== null) {
            root.model.clearSelection()
        }
    }

    function binding(id: string): string {
        const value = root.shortcutMap ? root.shortcutMap[id] : undefined
        return value !== undefined ? String(value) : ""
    }

    function matches(id: string, event: var): bool {
        return ShortcutJS.matches(event, root.binding(id))
    }

    /// Pushes the display preferences into the tab's model. Ordering is
    /// applied in place; a filter change re-reads the directory, because the
    /// rows that survive the predicate are a different listing.
    function applyViewPreferences(): void {
        if (root.tab === null)
            return
        root.tab.listing.setOrder(ExplorerPrefs.sortKey, ExplorerPrefs.sortOrder,
                                  ExplorerPrefs.folderOrder)
        root.tab.listing.setGroup(ExplorerPrefs.groupKey, ExplorerPrefs.groupDate)
        root.tab.listing.setFilters(ExplorerPrefs.showHiddenFiles, ExplorerPrefs.kindFilter,
                                    ExplorerPrefs.modifiedFilter, ExplorerPrefs.sizeFilter,
                                    ExplorerPrefs.nameFilter)
    }

    /// Preference writes arrive in pairs — a new sort column writes the key
    /// and then its direction — and each signal used to push the whole set
    /// into the model, starting two worker sorts for one click. Same-turn
    /// writes coalesce into a single apply before the next frame.
    property bool prefsApplyPending: false
    function scheduleApplyViewPreferences(): void {
        if (root.prefsApplyPending)
            return
        root.prefsApplyPending = true
        Qt.callLater(function () {
            root.prefsApplyPending = false
            root.applyViewPreferences()
        })
    }

    onTabChanged: {
        if (!root.gridUsed)
            root.gridPrewarm = false
        applyViewPreferences()
        root.cancelRename()
        root.forgetParkedScroll()
    }
    Component.onCompleted: {
        applyViewPreferences()
        root.gridUsed = root.viewMode === "grid"
    }
    onSearchModelChanged: {
        if (root.searchModel !== null && !root.gridUsed && root.gridPrewarm)
            root.gridPrewarm = false
    }

    Connections {
        target: root.model
        enabled: root.model !== null && root.tab !== null
        function onLoadedChanged() {
            tagTimer.restart()
            Qt.callLater(root.updateStickyGroup)
        }
        function onFinishedChanged() {
            tagTimer.restart()
            root.syncSearchSelection()
            Qt.callLater(root.updateStickyGroup)
        }
        function onSortApplied() {
            tagTimer.restart()
            Qt.callLater(root.updateStickyGroup)
        }
        function onModelReset() {
            if (!root.gridUsed && root.gridPrewarm)
                root.gridPrewarm = false
        }
        function onPathChanged() {
            root.cancelRename()
            if (!root.gridUsed && root.gridPrewarm)
                root.gridPrewarm = false
        }
    }

    Connections {
        target: ExplorerPrefs
        function onSortKeyChanged() {
            root.scheduleApplyViewPreferences()
            Qt.callLater(root.updateStickyGroup)
        }
        function onSortOrderChanged() {
            root.scheduleApplyViewPreferences()
            Qt.callLater(root.updateStickyGroup)
        }
        function onFolderOrderChanged() {
            root.scheduleApplyViewPreferences()
            Qt.callLater(root.updateStickyGroup)
        }
        function onGroupKeyChanged() {
            root.scheduleApplyViewPreferences()
            Qt.callLater(root.updateStickyGroup)
        }
        function onGroupDateChanged() {
            root.scheduleApplyViewPreferences()
            Qt.callLater(root.updateStickyGroup)
        }
        function onShowHiddenFilesChanged() { root.scheduleApplyViewPreferences() }
        function onKindFilterChanged() { root.scheduleApplyViewPreferences() }
        function onModifiedFilterChanged() { root.scheduleApplyViewPreferences() }
        function onSizeFilterChanged() { root.scheduleApplyViewPreferences() }
        function onNameFilterChanged() { root.scheduleApplyViewPreferences() }
    }

    /// Asks the model for the tags of the rows currently on screen. The
    /// listing itself never reads tags while enumerating, so this is the only
    /// moment a tag is fetched for display.
    function updateVisibleTags(): void {
        if (root.model === null || root.searchModel !== null || root.tab === null)
            return
        const isGrid = root.viewMode === "grid"
        if (isGrid && (root.gridView === null || root.gridView.height <= 0))
            return
        if (!isGrid && (root.viewMode !== "list" || list.height <= 0))
            return
        if (root.model.loaded <= 0)
            return
        const viewHeight = isGrid ? root.gridView.height : list.height
        const top = (isGrid ? root.gridView.contentY : list.contentY) + 2
        const bottom = top - 2 + viewHeight - 2
        // `indexAt` is exact but returns -1 over a section header or past the
        // last row. The arithmetic fallback over-approximates by the section
        // heights, which is fine: reading tags for a row just below the fold
        // is cheaper than a second request when it scrolls in.
        let first = isGrid ? root.gridView.indexAt(4, top) : list.indexAt(4, top)
        if (first < 0) {
            first = isGrid
                ? root.gridView.indexAt(4, top + root.headerHeight + 2)
                : list.indexAt(4, top + root.headerHeight + 2)
        }
        if (first < 0)
            first = Math.max(0, Math.floor(top / root.rowHeight) - 2)
        let last = isGrid ? root.gridView.indexAt(4, bottom) : list.indexAt(4, bottom)
        if (last < 0)
            last = Math.min(root.model.loaded - 1,
                            Math.floor(bottom / root.rowHeight) + 1)
        if (last < first)
            last = first
        root.model.requestTags(first, last)
        if (root.activeCustomColumnIds.length > 0 && !root.remote)
            root.model.requestCustomColumns(first, last, root.activeCustomColumnIds)
    }

    Timer {
        id: tagTimer
        interval: 60
        repeat: false
        onTriggered: root.updateVisibleTags()
    }

    /// Keyboard focus lives on the view that is showing, not on this container.
    function takeFocus(): void {
        if (viewMode === "grid" && gridView !== null)
            gridView.takeFocus()
        else if (viewMode === "column" && columnView !== null)
            columnView.takeFocus()
        else
            list.forceActiveFocus()
    }

    /// Training driver only (`scripts/opt/pgo.mjs train` reaches this through
    /// `ShellWindow.fileListScroll`): moves the showing surface to `fraction`
    /// of its scrollable height. A scripted PGO run has no wheel, and
    /// scrolling is what creates delegates and asks for the visible rows'
    /// tags. The column view has no single scroll offset and is left alone.
    function scrollToFraction(fraction: real): void {
        if (viewMode === "grid" && gridView !== null) {
            gridView.scrollToFraction(fraction)
            return
        }
        if (viewMode !== "list")
            return
        const range = list.contentHeight - list.height
        if (range <= 0)
            return
        list.contentY = Math.max(0, Math.min(range, fraction * range))
    }

    function cursorIndex(): int {
        if (viewMode === "grid" && gridView !== null)
            return gridView.cursorIndex()
        if (viewMode === "column" && columnView !== null)
            return columnView.currentIndex()
        return list.currentIndex
    }

    function currentPath(): string {
        return root.pathAtIndex(root.cursorIndex())
    }

    function pathAtIndex(index: int): string {
        if (root.viewMode === "column" && columnView !== null)
            return columnView.pathAtIndex(index)
        if (root.model === null || index < 0)
            return ""
        return root.model.pathAt(index)
    }

    /// Rows one PageUp/PageDown travels. One row short of the viewport so
    /// the landing row is always one the user already saw.
    function listPageStep(): int {
        return Math.max(1, Math.floor(list.height / root.rowHeight) - 1)
    }

    /// The row a direction key lands on in the list view, or -1 when the key
    /// is not one of ours. The grid answers in its own geometry.
    function cursorKeyTarget(event: var, from: int): int {
        let step = 0
        switch (event.key) {
        case Qt.Key_Up: step = -1; break
        case Qt.Key_Down: step = 1; break
        case Qt.Key_PageUp: step = -root.listPageStep(); break
        case Qt.Key_PageDown: step = root.listPageStep(); break
        case Qt.Key_Home: return 0
        case Qt.Key_End: return list.count - 1
        default: return -1
        }
        return Math.max(0, Math.min(list.count - 1, from + step))
    }

    /// The keyboard cursor is also the selection cursor — Finder and Explorer
    /// semantics, and the pointer already had all three gestures: a plain
    /// arrow selects as it moves, Shift extends from the click anchor, Ctrl
    /// moves without touching the selection.
    function handleCursorKey(event: var): bool {
        if (root.model === null || root.viewMode === "column")
            return false
        // Alt and Meta stay with the platform (window menu, workspace
        // switches); a cursor key carrying them is not ours.
        if ((event.modifiers & (Qt.AltModifier | Qt.MetaModifier)) !== 0)
            return false
        const from = root.cursorIndex()
        const target = root.viewMode === "grid" && gridView !== null
            ? gridView.cursorKeyTarget(event, from)
            : root.cursorKeyTarget(event, from)
        if (target < 0)
            return false
        if (root.viewMode === "grid" && gridView !== null) {
            gridView.setCursor(target)
            gridView.positionCursor(target)
        } else {
            list.currentIndex = target
            list.positionViewAtIndex(target, ListView.Contain)
        }
        const ctrl = (event.modifiers & Qt.ControlModifier) !== 0
        const shift = (event.modifiers & Qt.ShiftModifier) !== 0
        if (shift) {
            // An extend without an anchor starts where the cursor stands.
            let anchorPath = root.tab !== null ? root.tab.selectionAnchor : ""
            if (anchorPath === "") {
                anchorPath = root.pathAtIndex(from)
                if (root.tab !== null && anchorPath !== "")
                    root.tab.selectionAnchor = anchorPath
            }
            const anchor = anchorPath === "" ? from : root.model.indexOfPath(anchorPath)
            if (anchor >= 0) {
                root.model.selectRange(Math.min(anchor, target), Math.max(anchor, target))
                root.selectionChanged()
                return true
            }
            // No anchor survives the rows that changed: a plain select.
        } else if (ctrl) {
            // A pure cursor move: the selection keeps whatever it had.
            return true
        }
        const path = root.pathAtIndex(target)
        if (path !== "") {
            root.model.selectOnly(target)
            if (root.tab !== null)
                root.tab.selectionAnchor = path
            root.selectionChanged()
        }
        return true
    }

    Timer {
        id: typeAheadTimer
        interval: 800
        repeat: false
        onTriggered: root.typeAheadBuffer = ""
    }

    /// Windows-style type-ahead: a prefix match over the visible names,
    /// starting one row past the cursor for a single repeated letter so that
    /// "f", "f", "f" cycles, and on the cursor for a longer buffer so typing
    /// refines the current match. Matching wraps and ignores case.
    function typeAhead(text: string): void {
        if (text.length !== 1 || root.model === null || root.tab === null)
            return
        root.typeAheadBuffer += text
        typeAheadTimer.restart()

        const count = root.model.loaded
        if (count <= 0)
            return
        const needle = root.typeAheadBuffer.toLowerCase()
        const current = root.cursorIndex()
        const start = current < 0 ? 0 : needle.length === 1 ? current + 1 : current
        // The scan and the case folding happen in Rust: asking per row would
        // cross the bridge, build a QString and allocate a lowercased copy for
        // every name in the listing on a single keystroke.
        const index = root.model.indexOfNamePrefix(needle, start)
        if (index < 0)
            return
        const path = root.pathAtIndex(index)
        if (path === "")
            return
        if (root.viewMode === "grid" && gridView !== null) {
            gridView.setCursor(index)
            gridView.positionCursor(index)
        } else {
            list.currentIndex = index
            list.positionViewAtIndex(index, ListView.Contain)
        }
        root.model.selectOnly(index)
        if (root.tab !== null)
            root.tab.selectionAnchor = path
        root.selectionChanged()
    }

    /// A running query rebuilds its rows on every keystroke and every filter
    /// change, and the model drops the selection with them. The row the reader
    /// had chosen is kept when it survived the new query; otherwise the first
    /// visible result takes the anchor, so the preview can never describe a
    /// file the results no longer show.
    function syncSearchSelection(): void {
        const results = root.searchModel
        if (results === null || !results.finished || results.loaded === 0)
            return
        if (results.selectedCount > 0)
            return
        const anchor = root.tab !== null ? root.tab.selectionAnchor : ""
        let index = anchor === "" ? -1 : results.indexOfPath(anchor)
        if (index < 0)
            index = 0
        results.selectOnly(index)
        const path = results.pathAt(index)
        if (root.tab !== null && path !== "")
            root.tab.selectionAnchor = path
        list.currentIndex = index
        list.positionViewAtIndex(index, ListView.Contain)
        root.selectionChanged()
    }

    function pasteIntoCurrent(): void {
        const model = root.activeModel()
        if (model !== null && model !== undefined && model.path !== "")
            Workspace.pasteInto(model.path)
    }

    /// Clicking the active column toggles direction; a new column starts at
    /// its conventional direction, matching the detail view in the old shell.
    function applySort(key: string): void {
        if (ExplorerPrefs.sortKey === key) {
            ExplorerPrefs.setString("sortOrder",
                                    ExplorerPrefs.sortOrder === "asc" ? "desc" : "asc")
            return
        }
        ExplorerPrefs.setString("sortKey", key)
        ExplorerPrefs.setString("sortOrder",
                                (key === "modified" || key === "size") ? "desc" : "asc")
    }

    function toggleHiddenFiles(): void {
        ExplorerPrefs.setBool("showHiddenFiles", !ExplorerPrefs.showHiddenFiles)
    }

    function handleClick(index: int, ctrl: bool, shift: bool): void {
        if (root.model === null)
            return
        // A row that is already the only selection and is clicked again after
        // the double-click window has closed is the shell's oldest rename
        // gesture; it has to be read before the click rewrites the selection.
        const hitPath = root.pathAtIndex(index)
        const now = Date.now()
        const slow = !ExplorerPrefs.singleClickOpen && !ctrl && !shift && hitPath !== ""
            && hitPath === root.lastClickPath
            && root.model.selectedCount === 1
            && now - root.lastClickTime > 500 && now - root.lastClickTime < 1600
        root.lastClickPath = hitPath
        root.lastClickTime = now
        root.takeFocus()
        if (slow && root.beginRename(hitPath))
            return
        if (viewMode === "grid" && gridView !== null)
            gridView.setCursor(index)
        else
            list.currentIndex = index
        const path = root.pathAtIndex(index)
        if (path === "")
            return

        if (shift && root.tab !== null && root.tab.selectionAnchor !== "") {
            const anchor = root.model.indexOfPath(root.tab.selectionAnchor)
            if (anchor >= 0) {
                // The whole range in one call: the model sets the flags and
                // repaints the rows that moved, in Rust.
                root.model.selectRange(Math.min(anchor, index), Math.max(anchor, index))
                root.selectionChanged()
                return
            }
        }

        if (ctrl)
            root.model.toggleAt(index)
        else
            root.model.selectOnly(index)
        if (root.tab !== null)
            root.tab.selectionAnchor = path
        root.selectionChanged()
    }

    function handleActivate(index: int): void {
        const path = root.pathAtIndex(index)
        if (path === "")
            return
        if (root.viewMode === "column" && columnView !== null) {
            columnView.activateIndex(index)
            return
        }
        root.activatePath(path, root.model.isDirectoryAt(index))
    }

    function activatePath(path: string, isDir: bool): void {
        if (isDir)
            root.navigateRequested(path)
        else if (root.compareOpenHook !== null && root.compareOpenHook(path))
            return
        else if (!root.remote && Workspace.isBrowsableArchive(path))
            root.navigateRequested("archive:" + path + "!")
        else if (root.remote)
            root.remoteOpenRequested(path)
        else if (root.enterArchive !== null && root.enterArchive(path))
            return
        else
            Workspace.openPath(path)
    }

    /// The shell's archive-entry hook: a local zip/tar row is a directory
    /// view, not a file to launch. `null` when the shell does not provide it.
    property var enterArchive: null
    /// Optional hook fired before launching a file so active directory compare
    /// can open differing files in the side-by-side Diff Viewer on double-click.
    property var compareOpenHook: null


    function selectAll(): void {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return
        model.selectAll()
        root.selectionChanged()
    }

    /// 反选, from the palette (§10.1). The flip happens in Rust, over the row
    /// flags, so a 120k-row directory costs one call rather than one per row.
    function invertSelection(): void {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return
        model.invertSelection()
        root.selectionChanged()
    }

    /// 按类型选择: replaces the selection with one family and reports how many
    /// rows that left selected.
    function selectFamily(id: string): int {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return 0
        const count = model.selectFamily(id)
        root.selectionChanged()
        return count
    }

    function selectByPattern(pattern: string): int {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return 0
        const count = model.selectByPattern(pattern)
        root.selectionChanged()
        return count
    }

    function selectSameExtension(path: string): int {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return 0
        const count = model.selectSameExtension(path)
        root.selectionChanged()
        return count
    }

    function selectFilesOnly(): int {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return 0
        const count = model.selectFilesOnly()
        root.selectionChanged()
        return count
    }

    function selectDirsOnly(): int {
        const model = root.activeModel()
        if (model === null || model === undefined)
            return 0
        const count = model.selectDirsOnly()
        root.selectionChanged()
        return count
    }

    /// The families this listing contains, most frequent first, as
    /// `{ id, count }` entries. `familyCounts` comes from the same single pass
    /// that fills the status line; folders get their own entry so "按类型选择"
    /// can pick them too.
    function familyList(): var {
        const model = root.activeModel()
        if (model === null || model === undefined || model.familyCounts === undefined)
            return []
        let entries = []
        try {
            entries = JSON.parse(model.familyCounts)
        } catch (error) {
            entries = []
        }
        if (!Array.isArray(entries))
            entries = []
        if (model.folders > 0)
            entries.unshift({ id: "folder", count: model.folders })
        return entries
    }

    /// Reloads and, once the listing finishes, selects `path` and scrolls to
    /// it. Used after create/rename so the new row is visible and selected.
    function focusPath(path: string): void {
        root.pendingFocus = path
        if (root.model !== null && root.model.finished)
            root.applyFocus()
    }

    /// The shell calls this after a paste or a creation lands: the new row is
    /// selected, scrolled to, and highlighted for one beat (§7.1.7).
    function flashRow(path: string): void {
        root.flashPath = path
        flashTimer.restart()
    }

    function applyFocus(): void {
        const path = root.pendingFocus
        if (path === "" || root.model === null)
            return
        const index = root.model.indexOfPath(path)
        root.pendingFocus = ""
        if (index < 0)
            return
        if (viewMode === "grid" && gridView !== null) {
            gridView.setCursor(index)
            gridView.positionCursor(index)
        } else {
            list.currentIndex = index
            list.positionViewAtIndex(index, ListView.Contain)
        }
        root.model.selectOnly(index)
        if (root.tab !== null)
            root.tab.selectionAnchor = path
        root.selectionChanged()
    }

    /// Reads the viewport position before the listing clears its rows. The
    /// reset that follows drops both the rows and the position, so this is the
    /// last moment it exists. Stored on the tab, keyed by the directory.
    /// Returns whether there was a position to remember.
    function saveScroll(): bool {
        if (root.tab === null || root.searchModel !== null || viewMode !== "list")
            return false
        const path = root.tab.listing.path
        if (path === "")
            return false
        const state = Object.assign({}, root.tab.scrollState)
        state[path] = {
            y: list.contentY,
            current: root.tab.listing.pathAt(list.currentIndex)
        }
        root.tab.scrollState = state
        return true
    }

    /// Returns the viewport to the remembered position as soon as the rows
    /// under it have streamed in — not only when the whole listing finished,
    /// which on a large directory would leave the list at the top for the
    /// length of the read. Called again on every batch until it succeeds.
    function restoreScroll(): void {
        if (!root.scrollPending || root.tab === null || root.searchModel !== null
                || root.pendingFocus !== "" || viewMode !== "list")
            return
        const state = root.tab.scrollState[root.tab.listing.path]
        if (!state) {
            root.scrollPending = false
            return
        }
        const row = Math.floor(state.y / root.rowHeight)
        if (row >= root.tab.listing.loaded) {
            // The rows above the viewport are still arriving; the position
            // does not exist yet.
            if (!root.tab.listing.finished)
                return
            root.scrollPending = false
            if (state.current !== "") {
                const index = root.tab.listing.indexOfPath(state.current)
                if (index >= 0)
                    list.currentIndex = index
            }
            list.contentY = state.y
            return
        }

        root.scrollPending = false
        if (state.current !== "") {
            const index = root.tab.listing.indexOfPath(state.current)
            if (index >= 0)
                list.currentIndex = index
        }
        // `Beginning` places the row; the pixel remainder keeps the listing
        // exactly where it was inside that row.
        list.positionViewAtIndex(row, ListView.Beginning)
        list.contentY += state.y - row * root.rowHeight
    }

    /// Arms a press as a possible drag. The row being dragged is the whole
    /// selection when it is part of it, otherwise the pressed row alone —
    function prepareDrag(index: int, selected: bool, mouse: var): void { dragController.prepareDrag(index, selected, mouse) }
    function continueDrag(mouse: var): void { dragController.continueDrag(mouse) }
    function dragVerdictText(mode: string, count: int): string { return dragController.dragVerdictText(mode, count) }
    function startDrag(paths: list<string>, mode: string): void { dragController.startDrag(paths, mode) }
    function dragOutMode(modifiers: int): string { return dragController.dragOutMode(modifiers) }
    function dropUrls(drag: var): list<string> { return dragController.dropUrls(drag) }
    function dropActionName(action: int): string { return dragController.dropActionName(action) }
    function qtAction(name: string): int { return dragController.qtAction(name) }
    function parentPath(path: string): string { return dragController.parentPath(path) }
    function dropPathKey(path: string): string { return dragController.dropPathKey(path) }
    function isInside(path: string, ancestor: string): bool { return dragController.isInside(path, ancestor) }
    function canDrop(paths: list<string>, destination: string, action: string): bool { return dragController.canDrop(paths, destination, action) }
    function dropTargetAt(x: real, y: real): string { return dragController.dropTargetAt(x, y) }
    function dropRowAt(x: real, y: real): int { return dragController.dropRowAt(x, y) }
    function dropBlockedText(target: string, action: string): string { return dragController.dropBlockedText(target, action) }
    function updateDropTarget(drag: var): bool { return dragController.updateDropTarget(drag) }
    function armSpring(target: string): void { dragController.armSpring(target) }
    function clearDrop(): void { dragController.clearDrop() }
    function bounceDrop(): void { dragController.bounceDrop() }

    function copySelection(cut: bool): void {
        let paths = root.selectedPathList()
        if (paths.length === 0) {
            const path = root.currentPath()
            if (path !== "")
                paths = [path]
        }
        if (paths.length > 0)
            Workspace.setClipboard(cut ? "cut" : "copy", paths)
    }

    function deleteSelection(permanent: bool): void {
        const paths = root.selectedPathList()
        if (paths.length === 0)
            return
        if (permanent)
            root.permanentDeleteRequested(paths)
        else if (root.remote)
            root.remoteDeleteRequested(paths)
        else
            root.trashRequested(paths)
    }

    /// `parentPath` with the platform separator kept, so `nameFor` can append a
    /// name without guessing which one the base uses. The separator is read
    /// from the path itself: `indexOfPath` compares against the backend's own
    /// spelling, so a `/` in a Windows path would never match a row.
    function joinName(directory: string, name: string): string {
        if (directory === "")
            return name
        if (/[\\/]$/.test(directory))
            return directory + name
        return directory + (directory.indexOf("\\") >= 0 ? "\\" : "/") + name
    }

    /// Whether `name` is already taken in the directory that holds `path`.
    /// `indexOfPath` is one call into the model, which already holds every
    /// row, so this never touches the disk and works while a listing streams.
    function nameTaken(path: string, name: string): bool {
        const lookupModel = root.viewMode === "column" && columnView !== null
            ? columnView.modelForPath(path) : root.model
        if (lookupModel === null || name === "")
            return false
        const directory = root.parentPath(path)
        if (directory === "")
            return false
        const candidate = root.joinName(directory, name)
        if (candidate === path)
            return false
        return lookupModel.indexOfPath(candidate) >= 0
    }

    /// Validates the draft and publishes the hint under the field. Windows
    /// reserves a wider set of characters; POSIX filesystems only reserve the
    /// separator and NUL, so applying the Windows rule everywhere rejected
    /// perfectly legal macOS and Linux names before the backend saw them.
    function checkRename(text: string): bool {
        if (text.trim() === "") {
            root.renameError = qsTr("名称不能为空")
            return false
        }
        const windows = Qt.platform.os === "windows"
        const invalid = windows ? /[\\/:*?"<>|]/ : /\//
        if (invalid.test(text) || text.indexOf("\u0000") >= 0) {
            root.renameError = windows
                ? qsTr("名称不能包含 \\ / : * ? \" < > |")
                : qsTr("名称不能包含 /")
            return false
        }
        if (root.nameTaken(root.renamePath, text)) {
            root.renameError = qsTr("已存在同名文件")
            return false
        }
        root.renameError = ""
        return true
    }

    /// Starts an inline rename in list, grid or column view. Returns false
    /// when this surface has no editable row (a search result or read-only
    /// remote listing), which is when the caller falls back to the modal prompt.
    function beginRename(path: string): bool {
        if (path === "" || root.searchModel !== null)
            return false
        let isDir = false
        if (root.viewMode === "column") {
            if (columnView === null)
                return false
            const pane = columnView.paneForPath(path)
            if (pane === null)
                return false
            const listing = pane.listing
            if (listing.remote && !Workspace.isWritableArchive(listing.path))
                return false
            const colIndex = listing.indexOfPath(path)
            if (colIndex < 0)
                return false
            if (!columnView.prepareInlineRename(path))
                return false
            isDir = listing.isDirectoryAt(colIndex)
        } else if (root.viewMode === "grid") {
            if (root.model === null || (root.remote && !root.writableArchive)
                    || gridView === null)
                return false
            const gridIndex = root.model.indexOfPath(path)
            if (gridIndex < 0)
                return false
            if (!gridView.prepareInlineRename(gridIndex))
                return false
            isDir = root.model.isDirectoryAt(gridIndex)
        } else {
            if (root.model === null || (root.remote && !root.writableArchive))
                return false
            const index = root.model.indexOfPath(path)
            if (index < 0)
                return false
            root.takeFocus()
            list.currentIndex = index
            list.positionViewAtIndex(index, ListView.Contain)
            root.model.selectOnly(index)
            if (root.tab !== null)
                root.tab.selectionAnchor = path
            root.selectionChanged()
            isDir = root.model.isDirectoryAt(index)
        }
        const name = path.split(/[\\/]/).pop()
        const dot = name.lastIndexOf(".")
        root.renameError = ""
        root.renameIsDir = isDir
        root.renameExtension = (!isDir && dot >= 0 && dot < name.length - 1)
            ? name.slice(dot + 1) : ""
        root.renameOriginalName = name
        root.renameDraft = name
        root.renamePath = path
        return true
    }

    /// F2, the slow double click and the row menu all land here. Surfaces
    /// without a row keep the old prompt; everything else edits in place.
    function requestRename(path: string): void {
        if (path === "")
            return
        if (!root.beginRename(path))
            root.renameRequested(path, path.split(/[\\/]/).pop())
    }

    function cancelRename(): void {
        root.renamePath = ""
        root.renameDraft = ""
        root.renameError = ""
        root.renameOriginalName = ""
        root.renameExtension = ""
        root.renameIsDir = false
    }

    function commitRename(): void {
        const path = root.renamePath
        if (path === "")
            return
        const text = root.renameDraft.trim()
        if (text === "" || !root.checkRename(text))
            return
        root.cancelRename()
        root.renameSubmitted(path, text)
    }

    function handleKey(event: var): bool {
        const index = root.cursorIndex()

        // The file operations below are the actions the settings panel edits.
        // Matching parses the stored binding, so a user can move Delete to
        // another key, or unbind it, without another hardcoded branch.
        if (root.matches("explorer.deletePermanent", event)) {
            root.deleteSelection(true)
            return true
        }
        if (root.matches("explorer.trash", event)) {
            root.deleteSelection(false)
            return true
        }
        if (root.matches("explorer.rename", event)) {
            const path = root.currentPath()
            if (path !== "")
                root.requestRename(path)
            return true
        }
        if (root.matches("explorer.preview", event)) {
            const path = root.currentPath()
            if (path !== "")
                root.previewRequested(path)
            return true
        }
        if (root.matches("explorer.clearSelection", event)) {
            if (root.model !== null) {
                const hadSelection = root.selectionCount > 0
                root.clearSelection()
                if (hadSelection)
                    root.selectionChanged()
            }
            return true
        }
        if (root.matches("explorer.selectAll", event)) {
            root.selectAll()
            return true
        }
        if (root.matches("explorer.selectPattern", event)) {
            root.selectPatternRequested()
            return true
        }
        if (root.matches("explorer.selectSameExtension", event)) {
            root.selectSameExtension(root.currentPath())
            return true
        }
        if (root.matches("explorer.selectFilesOnly", event)) {
            root.selectFilesOnly()
            return true
        }
        if (root.matches("explorer.selectDirsOnly", event)) {
            root.selectDirsOnly()
            return true
        }
        if (root.matches("explorer.copy", event)) {
            root.copySelection(false)
            return true
        }
        if (root.matches("explorer.cut", event)) {
            root.copySelection(true)
            return true
        }
        if (root.matches("explorer.paste", event)) {
            root.pasteIntoCurrent()
            return true
        }
        if (root.matches("explorer.toggleHidden", event)) {
            root.toggleHiddenFiles()
            return true
        }
        if (root.matches("explorer.redo", event) || root.matches("explorer.redoAlt", event)) {
            Workspace.redo()
            return true
        }
        if (root.matches("explorer.undo", event)) {
            Workspace.undo()
            return true
        }
        if (root.matches("explorer.openSystemTerminal", event)) {
            const model = root.activeModel()
            root.openTerminalRequested(model !== null && model !== undefined
                                      ? model.path : "")
            return true
        }
        // G-9: an explicit one-shot jump, the keyboard twin of the panel's
        // own button. Unbound by default; the settings page owns the chord.
        if (root.matches("explorer.terminalJumpFolder", event)) {
            root.terminalJumpRequested()
            return true
        }

        // Navigation is intrinsic to the focused view, not part of the shared
        // action catalogue, so it keeps its own keys.
        if (event.key === Qt.Key_F5) {
            const model = root.activeModel()
            if (model !== null && model !== undefined)
                model.reload()
            return true
        }
        if (event.key === Qt.Key_Backspace) {
            root.upRequested()
            return true
        }
        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            if (index >= 0)
                root.handleActivate(index)
            return true
        }
        // Tree-in-List Left/Right expands or collapses inline before falling
        // back to traversing directories/archives.
        if (root.viewMode === "list"
                && (event.modifiers & (Qt.ControlModifier | Qt.AltModifier
                                       | Qt.MetaModifier | Qt.ShiftModifier)) === 0) {
            if (event.key === Qt.Key_Right && index >= 0 && root.model !== null) {
                const path = root.pathAtIndex(index)
                const isDir = root.model.isDirectoryAt(index)
                if (root.treeActive && isDir && root.tab !== null && root.tab.listing !== null
                        && !root.tab.listing.treeExpandedAt(index)) {
                    root.tab.listing.toggleTreeExpand(index)
                    return true
                }
                if (path !== "" && (isDir || (!root.remote && Workspace.isBrowsableArchive(path)))) {
                    root.activatePath(path, isDir)
                    return true
                }
            } else if (event.key === Qt.Key_Left) {
                if (root.treeActive && index >= 0 && root.tab !== null && root.tab.listing !== null
                        && root.tab.listing.treeExpandedAt(index)) {
                    root.tab.listing.toggleTreeExpand(index)
                    return true
                }
                root.upRequested()
                return true
            }
        }

        // The selection cursor follows the keyboard the same way it follows
        // the pointer; `handleCursorKey` answers both surfaces' geometry.
        if (root.handleCursorKey(event))
            return true
        if ((event.modifiers & Qt.ControlModifier) !== 0
                && (event.modifiers & Qt.ShiftModifier) !== 0
                && event.key === Qt.Key_N) {
            root.createFolderRequested()
            return true
        }
        if (event.key === Qt.Key_Escape
                && (root.instantFilterOpen
                    || (root.searchModel === null && root.model !== null
                        && root.model.instantFilter !== ""))) {
            root.closeInstantFilter()
            return true
        }
        if (event.text === "/" && root.searchModel === null && root.tab !== null
                && (event.modifiers & (Qt.ControlModifier | Qt.AltModifier
                                       | Qt.MetaModifier)) === 0) {
            root.openInstantFilter("")
            return true
        }
        // Type-ahead comes last so every rebindable action and the navigation
        // keys get first refusal. Space is excluded: it is preview, and a
        // name that starts with a space is not worth stealing it for. Anything
        // below a space is excluded too: Tab arrives with a one-character text
        // of "\t", and swallowing it here would trap focus in the listing.
        if (event.text.length === 1 && event.text !== " "
                && event.text.charCodeAt(0) >= 0x20
                && (event.modifiers & (Qt.ControlModifier | Qt.AltModifier
                                       | Qt.MetaModifier)) === 0) {
            if (ExplorerPrefs.typingAction === "filter" && root.searchModel === null) {
                root.openInstantFilter(event.text)
                return true
            }
            root.typeAhead(event.text)
            return true
        }
        return false
    }

    Connections {
        target: ExplorerPrefs
        function onViewModeChanged() {
            Qt.callLater(root.takeFocus)
        }
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    FileListHeader {
        id: columnHeader
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: root.headerHeight
        visible: root.listHeaderVisible
        tableWidth: root.tableWidth
        dpr: root.dpr
        hairline: root.hairline
        totalRows: list.count
        selectionCount: root.selectionCount
        detailsLeft: root.detailsLeft
        shownColumns: root.shownColumns
        shownCustomColumns: root.shownCustomColumns
        columnGutter: root.columnGutter
        columnOverrides: root.columnOverrides
        columnLabelFn: root.columnLabel
        effectiveColumnWidthFn: root.effectiveColumnWidth

        onSelectAllRequested: root.selectAll()
        onClearSelectionRequested: root.clearSelection()
        onSortRequested: function (key) { root.applySort(key) }
        onColumnWidthChanged: function (id, width, live) {
            root.setColumnWidth(id, width, live)
        }
        onAutoFitColumnRequested: function (id) { root.autoFitColumn(id) }
    }

    Item {
        id: viewport
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: root.listingTop
        anchors.bottom: parent.bottom

        /// The space under the last row is part of the listing to a user, so
        /// a right-click there has to open the empty-area menu. It sits
        /// behind the views: the delegates' own right-clicks are above it.
        MouseArea {
            Accessible.ignored: true
            anchors.fill: parent
            acceptedButtons: Qt.RightButton
            onPressed: function (mouse) {
                const point = mapToItem(null, mouse.x, mouse.y)
                root.emptyContextRequested(point.x, point.y)
            }
        }

        ListView {
            id: list
            anchors.fill: parent
            visible: root.viewMode === "list"
            /// Only the showing presentation holds the model. A reset in grid
            /// or column mode used to rebuild every hidden list delegate; the
            /// parked viewport above brings the position back on return.
            model: root.viewMode === "list" ? root.model : null
            reuseItems: true
            cacheBuffer: 800
            clip: true
            focus: true
            /// Tab reaches the listing from the sidebar and leaves it for the
            /// next region. Qt walks tab stops in scene order, so the three
            /// panes come out in the order the window is laid out.
            activeFocusOnTab: true
            boundsBehavior: Flickable.StopAtBounds
            bottomMargin: root.selectionCount > 0 ? Theme.floatingBarClearance : 0
            spacing: 0
            currentIndex: -1
            /// Sections come from the model's precomputed `groupLabel`; an
            /// empty property name is how a ListView is told to paint none.
            section.property: root.showSectionHeaders ? "groupLabel" : ""
            section.criteria: ViewSection.FullString
            section.delegate: Item {
                id: sectionRow

                required property string section

                width: root.contentWidth
                height: root.sectionHeaderHeight

                Rectangle {
                    anchors.fill: parent
                    color: root.contentColor
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    visible: root.sectionGap === 0
                    height: Theme.ruleWidth(root.dpr)
                    color: root.hairline
                }

                Text {
                    anchors.left: parent.left
                    anchors.leftMargin: 16
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 7
                    text: root.groupLabelText(sectionRow.section)
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeCaption
                    font.weight: Theme.weightStrong
                    textFormat: Text.PlainText
                }

                Text {
                    x: Math.max(16, root.tableWidth - 16 - width)
                    anchors.bottom: parent.bottom
                    anchors.bottomMargin: 7
                    text: {
                        const count = root.groupCountMap[sectionRow.section]
                        return count === undefined ? "" : String(count)
                    }
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeCaption
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                }
            }

            onContentYChanged: {
                rowCellToolTip.hide()
                tagTimer.restart()
                root.updateStickyGroup()
                if (root.viewMode === "list" && !root.restoringParked)
                    root.parkedContentY = list.contentY
            }
            onCurrentIndexChanged: {
                if (root.viewMode === "list" && !root.restoringParked)
                    root.parkedIndex = list.currentIndex
            }
            onHeightChanged: {
                tagTimer.restart()
                root.updateStickyGroup()
            }
            onCountChanged: {
                tagTimer.restart()
                root.updateStickyGroup()
            }
            onModelChanged: Qt.callLater(root.updateStickyGroup)

            /// Startup split, same contract as the overview: the model marks
            /// its publish point in Rust, this is the layout half, and the
            /// Rust side keeps only the first report of each stage.
            onContentHeightChanged: if (root.visible && count > 0 && contentHeight > 0)
                Startup.mark("qml-first-list")

            /// The listing announces itself as a list of rows; the empty space
            /// under the last row is part of it, which is why the tap handler
            /// below belongs to this element and not to a rectangle.
            Accessible.role: Accessible.List
            Accessible.name: qsTr("文件列表")

            /// A tap anywhere in the viewport — including the empty space
            /// below the last row — moves keyboard focus here.
            TapHandler {
                acceptedButtons: Qt.LeftButton
                onTapped: {
                    root.keyboardCursor = false
                    root.takeFocus()
                }
            }

            Keys.onPressed: function (event) {
                root.keyboardCursor = true
                if (root.handleKey(event))
                    event.accepted = true
            }

            delegate: FileListRowDelegate {
                fileList: root
                listView: list
                cellToolTip: rowCellToolTip
            }

            /// §10.4's shared inline rename overlay: only one row can ever be
            /// edited at a time, so mounting a single Loader on the ListView
            /// keeps 0 rename items inside the ~165 recycled row delegates.
            Loader {
                id: renameOverlay
                x: 42 + (root.treeActive ? root.activeRenameIndent : 0)
                y: list.currentItem !== null ? list.currentItem.y - list.contentY : 0
                width: Math.max(0, root.detailsLeft - 8 - x)
                height: root.rowHeight
                z: 4
                active: root.viewMode === "list" && root.renamePath !== ""
                    && list.currentItem !== null
                visible: active

                sourceComponent: FileListInlineRename {
                    anchors.fill: parent
                    renamePath: root.renamePath
                    renameOriginalName: root.renameOriginalName
                    renameExtension: root.renameExtension
                    renameIsDir: root.renameIsDir
                    renameError: root.renameError

                    onDraftEdited: function (text) {
                        root.renameDraft = text
                        root.checkRename(text)
                    }
                    onCommitRequested: root.commitRename()
                    onCancelRequested: root.cancelRename()
                }
            }
        }

        /// One scene-graph node paints every visible selection run for the
        /// optional GPU path. It lives inside the ListView's content item so
        /// it scrolls with the rows and stays behind every delegate (z -1).
        RowSelectionLayer {
            id: rowSelectionLayer
            parent: list.contentItem
            x: 0
            y: 0
            width: list.contentItem ? list.contentItem.width : 0
            height: list.contentItem ? list.contentItem.height : 0
            z: -1
            visible: root.gpuRowLayer && list.visible
            color: Theme.selection
            radius: Theme.radiusMd
            horizontalInset: 6
            verticalInset: 1
            bleed: root.selectionBleed
            pixelRatio: root.dpr

            Component.onCompleted: refresh()
            onVisibleChanged: if (visible) refresh()
        }

        Connections {
            target: root
            enabled: root.gpuRowLayer
            function onSelectionChanged() { Qt.callLater(rowSelectionLayer.refresh) }
            function onTableWidthChanged() { Qt.callLater(rowSelectionLayer.refresh) }
        }

        Connections {
            target: root.model
            enabled: root.gpuRowLayer
            function onDataChanged() { Qt.callLater(rowSelectionLayer.refresh) }
            function onModelReset() { Qt.callLater(rowSelectionLayer.refresh) }
            function onRowsInserted() { Qt.callLater(rowSelectionLayer.refresh) }
            function onRowsRemoved() { Qt.callLater(rowSelectionLayer.refresh) }
            function onLayoutChanged() { Qt.callLater(rowSelectionLayer.refresh) }
        }

        Connections {
            target: list
            enabled: root.gpuRowLayer
            function onContentYChanged() { rowSelectionLayer.refresh() }
            function onContentHeightChanged() { rowSelectionLayer.refresh() }
            function onHeightChanged() { rowSelectionLayer.refresh() }
            function onWidthChanged() { rowSelectionLayer.refresh() }
            function onCountChanged() { rowSelectionLayer.refresh() }
            function onModelChanged() { Qt.callLater(rowSelectionLayer.refresh) }
        }

        ToolTip {
            id: rowCellToolTip
            target: null
        }

        /// The list's own bar; the grid and the column view each mount one on
        /// the view that owns the scrolling. A bar at the shell would have to
        /// know which of the three surfaces is current to find its target.
        ScrollBar {
            target: root.viewMode === "list" ? list : null
            anchors.right: parent.right
            anchors.rightMargin: 2
            anchors.top: parent.top
            anchors.bottom: parent.bottom
        }

        /// The pinned section header (§7.4). It sits under the column header
        /// and follows the first row, so the section a reader is inside never
        /// scrolls away; the in-list header of the next section slides under
        /// it and replaces the label instead of stacking another bar.
        Rectangle {
            id: stickyGroupHeader

            visible: root.showSectionHeaders && root.viewMode === "list"
                && root.stickyGroupLabel !== "" && !root.emptyVisible
            x: 0
            y: root.loadingLineVisible ? 10 : 0
            width: root.contentWidth
            height: root.sectionHeaderHeight
            color: root.contentColor
            z: 12
            Accessible.ignored: true

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                visible: root.sectionGap === 0
                height: Theme.ruleWidth(root.dpr)
                color: root.hairline
            }

            Text {
                anchors.left: parent.left
                anchors.leftMargin: 16
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 7
                text: root.groupLabelText(root.stickyGroupLabel)
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            Text {
                x: Math.max(16, root.tableWidth - 16 - width)
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 7
                text: {
                    const count = root.groupCountMap[root.stickyGroupLabel]
                    return count === undefined ? "" : String(count)
                }
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }
        }

        /// The loading line waits for 300 ms so a fast directory never flashes
        /// it (§10.8). It is the M3 Expressive wavy indeterminate indicator: a
        /// squiggle travelling the track, the flat track behind it.
        M3Progress {
            id: loadingLine

            visible: root.loadingLineVisible
            x: 0
            y: 0
            width: root.viewMode === "list" ? root.contentWidth : parent.width
            height: 10
            indeterminate: true
            z: 13
            Accessible.ignored: true
        }

        /// Until the first batch arrives the canvas is empty, which reads as
        /// "this folder has nothing in it" rather than "this folder is still
        /// being read". Skeleton rows say the second: one small shader quad per
        /// bar (`Shimmer.qml`, `shaders/shimmer.frag`), shown only once the
        /// load has already outlived the 300 ms line above.
        Column {
            id: skeletonRows

            visible: root.listingLoading && root.loadingLineVisible
                && list.count === 0 && root.viewMode === "list"
            x: 24
            y: 28
            width: Math.max(0, root.contentWidth - 48)
            spacing: 18
            z: 12
            Accessible.ignored: true

            Repeater {
                model: 8

                Shimmer {
                    required property int index
                    /// Deterministic pseudo-random lengths: a column of
                    /// identical bars reads as a table, not as content.
                    width: parent.width * (0.34 + 0.07 * ((index * 5) % 9))
                    height: 12
                    radius: Theme.radiusSm
                    /// A hidden ShaderEffect does not pause a running QML
                    /// animation: without this the eight bars keep advancing
                    /// their phase (and waking the render loop) after the
                    /// listing has finished. `visible` here is the column's
                    /// own flag, which is also false when another view mode is
                    /// active.
                    running: skeletonRows.visible
                }
            }
        }

        Flow {
            id: skeletonGrid

            visible: root.listingLoading && root.loadingLineVisible
                && root.viewMode === "grid"
                && root.model !== null && root.model.loaded === 0
            x: 16
            y: 16
            width: Math.max(0, parent.width - 32)
            spacing: 12
            z: 12
            Accessible.ignored: true

            Repeater {
                model: 12

                Shimmer {
                    required property int index
                    width: 128
                    height: 112
                    radius: Theme.radiusLg
                    running: skeletonGrid.visible
                }
            }
        }

        /// The column view is built the first time its mode is shown, and
        /// kept afterwards. The grid is built the same way unless the idle
        /// list already prewarmed it (`gridPrewarmTimer`). Both used to be
        /// instantiated up front, so every completion reset destroyed and
        /// recreated 177 delegates in views nobody could see
        /// (docs/decisions/listing-shell-costs.md §9).
        LazySurface {
            id: gridSurface
            anchors.fill: parent
            visible: root.viewMode === "grid"
            loadWhenShown: root.viewMode === "grid"
            surface: Component {
                FileGrid {
                    anchors.fill: parent
                    active: root.viewMode === "grid"
                    tab: root.tab
                    model: (root.viewMode === "grid" || root.gridUsed || root.gridPrewarm)
                        && root.searchModel === null && root.tab !== null
                        ? root.tab.listing : null
                    dpr: root.dpr
                    floatingBarActive: root.selectionCount > 0
                    dropTargetPath: root.dropTargetPath
                    dropBlockedIndex: root.dropBlockedRow
                    keyHandler: root.handleKey
                    renamePath: root.renamePath
                    renameOriginalName: root.renameOriginalName
                    renameExtension: root.renameExtension
                    renameIsDir: root.renameIsDir
                    renameError: root.renameError

                    onActivateRequested: function (path, isDir) {
                        root.activatePath(path, isDir)
                    }
                    onContextRequested: function (path, isDir, x, y) {
                        root.contextRequested(path, isDir, x, y)
                    }
                    onEmptyContextRequested: function (x, y) {
                        root.emptyContextRequested(x, y)
                    }
                    onSelectionChanged: root.selectionChanged()
                    onDragOutRequested: function (paths, mode) {
                        root.startDrag(paths, mode)
                    }
                    onInlineRenameRequested: function (path) {
                        root.requestRename(path)
                    }
                    onRenameDraftEdited: function (text) {
                        root.renameDraft = text
                        root.checkRename(text)
                    }
                    onRenameCommitRequested: root.commitRename()
                    onRenameCancelRequested: root.cancelRename()
                }
            }
        }

        LazySurface {
            id: columnSurface
            anchors.fill: parent
            visible: root.viewMode === "column"
            loadWhenShown: root.viewMode === "column"
            surface: Component {
                ColumnView {
                    anchors.fill: parent
                    tab: root.tab
                    dpr: root.dpr
                    floatingBarActive: root.selectionCount > 0
                    dropTargetPath: root.dropTargetPath
                    dropBlockedPath: root.dropBlockedPath
                    keyHandler: root.handleKey
                    renamePath: root.renamePath
                    renameOriginalName: root.renameOriginalName
                    renameExtension: root.renameExtension
                    renameIsDir: root.renameIsDir
                    renameError: root.renameError

                    onActivateRequested: function (path, isDir) {
                        root.activatePath(path, isDir)
                    }
                    onUpRequested: root.upRequested()
                    onContextRequested: function (path, isDir, x, y) {
                        root.contextRequested(path, isDir, x, y)
                    }
                    onEmptyContextRequested: function (x, y) {
                        root.emptyContextRequested(x, y)
                    }
                    onSelectionChanged: root.selectionChanged()
                    onDragOutRequested: function (paths, mode) {
                        root.startDrag(paths, mode)
                    }
                    onInlineRenameRequested: function (path) {
                        root.requestRename(path)
                    }
                    onRenameDraftEdited: function (text) {
                        root.renameDraft = text
                        root.checkRename(text)
                    }
                    onRenameCommitRequested: root.commitRename()
                    onRenameCancelRequested: root.cancelRename()
                }
            }
        }

        FileListMarquee {
            id: listMarquee
            fileList: root
            listView: list
        }

        EmptyState {
            anchors.fill: parent
            z: 30
            visible: root.emptyVisible
            title: root.emptyTitle
            hint: root.emptyHint
            primaryLabel: root.emptyPrimaryLabel
            secondaryLabel: root.emptySecondaryLabel
            onPrimaryClicked: {
                if (root.emptyIsSearch) {
                    if (root.emptyIsError || root.searchMode === "content")
                        root.clearSearchRequested()
                    else
                        root.contentSearchRequested()
                } else if (root.emptyIsFiltered) {
                    if (root.model !== null && root.model.instantFilter !== "")
                        root.closeInstantFilter()
                    ExplorerPrefs.resetFilters()
                } else if (root.emptyIsError) {
                    if (root.emptyIsMissing)
                        root.upRequested()
                    else if (root.emptyIsPermission && !root.remote
                             && root.tab !== null)
                        root.tab.listing.loadElevated()
                    else if (root.tab !== null)
                        root.tab.listing.reload()
                } else {
                    root.createFolderRequested()
                }
            }
            onSecondaryClicked: {
                if (root.emptyIsSearch) {
                    if (!root.emptyIsError && root.searchMode !== "content")
                        root.clearSearchRequested()
                } else if (root.emptyIsError) {
                    if (!root.emptyIsMissing) {
                        const detail = root.model !== null ? root.model.status : ""
                        root.toastRequested(Workspace.copyText(detail)
                            ? qsTr("错误详情已复制") : qsTr("无法写入剪贴板"))
                    }
                } else {
                    root.pasteIntoCurrent()
                }
            }
        }

        FileListInstantFilter {
            id: instantFilterBar
            fileList: root
        }
    }

    /// Files dragged in from the OS: dropping on a folder row targets that
    /// folder, anything else targets the directory on screen.
    DropArea {
        id: dropArea
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.topMargin: root.listingTop
        anchors.bottom: parent.bottom

        onEntered: function (drag) {
            root.dropSourcePaths = Workspace.localDropPaths(root.dropUrls(drag))
            if (!root.updateDropTarget(drag)) {
                // §6.2: refusing the drag outright would take the area out of
                // delivery, and with it every later position — the row could
                // never say why. Ignoring the action keeps the events coming
                // and puts the platform's no-drop cursor up.
                drag.accept(Qt.IgnoreAction)
                return
            }
            drag.accept(root.qtAction(root.dropAction))
        }

        onPositionChanged: function (drag) {
            if (!root.updateDropTarget(drag)) {
                drag.accept(Qt.IgnoreAction)
                return
            }
            drag.accept(root.qtAction(root.dropAction))
        }

        onExited: root.clearDrop()

        onDropped: function (drop) {
            // `clearDrop()` resets the `list<string>` property; snapshot first
            // or the transfer/link below receives an emptied list.
            const paths = root.dropSourcePaths.slice(0)
            const target = root.dropTargetPath
            const action = root.dropAction
            if (paths.length === 0 || target === "" || action === "") {
                // The platform already showed the no-drop cursor; refusing here
                // leaves every row untouched and lets the reason finish its
                // beat instead of vanishing with the ghost.
                drop.accepted = false
                root.dropSourcePaths = []
                root.dropTargetPath = ""
                root.dropAction = ""
                dragController.stopSpring()
                root.bounceDrop()
                return
            }
            root.clearDrop()

            drop.accept(root.qtAction(action))
            if (action === "link")
                Workspace.createShortcuts(paths, target)
            else
                Workspace.transferEntries(paths, target, action === "move")
            if (root.model !== null) {
                root.clearSelection()
                root.selectionChanged()
            }
        }

        Rectangle {
            id: dropPlate

            anchors.fill: parent
            visible: dropArea.containsDrag && root.dropTargetPath !== ""
            color: Theme.accentSoft
            radius: Theme.radiusMd

            Text {
                anchors.centerIn: parent
                readonly property string target:
                    (root.model !== null && root.dropTargetPath === root.model.path)
                        ? qsTr("此文件夹")
                        : String(root.dropTargetPath).split(/[\\/]/).pop()
                text: root.dropAction === "move"
                    ? qsTr("移动到 %1").arg(target)
                    : root.dropAction === "link"
                        ? qsTr("创建快捷方式到 %1").arg(target)
                        : qsTr("复制到 %1").arg(target)
                color: root.textColor
                font.pixelSize: Theme.typeBody
                textFormat: Text.PlainText
            }
        }

        /// The plate's own edge: the same solid accent frame the row under the
        /// pointer wears, so "this is where it lands" is one mark at both
        /// scales instead of a wash here and a frame there.
        Rectangle {
            anchors.fill: dropPlate
            visible: dropPlate.visible
            color: "transparent"
            radius: dropPlate.radius
            border.width: 2
            border.color: Theme.accent
        }

        /// §6.2: the reason a drag cannot land, drawn where the ghost's verb
        /// line would have said what it was about to do. The platform owns
        /// that image and cannot be re-lettered once a drag has started, so
        /// the sentence is the window's own and follows the pointer.
        Rectangle {
            id: dropReasonChip

            readonly property bool shown: root.dropBlockedReason !== ""
                && (dropArea.containsDrag || root.dropBounce)
            visible: shown
            x: Math.max(8, Math.min(dropArea.width - width - 8,
                                    root.dropPointerX + 14 + root.dropBounceOffset))
            y: Math.max(8, Math.min(dropArea.height - height - 8,
                                    root.dropPointerY + 18))
            width: chipText.implicitWidth + 20
            height: 26
            radius: Theme.radiusSm
            color: Theme.surfaceContainerHigh
            border.width: 1
            border.color: Theme.outlineVariant
            Accessible.ignored: true

            Text {
                id: chipText
                anchors.centerIn: parent
                text: root.dropBlockedReason
                color: Theme.ink
                font.pixelSize: Theme.typeCaption
                textFormat: Text.PlainText
            }
        }
    }

    Connections {
        target: root.tab !== null ? root.tab.listing : null

        /// The listing is about to clear its rows; the scroll position has to
        /// be read before the reset discards it.
        function onAboutToReload() {
            root.scrollPending = root.saveScroll()
            // A reload means the rows are about to be replaced: an open field
            // would be pointing at a path the next frame no longer contains.
            root.cancelRename()
        }

        /// Restore as soon as the batch holding the old viewport arrives.
        function onLoadedChanged() {
            root.restoreScroll()
        }
    }

    Connections {
        target: root.model

        function onPathChanged() {
            // A different directory invalidates the parked viewport even when
            // the list is detached and cannot see the reset itself.
            root.forgetParkedScroll()
        }

        function onFinishedChanged() {
            if (root.model === null || !root.model.finished)
                return
            // An operation that asked to reveal a row owns the viewport; its
            // position is where the user's new file is, not the old scroll.
            if (root.pendingFocus !== "") {
                root.scrollPending = false
                root.applyFocus()
                return
            }
            root.restoreScroll()
        }

        /// A worker sort applies after `aboutToReload` saved the position just
        /// before its reset, and this is the matching restore. Without it the
        /// list jumps to the top when a large listing finishes sorting, or
        /// when a column header starts a re-sort.
        function onSortApplied() {
            root.restoreScroll()
        }
    }
}
