pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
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

    property var tab: null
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
    readonly property int detailsWidth: {
        let used = 0
        for (let index = 0; index < shownColumns.length; index += 1)
            used += effectiveColumnWidth(shownColumns[index])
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
        default: return id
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
        const initial = String(seed)
        if (instantFilterInput.text !== initial)
            instantFilterInput.text = initial
        root.model.setInstantFilter(initial)
        Qt.callLater(function () {
            if (root.instantFilterOpen) {
                instantFilterInput.forceActiveFocus()
                instantFilterInput.cursorPosition = instantFilterInput.text.length
            }
        })
    }

    function closeInstantFilter(): void {
        root.instantFilterOpen = false
        instantFilterInput.text = ""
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
    readonly property var gridView: gridSurface.content
    readonly property var columnView: columnSurface.content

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

    /// A pressed row that could become a drag. The gesture becomes a native
    /// drag once it travels far enough; until then it is still a click.
    property bool dragArmed: false
    property bool dragStarted: false
    property real dragStartX: 0
    property real dragStartY: 0
    property list<string> dragPaths: []
    /// A native drag ran, so the release it ended with must not select a row.
    property bool suppressClick: false

    /// A file drag is hovering the listing: where it would land, and which
    /// action the source proposes. Empty when the drop is not allowed.
    property list<string> dropSourcePaths: []
    property string dropTargetPath: ""
    property string dropAction: ""
    /// The directory row the pointer is resting on during a file drag. After
    /// 600 ms it opens (§10.3); moving to another row restarts the wait.
    property string springPath: ""

    /// §6.2: a file drag is over the listing but cannot land here. The row
    /// under the pointer wears a dashed frame instead of the solid accent one
    /// a valid target gets, and the sentence the ghost's verb line gives way
    /// to rides the pointer. Both are empty when the drop is allowed.
    property string dropBlockedReason: ""
    property int dropBlockedRow: -1
    property real dropPointerX: 0
    property real dropPointerY: 0
    /// The release of a drag the listing refused: the reason holds for a beat
    /// and the chip springs back, so a refused drop is explained rather than
    /// silently swallowed.
    property bool dropBounce: false
    property real dropBouncePhase: 0
    readonly property real dropBounceOffset: dropBounce
        ? Math.sin(dropBouncePhase * Math.PI * 3) * 6 * (1 - dropBouncePhase) : 0

    /// A column header holding keyboard focus. Alt+←/→ resizes there, so the
    /// window keeps its history chords out of the way while one is focused.
    property var headerFocusCell: null
    readonly property bool headerFocused: headerFocusCell !== null

    Timer {
        id: springTimer
        interval: 600
        repeat: false
        onTriggered: {
            const path = root.springPath
            root.springPath = ""
            if (path !== "")
                root.navigateRequested(path)
        }
    }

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
        const view = root.viewMode === "grid" ? root.gridView
            : (root.viewMode === "list" ? list : null)
        if (view === null || view.height <= 0 || root.model.loaded <= 0)
            return
        const top = view.contentY + 2
        const bottom = view.contentY + view.height - 2
        // `indexAt` is exact but returns -1 over a section header or past the
        // last row. The arithmetic fallback over-approximates by the section
        // heights, which is fine: reading tags for a row just below the fold
        // is cheaper than a second request when it scrolls in.
        let first = view.indexAt(4, top)
        if (first < 0)
            first = view.indexAt(4, top + root.headerHeight + 2)
        if (first < 0)
            first = Math.max(0, Math.floor(top / root.rowHeight) - 2)
        let last = view.indexAt(4, bottom)
        if (last < 0)
            last = Math.min(root.model.loaded - 1,
                            Math.floor(bottom / root.rowHeight) + 1)
        if (last < first)
            last = first
        root.model.requestTags(first, last)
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
    /// selecting it first unless a modifier says the gesture is extending the
    /// selection instead.
    function prepareDrag(index: int, selected: bool, mouse: var): void {
        root.suppressClick = false
        root.dragArmed = false
        root.dragStarted = false
        root.dragPaths = []

        // Remote and archive entries are draggable too: the engine turns them
        // into Windows virtual files and extracts the bytes on drop.
        if (root.model === null || root.searchModel !== null || index < 0)
            return

        const path = root.pathAtIndex(index)
        if (path === "")
            return

        if (!selected && (mouse.modifiers & (Qt.ControlModifier | Qt.ShiftModifier)) === 0)
            root.handleClick(index, false, false)

        root.dragPaths = selected ? root.selectedPathList() : [path]
        root.dragStartX = mouse.x
        root.dragStartY = mouse.y
        root.dragArmed = true
    }

    /// Turns the armed press into a native drag once the pointer has moved
    /// far enough. `"any"` offers copy, move and link and lets the target
    /// choose; a held modifier pins the effect, like Explorer.
    function continueDrag(mouse: var): void {
        if (!root.dragArmed || root.dragStarted)
            return
        if ((mouse.buttons & Qt.LeftButton) === 0) {
            root.dragArmed = false
            return
        }
        const dx = mouse.x - root.dragStartX
        const dy = mouse.y - root.dragStartY
        if (Math.sqrt(dx * dx + dy * dy) < 6)
            return

        root.dragArmed = false
        root.dragStarted = true
        root.suppressClick = true
        // A `list<string>` property hands back its live JS sequence: assigning
        // `[]` to reset it also empties this alias, so take a snapshot first.
        const paths = root.dragPaths.slice(0)
        root.dragPaths = []
        if (paths.length > 0)
            root.startDrag(paths, root.dragOutMode(mouse.modifiers))
    }

    /// §10.3's ghost line: the verb and the count. `"any"` predicts a move,
    /// because that is the same-volume default the OS will apply for a drag
    /// that starts and lands in this window; a held modifier pins the verb.
    function dragVerdictText(mode: string, count: int): string {
        const verb = mode === "copy" ? qsTr("复制")
            : mode === "link" ? qsTr("创建快捷方式") : qsTr("移动")
        return qsTr("%1 %2 项").arg(verb).arg(count)
    }

    /// The one entry point for a file drag: the platform draws the ghost, the
    /// count badge and the verdict line from these numbers (§10.3).
    function startDrag(paths: list<string>, mode: string): void {
        if (paths.length === 0)
            return
        // A virtual drag can only copy or link; saying "move" over an archive
        // member or a server file would promise a delete that never happens.
        if (root.remote && mode === "any")
            mode = "copy"
        Workspace.startDragOut(paths, mode, String(Theme.accent), paths.length,
                              root.dragVerdictText(mode, paths.length),
                              String(Theme.ink), String(Theme.canvas))
    }

    function dragOutMode(modifiers: int): string {
        const ctrl = (modifiers & Qt.ControlModifier) !== 0
        const shift = (modifiers & Qt.ShiftModifier) !== 0
        if ((modifiers & Qt.AltModifier) !== 0 || (ctrl && shift))
            return "link"
        if (ctrl)
            return "copy"
        if (shift)
            return "move"
        return "any"
    }

    function dropUrls(drag: var): list<string> {
        const urls = []
        for (let index = 0; index < drag.urls.length; index += 1)
            urls.push(String(drag.urls[index]))
        return urls
    }

    function dropActionName(action: int): string {
        if (action & Qt.LinkAction)
            return "link"
        if (action & Qt.MoveAction)
            return "move"
        if (action & Qt.CopyAction)
            return "copy"
        return "copy"
    }

    function qtAction(name: string): int {
        return name === "move" ? Qt.MoveAction
            : name === "link" ? Qt.LinkAction : Qt.CopyAction
    }

    function parentPath(path: string): string {
        const text = String(path).replace(/[\\/]+$/, "")
        const index = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        if (index < 0)
            return ""
        let parent = text.substring(0, index)
        if (/^[a-zA-Z]:$/.test(parent))
            parent += text.charAt(index)
        return parent
    }

    /// A drop URL arrives as a forward-slash path (`QUrl.toLocalFile()`),
    /// while the model speaks native separators. Compare a canonical key so a
    /// self-drop and a same-folder copy are refused on Windows too.
    function dropPathKey(path: string): string {
        let text = String(path)
        if (text === "")
            return ""
        if (Qt.platform.os === "windows") {
            text = text.replace(/\\/g, "/").toLowerCase()
            if (text.startsWith("//?/"))
                text = text.substring(4)
        }
        text = text.replace(/\/+$/, "")
        return text === "" ? "/" : text
    }

    /// A folder cannot move or copy into a directory below itself, including
    /// a target reached by spring-loading or a Miller column while dragging.
    function isInside(path: string, ancestor: string): bool {
        const childKey = root.dropPathKey(path)
        const parentKey = root.dropPathKey(ancestor)
        if (childKey === "" || parentKey === "" || childKey === parentKey)
            return false
        return parentKey === "/" ? childKey.startsWith("/")
            : childKey.startsWith(parentKey + "/")
    }

    /// A copy or move into the folder the sources already live in would only
    /// duplicate the rows on screen; a mixed batch still has something to
    /// transfer. A link drop into the same folder is a normal operation —
    /// that is where shortcutting a file next to itself lands.
    function canDrop(paths: list<string>, destination: string, action: string): bool {
        if (paths.length === 0 || destination === "")
            return false
        const destinationKey = root.dropPathKey(destination)
        let allHere = true
        for (let index = 0; index < paths.length; index += 1) {
            if (root.dropPathKey(paths[index]) === destinationKey
                    || root.isInside(destination, paths[index]))
                return false
            if (root.dropPathKey(root.parentPath(paths[index])) !== destinationKey)
                allHere = false
        }
        return action === "link" || !allHere
    }

    /// The folder under `x`,`y`: a directory row is the target, anything else
    /// (a file row, the empty area) means the directory on screen.
    function dropTargetAt(x: real, y: real): string {
        if (root.model === null || root.model.path === "")
            return ""
        if (root.viewMode === "grid")
            return gridView !== null ? gridView.dropDirectoryAt(x, y) : root.model.path
        if (root.viewMode === "column")
            return root.model.path
        const index = list.indexAt(x, list.contentY + y)
        if (index >= 0 && root.model.isDirectoryAt(index))
            return root.model.pathAt(index)
        return root.model.path
    }

    /// The row under a drag point, in the same geometry `dropTargetAt` uses.
    /// Miller columns report -1: a column is a pane, not a row.
    function dropRowAt(x: real, y: real): int {
        if (root.model === null)
            return -1
        if (root.viewMode === "grid")
            return gridView !== null ? gridView.indexAtPoint(x, y) : -1
        if (root.viewMode === "column")
            return -1
        return list.indexAt(x, list.contentY + y)
    }

    /// Why the drag under the pointer cannot land, in the words the row and
    /// the chip show. It mirrors `canDrop`'s refusals one by one, so the
    /// sentence can never promise a drop the model would then refuse.
    function dropBlockedText(target: string, action: string): string {
        if (root.searchModel !== null)
            return qsTr("搜索结果不支持拖放")
        if (root.dropSourcePaths.length === 0)
            return qsTr("无法识别拖入的项目")
        if (target === "")
            return qsTr("这里没有可放置的文件夹")
        const targetKey = root.dropPathKey(target)
        for (let index = 0; index < root.dropSourcePaths.length; index += 1) {
            if (root.dropPathKey(root.dropSourcePaths[index]) === targetKey)
                return qsTr("不能放到自身")
            if (root.isInside(target, root.dropSourcePaths[index]))
                return qsTr("不能放到子文件夹中")
        }
        if (action !== "link") {
            let allHere = true
            for (let index = 0; index < root.dropSourcePaths.length; index += 1) {
                if (root.dropPathKey(root.parentPath(root.dropSourcePaths[index])) !== targetKey)
                    allHere = false
            }
            if (allHere)
                return qsTr("已在该文件夹中")
        }
        return qsTr("不能放在这里")
    }

    function updateDropTarget(drag: var): bool {
        root.dropPointerX = drag.x
        root.dropPointerY = drag.y
        if (root.searchModel !== null) {
            root.dropTargetPath = ""
            root.dropAction = ""
            root.dropBlockedReason = root.dropBlockedText("", "")
            root.dropBlockedRow = -1
            return false
        }
        const target = root.dropTargetAt(drag.x, drag.y)
        const action = root.dropActionName(drag.proposedAction)
        if (!root.canDrop(root.dropSourcePaths, target, action)) {
            root.dropTargetPath = ""
            root.dropAction = ""
            root.springPath = ""
            springTimer.stop()
            // The row and the reason are what the refused drag shows instead
            // of a target; the area keeps receiving moves so they can follow
            // the pointer.
            root.dropBlockedReason = root.dropBlockedText(target, action)
            root.dropBlockedRow = root.dropRowAt(drag.x, drag.y)
            return false
        }
        root.dropBlockedReason = ""
        root.dropBlockedRow = -1
        root.dropTargetPath = target
        root.dropAction = action
        root.armSpring(target)
        return true
    }

    /// §10.3's spring-loaded folder: a drag that rests on a directory row for
    /// 600 ms opens it, and the ghost keeps following the pointer in the new
    /// folder. The timer is keyed to the row, so sliding across a row of
    /// folders never accumulates — only staying still opens something.
    function armSpring(target: string): void {
        if (root.model === null || root.searchModel !== null
                || target === "" || target === root.model.path) {
            root.springPath = ""
            springTimer.stop()
            return
        }
        if (target !== root.springPath) {
            root.springPath = target
            springTimer.restart()
        }
    }

    function clearDrop(): void {
        springTimer.stop()
        root.springPath = ""
        root.dropSourcePaths = []
        root.dropTargetPath = ""
        root.dropAction = ""
        // A refused drop keeps its reason and its row for the beat the bounce
        // lasts — the platform sends the leave that follows a drop straight
        // away, and without this the explanation would never be read.
        if (root.dropBounce)
            return
        root.dropBlockedReason = ""
        root.dropBlockedRow = -1
    }

    /// §6.2: the release of a drag the listing refused. The reason holds for a
    /// beat and the chip springs back toward the row it was over.
    function bounceDrop(): void {
        root.dropBounce = true
        root.dropBouncePhase = 0
        if (Theme.motion)
            dropBounceAnimation.restart()
        else
            root.dropBouncePhase = 1
        dropBounceTimer.restart()
    }

    Timer {
        id: dropBounceTimer
        interval: 900
        repeat: false
        onTriggered: {
            root.dropBounce = false
            root.dropBlockedReason = ""
            root.dropBlockedRow = -1
        }
    }

    NumberAnimation {
        id: dropBounceAnimation
        target: root
        property: "dropBouncePhase"
        from: 0
        to: 1
        duration: 420
        easing.type: Theme.motionEaseEffects
        running: false
    }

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

    component SortCaret: Shape {
        id: caret

        property bool ascending: true
        property color tint: Theme.ink

        width: 7
        height: 4
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeWidth: -1
            fillColor: caret.tint
            startX: 0
            startY: caret.ascending ? 4 : 0
            PathLine { x: 7; y: caret.ascending ? 4 : 0 }
            PathLine { x: 3.5; y: caret.ascending ? 0 : 4 }
        }
    }

    component SortHeader: Item {
        id: cell

        property string label: ""
        property string sortKey: ""
        property string columnId: ""
        property bool alignRight: false
        /// How far the label sits inside a left-aligned cell. The name header
        /// uses it to line its label up with the row's name text while its hit
        /// area still starts over the icon column, the way Explorer's does.
        property int labelInset: 0
        /// The air on the cell's trailing edge, matching the values below.
        property int gutter: 0
        readonly property bool active: ExplorerPrefs.sortKey === cell.sortKey

        signal clicked()

        /// §6.2: a header is a keyboard stop of its own. Hover is no longer
        /// the only way to reach the resize strip — focus paints the same
        /// divider the pointer does, and Alt+←/→ moves it by a step. The
        /// window keeps its history chords away while one is focused.
        activeFocusOnTab: true
        onActiveFocusChanged: {
            if (cell.activeFocus)
                root.headerFocusCell = cell
            else if (root.headerFocusCell === cell)
                root.headerFocusCell = null
        }

        Accessible.role: Accessible.Button
        Accessible.name: qsTr("按%1排序").arg(cell.label)
        Accessible.description: cell.columnId !== ""
            ? qsTr("Alt+左右方向键调整列宽") : ""
        Accessible.onPressAction: cell.clicked()

        Keys.onPressed: function (event) {
            if ((event.modifiers & Qt.AltModifier) !== 0
                    && cell.columnId !== ""
                    && (event.key === Qt.Key_Left || event.key === Qt.Key_Right)) {
                const step = event.key === Qt.Key_Right ? 8 : -8
                root.setColumnWidth(cell.columnId,
                                    root.effectiveColumnWidth(cell.columnId) + step,
                                    false)
                event.accepted = true
                return
            }
            if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter
                    || event.key === Qt.Key_Space) {
                cell.clicked()
                event.accepted = true
            }
        }

        /// The keyboard cursor's ring. The pointer has the hover wash; focus
        /// needs a mark of its own or Alt+←/→ would resize an unmarked column.
        Rectangle {
            anchors.fill: parent
            anchors.margins: 1
            radius: Theme.radiusSm
            color: "transparent"
            border.width: 2
            border.color: Theme.accent
            visible: cell.activeFocus
            Accessible.ignored: true
        }

        /// The divider on the trailing edge. The label's own click area is
        /// inset so a drag to resize never also sorts.
        Rectangle {
            id: divider
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Theme.ruleWidth(root.dpr)
            /// A column rule inside a 32 dp header is a second edge next to the
            /// one the header already has; the resize strip's cursor is the
            /// affordance. Painted while the strip is under the pointer or the
            /// header holds keyboard focus — hover is not the only entrance.
            visible: (dividerMouse.containsMouse || cell.activeFocus)
                && cell.columnId !== ""
            color: Theme.hairline
        }

        MouseArea {
            id: dividerMouse
            /// A drag strip between two columns. Resizing is a pointer gesture with
            /// no keyboard path, so a name here would announce a button that cannot
            /// be pressed from the keyboard.
            Accessible.ignored: true
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: 7
            cursorShape: Qt.SplitHCursor
            hoverEnabled: true
            preventStealing: true
            property real pressX: 0
            property real pressWidth: 0
            onPressed: function (mouse) {
                dividerMouse.pressWidth = cell.width
                dividerMouse.pressX = cell.mapToItem(null, mouse.x, mouse.y).x
            }
            onPositionChanged: function (mouse) {
                if (!pressed || cell.columnId === "")
                    return
                const x = cell.mapToItem(null, mouse.x, mouse.y).x
                root.setColumnWidth(cell.columnId,
                                    dividerMouse.pressWidth + (x - dividerMouse.pressX),
                                    true)
            }
            onReleased: {
                if (cell.columnId !== "" && root.columnOverrides[cell.columnId] !== undefined)
                    root.setColumnWidth(cell.columnId,
                                        root.columnOverrides[cell.columnId], false)
            }
            onCanceled: {
                if (cell.columnId !== "" && root.columnOverrides[cell.columnId] !== undefined)
                    root.setColumnWidth(cell.columnId,
                                        root.columnOverrides[cell.columnId], false)
            }
            onDoubleClicked: {
                if (cell.columnId !== "")
                    root.autoFitColumn(cell.columnId)
            }
        }

        Row {
            anchors.left: cell.alignRight ? undefined : parent.left
            anchors.right: cell.alignRight ? parent.right : undefined
            anchors.leftMargin: cell.alignRight ? 0 : cell.labelInset
            anchors.rightMargin: cell.alignRight ? cell.gutter : 0
            anchors.verticalCenter: parent.verticalCenter
            /// Right-aligned columns keep their label's right edge on the same
            /// rule as the values below; the caret hangs to its left instead
            /// of pushing the label off that rule.
            layoutDirection: cell.alignRight ? Qt.RightToLeft : Qt.LeftToRight
            spacing: 5

            Text {
                text: cell.label
                color: cell.active ? Theme.ink
                    : (headerMouse.containsMouse ? Theme.inkSecondary : Theme.inkTertiary)
                font.pixelSize: Theme.typeCaption
                font.weight: Font.Medium
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }

            SortCaret {
                anchors.verticalCenter: parent.verticalCenter
                visible: cell.active
                ascending: ExplorerPrefs.sortOrder === "asc"
                tint: Theme.ink
            }
        }

        MouseArea {
            id: headerMouse
            /// The cell itself is the accessible button now — it is what takes
            /// keyboard focus — so this surface is only its pointer half.
            Accessible.ignored: true
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: cell.clicked()
        }
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    Rectangle {
        id: columnHeader
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: root.headerHeight
        visible: root.listHeaderVisible
        /// The head band is one tonal step below the rows: the labels are the
        /// table's legend, and a band separates them from the first row without
        /// a second rule.
        color: Theme.surfaceContainerLow

        /// The column track shares the row cap, so a heading never floats
        /// over blank background to the right of the rows it labels.
        Item {
            id: headerTrack
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: root.tableWidth

            HoverHandler {
                id: headerHover
            }

            readonly property int totalRows: list.count
            readonly property bool allSelected: headerTrack.totalRows > 0
                && root.selectionCount >= headerTrack.totalRows
            readonly property bool someSelected: root.selectionCount > 0
                && !headerTrack.allSelected

            // Progressive-disclosure select-all checkbox: quiet until the
            // pointer hovers the header, the box is focused, or a selection
            // is active, so idle listings stay clean and uncluttered.
            Rectangle {
                id: headerSelectAll
                x: 16
                anchors.verticalCenter: parent.verticalCenter
                width: 16
                height: 16
                radius: Theme.radiusXs
                z: 4
                visible: headerHover.hovered || headerSelectAll.activeFocus
                    || root.selectionCount > 0 || selectAllMouse.containsMouse
                opacity: headerTrack.allSelected || headerTrack.someSelected
                    || selectAllMouse.containsMouse || headerSelectAll.activeFocus
                    ? 1 : 0.72
                color: (headerTrack.allSelected || headerTrack.someSelected)
                    ? Theme.accent : "transparent"
                border.width: headerSelectAll.activeFocus ? 2 : 1
                border.color: (headerTrack.allSelected || headerTrack.someSelected
                    || headerSelectAll.activeFocus)
                    ? Theme.accent : Theme.outline

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                activeFocusOnTab: headerTrack.totalRows > 0 || activeFocus
                Accessible.role: Accessible.CheckBox
                Accessible.name: qsTr("全选")
                Accessible.checkable: true
                Accessible.checked: headerTrack.allSelected
                Accessible.onPressAction: {
                    if (headerTrack.allSelected)
                        root.clearSelection()
                    else
                        root.selectAll()
                }
                Keys.onSpacePressed: {
                    if (headerTrack.allSelected)
                        root.clearSelection()
                    else
                        root.selectAll()
                }
                Keys.onReturnPressed: {
                    if (headerTrack.allSelected)
                        root.clearSelection()
                    else
                        root.selectAll()
                }

                Glyph {
                    anchors.centerIn: parent
                    width: 10
                    height: 10
                    visible: headerTrack.allSelected || headerTrack.someSelected
                    kind: headerTrack.allSelected ? "check" : "minus"
                    dpr: root.dpr
                    tint: Theme.inkOnAccent
                }

                ToolTip {
                    text: headerTrack.allSelected ? qsTr("取消全选") : qsTr("全选 (Ctrl+A)")
                }

                MouseArea {
                    id: selectAllMouse
                    anchors.fill: parent
                    anchors.margins: -4
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        if (headerTrack.allSelected)
                            root.clearSelection()
                        else
                            root.selectAll()
                    }
                }
            }

            SortHeader {
                id: nameHeader
                anchors.left: parent.left
                anchors.leftMargin: 16
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: Math.max(0, detailsHeader.x - 8 - x)
                label: qsTr("名称")
                labelInset: 26
                sortKey: "name"
                onClicked: root.applySort("name")
            }

            /// The details columns are one right-anchored row, so their
            /// order, widths and visibility come from the directory's layout
            /// instead of four anchor rules that have to be edited together.
            Row {
                id: detailsHeader
                x: root.detailsLeft
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                spacing: 0

                Repeater {
                    model: root.shownColumns

                    SortHeader {
                        required property string modelData
                        width: root.effectiveColumnWidth(modelData)
                        height: detailsHeader.height
                        label: root.columnLabel(modelData)
                        sortKey: modelData
                        alignRight: modelData !== "type"
                        gutter: root.columnGutter
                        columnId: modelData
                        onClicked: root.applySort(modelData)
                    }
                }
            }
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(root.dpr)
            color: root.hairline
        }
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
                cellToolTip.hide()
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

            delegate: Item {
                id: row

                required property int index
                required property string fileName
                required property string filePath
                required property string relativePath
                required property string sizeText
                required property bool isDir
                required property bool hidden
                /// The read-only attribute, the one permission fact the
                /// listing already carries per row.
                required property bool readOnly
                required property string iconSource
                required property string category
                required property string extension
                required property string thumbnailSource
                /// `added`, `modified`, `untracked`, or empty when the file is
                /// clean. The search model answers empty for every row.
                required property string gitStatus
                required property bool createdFallback
                required property string tagNames
                required property string tagColors
                required property string groupLabel
                /// §7.1.6: the type label Rust already resolved.
                required property string typeName
                /// Epoch stamps for the relative modified/created labels.
                required property double modifiedAt
                required property double createdAt
                /// A contiguous selection block rounds only its outer corners
                /// (§6.4.2); a delegate cannot see its neighbours on its own.
                required property bool previousSelected
                required property bool nextSelected
                required property bool selected
                /// A symlink whose target no longer resolves. The listing
                /// pipeline decided this once while it had the path in hand.
                required property bool brokenLink
                /// The Windows Files On-Demand state (`pinned`, `unpinned`,
                /// `offline`, `online`), empty for a local file. It comes from
                /// the attribute mask the enumeration already read, so the
                /// badge costs no extra system call.
                required property string cloudState
                required property int treeDepth
                required property bool treeExpanded
                required property bool treeLoading
                required property string compareStatus

                readonly property real treeIndent: root.treeActive
                    ? (16 + Math.min(row.treeDepth * 16, Math.max(0, root.nameColumnWidth - 96))) : 0
                readonly property string compareLabel: row.compareStatus === "onlyLeft"
                    ? qsTr("仅左侧")
                    : (row.compareStatus === "onlyRight" ? qsTr("仅右侧")
                        : (row.compareStatus === "newer" ? qsTr("较新")
                            : (row.compareStatus === "older" ? qsTr("较旧")
                                : (row.compareStatus === "diffHash" ? qsTr("内容不同") : ""))))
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

                onEditingChanged: if (row.editing) root.activeRenameIndent = row.treeIndent

                /// The row stops at the column track's cap; ListView leaves the
                /// rest of the viewport as background, exactly like the
                /// Tauri shell's Windows-style detail view.
                width: root.tableWidth
                height: root.rowHeight
                /// A cut row stays legible but reads as pending (§7.1.7).
                opacity: row.isCut ? 0.4 : 1

                property bool reusing: false
                property bool pooled: false
                property bool externalIconReady: false

                onIconSourceChanged: if (ExplorerPrefs.iconStyle === "system" && !row.showThumbnail) row.externalIconReady = false
                onThumbnailSourceChanged: if (row.showThumbnail) row.externalIconReady = false

                ListView.onPooled: {
                    row.pooled = true
                    row.reusing = true
                    cellToolTip.hide()
                    if (row.editing)
                        root.cancelRename()
                }
                ListView.onReused: {
                    row.pooled = false
                    row.reusing = true
                    Qt.callLater(function () {
                        if (row !== null)
                            row.reusing = false
                    })
                }

                readonly property bool dropTarget: root.dropTargetPath !== ""
                    && row.isDir && row.filePath === root.dropTargetPath
                /// §6.2: a drag is over this row and the listing refuses it.
                readonly property bool dropBlocked: root.dropBlockedRow === row.index
                /// §10.4: this row's name cell is the field. The flag is the
                /// single source for the label, the field and the mouse area,
                /// so a recycled delegate cannot keep a stale editor.
                readonly property bool editing: root.renamePath !== ""
                    && row.filePath === root.renamePath
                readonly property bool current: list.currentIndex === row.index
                readonly property bool focusedCursor: list.activeFocus
                    && root.keyboardCursor && row.current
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
                /// §7.1.7: a cut row stays in place at 40%.
                readonly property bool isCut: root.cutSet[row.filePath] === true
                /// §7.1.7: the states the listing can prove without another
                /// syscall. A read-only row has no write permission; a broken
                /// link has lost its target. Both get the warning dot and a
                /// short explanation at the end of the row.
                readonly property string warningText: row.brokenLink
                    ? qsTr("链接已失效")
                    : (row.readOnly ? qsTr("只读，无写入权限") : "")
                readonly property bool transferring: root.transferSet[row.filePath] === true
                readonly property bool cloudPath: row.transferring
                    && /^(cloud|webdav|webdavs|sftp|ftp|smb):\/\//i.test(row.filePath)
                /// §6.3.2: at most one 8 dp status mark on the glyph, in the
                /// order that matters most. The full explanation is in the row
                /// suffix, so the mark only has to be a second channel.
                readonly property string statusMark: row.brokenLink
                    ? "broken" : (row.readOnly ? "locked"
                        : (row.cloudState !== "" ? "cloud"
                            : (row.transferring ? (row.cloudPath ? "cloud" : "busy") : "")))
                /// §7.1.7: the new or just-pasted row is highlighted once.
                readonly property bool flash: root.flashPath !== ""
                    && root.flashPath === row.filePath
                readonly property bool measuring: row.isDir && row.selected
                    && root.measuringSizes
                readonly property list<string> tagColorsList: row.tagColors !== ""
                    ? row.tagColors.split(",") : root.emptyList
                readonly property list<string> tagNamesList: root.showTagsCol && row.tagNames !== ""
                    ? row.tagNames.split(", ") : root.emptyList
                readonly property int tagDotCount: Math.min(3, row.tagColorsList.length)
                readonly property real tagDotsWidth: row.tagDotCount === 0 ? 0
                    : row.tagDotCount * 6 + (row.tagDotCount - 1) * 3 + 8
                readonly property bool hasPath: (root.searchModel !== null
                    || (root.tab !== null && root.tab.listing !== null
                        && root.tab.listing.flattened))
                    && row.relativePath !== "" && row.relativePath !== row.fileName
                /// §7.1.3: the stem keeps the name, the extension is a second
                /// run at 12 dp/400 so the two never merge into one ellipsis.
                readonly property bool separateExtension: ExplorerPrefs.showExtensions
                    && row.extension !== ""
                readonly property string stemText: {
                    if (!row.separateExtension)
                        return root.displayName(row.fileName, row.extension)
                    const suffix = "." + row.extension
                    return row.fileName.endsWith(suffix)
                        ? row.fileName.slice(0, -suffix.length) : row.fileName
                }
                readonly property string extensionText: row.separateExtension
                    ? "." + row.extension : ""
                readonly property real nameBudget: Math.max(0,
                    nameCell.width - row.tagDotsWidth - (row.hasPath ? 104 : 0))
                readonly property real extWidth: row.separateExtension
                    ? (1 + root.extensionAdvance(row.extensionText)) : 0
                readonly property real stemBudget: Math.max(0, row.nameBudget - row.extWidth)
                readonly property bool truncated: {
                    if (!row.separateExtension)
                        return false
                    if (row.stemBudget <= 0)
                        return row.stemText.length > 0
                    if (row.stemText.length * (Theme.typeRow * 2) <= row.stemBudget)
                        return false
                    return Shell.measureAdvance(row.stemText, Theme.typeRow, 450, Theme.uiFamily) > row.stemBudget
                }
                /// A stem below the rule's 14 characters elides as one string
                /// rather than keeping a two-character fragment of it.
                readonly property bool singleString: row.truncated
                    && row.separateExtension && row.stemText.length < 14
                readonly property string stemDisplay: {
                    if (!row.separateExtension || row.singleString)
                        return root.displayName(row.fileName, row.extension)
                    if (!row.truncated)
                        return row.stemText
                    return root.middleElide(row.fileName, row.stemText,
                                            row.extensionText)
                }

                /// The row, not the four cells inside it: a listing read cell
                /// by cell is unlistenable, and the selection state lives on
                /// the row. Press is the double click, so a reader has the same
                /// one gesture a pointer does.
                Accessible.role: Accessible.ListItem
                Accessible.name: root.displayName(row.fileName, row.extension)
                Accessible.description: Localize.typeName(row.typeName)
                    + (row.warningText !== "" ? " · " + row.warningText : "")
                    + (row.transferring ? " · " + qsTr("正在传输") : "")
                Accessible.selectable: true
                Accessible.selected: row.selected
                Accessible.onPressAction: root.handleActivate(row.index)

                /// Hover is the 8 % on-surface state layer, selection a
                /// `secondaryContainer` block inset from the row's edges, and
                /// the drop target / flash / focus cursor share this plate so
                /// ordinary rows allocate one background Rectangle instead of four.
                Rectangle {
                    id: rowMask
                    /// With the GPU layer on, ordinary selected rows are
                    /// painted by `rowSelectionLayer`; only transient states
                    /// (hover, drag, flash, keyboard ring, compare wash) keep
                    /// their per-delegate QML plate.
                    visible: !root.gpuRowLayer
                        || row.dropTarget || row.focusedCursor || row.flash
                        || (!row.selected
                            && (rowHover.containsMouse || row.compareLabel !== ""))
                    anchors.fill: parent
                    anchors.leftMargin: 6
                    anchors.rightMargin: 6
                    anchors.topMargin: !row.dropTarget && row.selected && row.previousSelected
                        ? -root.selectionBleed : 1
                    anchors.bottomMargin: !row.dropTarget && row.selected && row.nextSelected
                        ? -root.selectionBleed : 1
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

                /// §6.2: the row a drag cannot land on. The frame is dashed
                /// where a valid target's is solid, so "no" reads from the
                /// edge's shape and not from its colour alone. Mounted only on
                /// the one row under the pointer.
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

                /// §7.1.1: 16 dp left pad, an 18 dp icon, 8 dp to the name.
                /// Built-in cached `fileglyph://` stays a direct Image (no extra
                /// `FileIcon` wrapper or unused `knownFolder` Loader at 18 dp);
                /// thumbnails and system icons load on demand in `externalIconLoader`.
                Item {
                    id: treeDisclosure
                    x: Math.max(8, row.treeIndent - 8)
                    width: 20
                    height: parent.height
                    visible: root.treeActive && row.isDir
                    z: 5
                    Accessible.ignored: true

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
                            ? qsTr("折叠文件夹 %1").arg(row.fileName)
                            : qsTr("展开文件夹 %1").arg(row.fileName)
                        onPressed: function (mouse) {
                            mouse.accepted = true
                        }
                        onClicked: function (mouse) {
                            mouse.accepted = true
                            if (root.tab !== null && root.tab.listing !== null)
                                root.tab.listing.toggleTreeExpand(row.index)
                        }
                        onDoubleClicked: function (mouse) {
                            mouse.accepted = true
                        }
                    }
                }

                Image {
                    id: glyphIcon
                    x: 16 + row.treeIndent
                    width: root.rowGlyphPixelEdge / Math.max(1, root.dpr)
                    height: width
                    anchors.verticalCenter: parent.verticalCenter
                    /// `wanted` is the row's own decision; `visible` also flips
                    /// whenever an ancestor (an inactive tab, the window) hides
                    /// the tree. `source` follows `wanted` so a hidden tab does
                    /// not blank and reload every glyph on the way back.
                    readonly property bool wanted: (row.showThumbnail
                        || ExplorerPrefs.iconStyle === "system") ? !row.externalIconReady : true
                    visible: wanted
                    source: wanted ? root.rowFileGlyphUrl(row.category, row.isDir) : ""
                    sourceSize.width: root.rowGlyphPixelEdge
                    sourceSize.height: root.rowGlyphPixelEdge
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
                        sourceSize.width: Math.round((row.showThumbnail ? 36 : 18) * root.dpr)
                        sourceSize.height: Math.round((row.showThumbnail ? 36 : 18) * root.dpr)
                        fillMode: row.showThumbnail ? Image.PreserveAspectCrop : Image.PreserveAspectFit
                        asynchronous: true
                        smooth: true
                        onStatusChanged: row.externalIconReady = (status === Image.Ready)
                        Component.onDestruction: row.externalIconReady = false
                    }
                }

                /// 600 ms spring-loaded folder countdown ring during file drag.
                /// Loaded only on the single hovered folder row so idle rows
                /// pay zero memory or GPU cost.
                Loader {
                    id: springRingLoader
                    anchors.centerIn: glyphIcon
                    width: glyphIcon.width + 8
                    height: glyphIcon.height + 8
                    z: 3
                    active: row.isDir && root.springPath !== ""
                        && root.springPath === row.filePath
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
                            duration: springTimer.interval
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

                /// §6.3.2's status mark: loaded only on rows that actually have a
                /// broken-link, lock, cloud or transfer status (~99% stay unloaded).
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
                            dpr: root.dpr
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
                            dpr: root.dpr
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

                /// Measuring a directory's size is a background operation;
                /// the row that started it shows a 12 dp spinner (§7.1.7).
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

                /// The name cell (§7.1.3): stem at 13 dp/450 in ink, a 1 dp
                /// gap, the extension at 12 dp/400 in `inkTertiary`, then up to
                /// three tag dots and — in a search — the relative path.
                Row {
                    id: nameCell
                    x: 42 + row.treeIndent
                    width: Math.max(0, detailsRow.x - 8 - x
                        - (rowTrailing.visible ? rowTrailing.width + 6 : 0))
                    height: parent.height
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 0
                    /// The in-row field takes this box over (§10.4); painting
                    /// the stem under it as well would double the name.
                    visible: !row.editing

                    Text {
                        id: stemLabel
                        height: nameCell.height
                        width: row.singleString
                            ? row.nameBudget
                            : Math.min(implicitWidth, row.stemBudget)
                        verticalAlignment: Text.AlignVCenter
                        /// §7.2: a search marks the matched run with an accent
                        /// wash; the listing keeps plain text, which is both
                        /// cheaper and the shape the row was designed around.
                        text: root.highlightNeedle !== ""
                            ? root.highlighted(row.stemDisplay) : row.stemDisplay
                        color: row.hidden ? Theme.inkTertiary : Theme.ink
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeRow
                        font.weight: 450
                        font.italic: row.category === "link"
                        textFormat: root.highlightNeedle !== ""
                            ? Text.StyledText : Text.PlainText
                        /// Backstop only: the rule's 8 + … + 6 candidate is
                        /// usually short enough; when it is not, Qt's middle
                        /// elide keeps the same shape.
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

                /// §7.1.7's warning suffix: a warning dot and a short
                /// explanation, between the name and the details columns so
                /// the columns stay aligned with their header.
                Row {
                    id: rowTrailing
                    anchors.right: detailsRow.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 6
                    visible: (row.compareLabel !== "" || row.warningText !== "") && !row.editing
                    Accessible.ignored: true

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
                            font.pixelSize: 10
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

                /// A symbolic link is marked at the end of the row (§6.1.6),
                /// loaded only for symlink rows so ordinary rows allocate zero Glyphs.
                Loader {
                    x: root.tableWidth - 16
                    width: 12
                    height: 12
                    anchors.verticalCenter: parent.verticalCenter
                    active: row.category === "link"
                    visible: active
                    Accessible.ignored: true

                    sourceComponent: Glyph {
                        anchors.fill: parent
                        kind: "external"
                        dpr: root.dpr
                        tint: row.brokenLink ? Theme.danger : Theme.inkTertiary
                        Accessible.ignored: true
                    }
                }

                /// The details columns, right-anchored in the order the
                /// header paints them (`size`, `type`, `modified`, `created`,
                /// `tags`). Fixed column items avoid per-row Repeater + 16
                /// Loaders while keeping identical layout and accessibility.
                Row {
                    id: detailsRow
                    x: root.detailsLeft
                    anchors.verticalCenter: parent.verticalCenter
                    height: parent.height
                    spacing: 0

                    /// §7.1.4: size — right-aligned, tabular.
                    Text {
                        id: sizeCell
                        visible: root.showSizeCol
                        width: root.sizeColWidth
                        height: detailsRow.height
                        rightPadding: root.columnGutter
                        horizontalAlignment: Text.AlignRight
                        verticalAlignment: Text.AlignVCenter
                        text: root.showSizeCol ? row.sizeText : ""
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        Accessible.ignored: true
                    }

                    /// Type + git status letter (§7.1.6).
                    Item {
                        id: typeCell
                        visible: root.showTypeCol
                        width: root.typeColWidth
                        height: detailsRow.height

                        Row {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.rightMargin: root.columnGutter
                            anchors.verticalCenter: parent.verticalCenter
                            spacing: 6

                            Text {
                                width: Math.min(implicitWidth,
                                    Math.max(0, typeCell.width - root.columnGutter
                                        - (row.hasGitStatus ? 18 : 0)))
                                text: root.showTypeCol ? Localize.typeName(row.typeName) : ""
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

                    /// Modified: relative label, right-aligned, tabular (§7.1.4).
                    Text {
                        id: modifiedCell
                        visible: root.showModifiedCol
                        width: root.modifiedColWidth
                        height: detailsRow.height
                        rightPadding: root.columnGutter
                        horizontalAlignment: Text.AlignRight
                        verticalAlignment: Text.AlignVCenter
                        text: root.showModifiedCol ? root.relativeTime(row.modifiedAt) : ""
                        color: Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        Accessible.ignored: true
                    }

                    /// Created: relative label, right-aligned, tabular (§7.1.4).
                    Text {
                        id: createdCell
                        visible: root.showCreatedCol
                        width: root.createdColWidth
                        height: detailsRow.height
                        rightPadding: root.columnGutter
                        horizontalAlignment: Text.AlignRight
                        verticalAlignment: Text.AlignVCenter
                        text: root.showCreatedCol
                            ? (row.createdAt ? root.relativeTime(row.createdAt) : "—") : ""
                        color: row.createdFallback ? Theme.inkTertiary : Theme.inkSecondary
                        font.pixelSize: Theme.typeCaption
                        font.features: { "tnum": 1 }
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        Accessible.ignored: true
                    }

                    /// Tags: at most two outline capsules and a remainder count (§7.1.2).
                    Item {
                        id: tagsCell
                        visible: root.showTagsCol
                        width: root.tagsColWidth
                        height: detailsRow.height

                        Row {
                            anchors.fill: parent
                            anchors.leftMargin: 4
                            anchors.rightMargin: root.columnGutter
                            spacing: 4

                            Rectangle {
                                visible: root.showTagsCol && row.tagNamesList.length > 0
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
                                visible: root.showTagsCol && row.tagNamesList.length > 1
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
                                visible: root.showTagsCol && row.tagNamesList.length > 2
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

                function updateCellTooltip(mouseX: real): void {
                    if (mouseX < detailsRow.x) {
                        cellToolTip.hide()
                        return
                    }
                    let cursorX = detailsRow.x
                    if (root.showSizeCol) {
                        if (mouseX < cursorX + root.sizeColWidth) {
                            cellToolTip.hide()
                            return
                        }
                        cursorX += root.sizeColWidth
                    }
                    if (root.showTypeCol) {
                        if (mouseX < cursorX + root.typeColWidth) {
                            cellToolTip.hide()
                            return
                        }
                        cursorX += root.typeColWidth
                    }
                    if (root.showModifiedCol) {
                        if (mouseX < cursorX + root.modifiedColWidth) {
                            cellToolTip.scheduleFor(modifiedCell, root.fullTimestamp(row.modifiedAt))
                            return
                        }
                        cursorX += root.modifiedColWidth
                    }
                    if (root.showCreatedCol) {
                        if (mouseX < cursorX + root.createdColWidth) {
                            cellToolTip.scheduleFor(createdCell, root.fullTimestamp(row.createdAt))
                            return
                        }
                        cursorX += root.createdColWidth
                    }
                    if (root.showTagsCol && mouseX < cursorX + root.tagsColWidth) {
                        if (row.tagNames !== "")
                            cellToolTip.scheduleFor(tagsCell, row.tagNames)
                        else
                            cellToolTip.hide()
                        return
                    }
                    cellToolTip.hide()
                }

                MouseArea {
                    id: rowHover
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    cursorShape: ExplorerPrefs.singleClickOpen
                        ? Qt.PointingHandCursor : Qt.ArrowCursor
                    /// The field owns the row while it is open: a press inside
                    /// it belongs to the text cursor, not to selection.
                    enabled: !row.editing
                    onPressed: function (mouse) {
                        cellToolTip.hide()
                        root.keyboardCursor = false
                        if (mouse.button === Qt.LeftButton)
                            root.prepareDrag(row.index, row.selected, mouse)
                    }
                    onPositionChanged: function (mouse) {
                        root.continueDrag(mouse)
                        if (!root.dragStarted)
                            row.updateCellTooltip(mouse.x)
                    }
                    onExited: cellToolTip.hide()
                    onReleased: root.dragArmed = false
                    onCanceled: root.dragArmed = false
                    onClicked: function (mouse) {
                        if (mouse.button === Qt.LeftButton && root.suppressClick) {
                            root.suppressClick = false
                            return
                        }
                        if (mouse.button === Qt.RightButton) {
                            if (!row.selected)
                                root.handleClick(row.index, false, false)
                            const point = row.mapToItem(null, mouse.x, mouse.y)
                            root.contextRequested(row.filePath, row.isDir, point.x, point.y)
                            return
                        }
                        const ctrl = (mouse.modifiers & Qt.ControlModifier) !== 0
                        const shift = (mouse.modifiers & Qt.ShiftModifier) !== 0
                        root.handleClick(row.index, ctrl, shift)
                        if (ExplorerPrefs.singleClickOpen && !ctrl && !shift)
                            root.handleActivate(row.index)
                    }
                    onDoubleClicked: function (mouse) {
                        if (mouse.button === Qt.LeftButton && !ExplorerPrefs.singleClickOpen)
                            root.handleActivate(row.index)
                    }
                }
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

                sourceComponent: Item {
                    id: renameBox
                    anchors.fill: parent

                    /// The selection the field opens with: the stem only, so
                    /// typing replaces the name but keeps `.qml`/`.rs`/`.png`.
                    function openField(): void {
                        if (root.renamePath === "")
                            return
                        const fileName = root.renameOriginalName
                        renameInput.text = fileName
                        root.renameDraft = fileName
                        root.checkRename(fileName)
                        const shown = ExplorerPrefs.showExtensions
                            && root.renameExtension !== "" && !root.renameIsDir
                        const stemLength = shown
                            ? fileName.length - root.renameExtension.length - 1
                            : fileName.length
                        renameInput.forceActiveFocus()
                        renameInput.select(0, Math.max(1, stemLength))
                    }

                    Component.onCompleted: Qt.callLater(renameBox.openField)

                    Connections {
                        target: root
                        function onRenamePathChanged() {
                            if (root.renamePath !== "")
                                Qt.callLater(renameBox.openField)
                        }
                    }

                    Rectangle {
                        id: renameWell
                        x: 0
                        /// The conflict hint sits to the right of the field, so
                        /// the field yields it the same room a warning suffix
                        /// would take. Otherwise the z:4 well paints over the
                        /// text and the red border is all the user sees.
                        width: Math.max(0, parent.width
                            - (renameErrorText.visible ? renameErrorText.width + 8 : 0))
                        height: Theme.controlSm
                        anchors.verticalCenter: parent.verticalCenter
                        radius: Theme.radiusSm
                        color: Theme.field
                        border.width: 2
                        border.color: root.renameError !== "" ? Theme.danger : Theme.accent

                        TextInput {
                            id: renameInput

                            anchors.fill: parent
                            anchors.leftMargin: 5
                            anchors.rightMargin: 5
                            verticalAlignment: TextInput.AlignVCenter
                            color: Theme.ink
                            selectionColor: Theme.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeBody
                            selectByMouse: true
                            clip: true
                            text: ""

                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("重命名 %1").arg(root.renameOriginalName)

                            onTextEdited: {
                                root.renameDraft = text
                                root.checkRename(text)
                            }
                            onAccepted: root.commitRename()
                            /// A click outside the field confirms what is typed,
                            /// the way a file manager's rename always has; Escape
                            /// is the one gesture that discards it.
                            onActiveFocusChanged: {
                                if (!activeFocus && root.renamePath !== "")
                                    root.commitRename()
                            }

                            Keys.onEscapePressed: root.cancelRename()
                            Keys.onReturnPressed: root.commitRename()
                            Keys.onEnterPressed: root.commitRename()
                        }
                    }

                    /// §10.4: the conflict is reported before Enter, in the row's
                    /// own trailing gap. It replaces the warning suffix, which the
                    /// rename is about to change anyway.
                    Text {
                        id: renameErrorText
                        visible: root.renameError !== ""
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: root.renameError
                        color: Theme.danger
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                        /// Never take more than the trailing half of the name cell:
                        /// the field the user is typing in has to stay usable.
                        width: Math.min(implicitWidth, Math.max(0, parent.width * 0.45))
                        /// The hint is the explanation for the field's red border;
                        /// it has to paint above that border rather than under it.
                        z: 5
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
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
            id: cellToolTip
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

            visible: root.loadingLineVisible && root.viewMode === "list"
            x: 0
            y: 0
            width: root.contentWidth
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

        /// Rubber-band selection over the detail list. The overlay sits above
        /// the rows so a drag that began on empty space keeps receiving moves
        /// over them; a press that began on a row is handed down instead.
        MouseArea {
            id: listMarquee
            /// As in the grid: the marquee is the picture of a drag, not a target.
            Accessible.ignored: true
            anchors.fill: parent
            z: 20
            acceptedButtons: Qt.LeftButton
            visible: root.viewMode === "list"
            preventStealing: true
            // The band can be dragged past the pane's edge; the listing's own
            // clip is the boundary it should stop at.
            clip: true

            property bool active: false
            property real startX: 0
            property real startY: 0
            property real startContentY: 0
            property real pointerX: 0
            property real pointerY: 0
            /// Ctrl was held when the drag began: the band extends the
            /// selection rather than replacing it. The model snapshots the
            /// base itself.
            property bool keptBase: false
            /// The row range the last move applied. A pointer that stays inside
            /// the same rows must not rebuild the selection: a drag emits moves
            /// far faster than the rows under it change.
            property int appliedFirstRow: -2
            property int appliedLastRow: -2
            property bool appliedInBand: false

            Timer {
                interval: 16
                repeat: true
                running: listMarquee.active
                onTriggered: {
                    const margin = 28
                    if (listMarquee.pointerY < margin)
                        list.contentY = Math.max(0, list.contentY - 12)
                    else if (listMarquee.pointerY > list.height - margin)
                        list.contentY = Math.max(0, Math.min(
                            list.contentHeight - list.height, list.contentY + 12))
                    else
                        return
                    listMarquee.apply()
                }
            }

            function apply() {
                if (!active || root.model === null)
                    return
                // Rows stop at the column track's edge, so the band has to
                // cross that box horizontally as well: dragging over the blank
                // area right of the columns selects nothing.
                const left = Math.min(startX, pointerX)
                const right = Math.max(startX, pointerX)
                const inBand = right > 0 && left < root.tableWidth
                let firstRow = -1
                let lastRow = -1
                if (inBand) {
                    const currentContent = list.contentY + pointerY
                    const top = Math.min(startContentY, currentContent)
                    const bottom = Math.max(startContentY, currentContent)
                    // `indexAt` rather than row arithmetic: a section header
                    // is taller than a row, and dividing the content offset
                    // by the row height would drift one row per section.
                    firstRow = list.indexAt(4, top + 2)
                    if (firstRow < 0)
                        firstRow = list.indexAt(4, top + root.headerHeight + 2)
                    lastRow = list.indexAt(4, bottom - 2)
                    if (lastRow < 0)
                        lastRow = list.indexAt(4, bottom - root.rowHeight)
                    if (firstRow < 0)
                        firstRow = 0
                    if (lastRow < 0)
                        lastRow = root.model.loaded - 1
                    firstRow = Math.max(0, firstRow)
                    lastRow = Math.min(root.model.loaded - 1, lastRow)
                }
                if (inBand === appliedInBand && firstRow === appliedFirstRow
                        && lastRow === appliedLastRow)
                    return
                appliedInBand = inBand
                appliedFirstRow = firstRow
                appliedLastRow = lastRow

                // One call for the whole band. The model holds the selection
                // the drag started from and the rows it already covered, so
                // the move sets flags instead of shipping paths across.
                if (inBand && lastRow >= firstRow)
                    root.model.marqueeCells(firstRow, 0, lastRow, 0, 1)
                else
                    root.model.marqueeCells(-1, -1, -1, -1, 1)
                root.selectionChanged()
            }

            onPressed: function (mouse) {
                if (root.model === null || root.searchModel !== null) {
                    mouse.accepted = false
                    return
                }
                const index = list.indexAt(mouse.x, list.contentY + mouse.y)
                if (index >= 0) {
                    mouse.accepted = false
                    return
                }
                root.keyboardCursor = false
                list.forceActiveFocus()
                keptBase = (mouse.modifiers & Qt.ControlModifier) !== 0
                root.model.beginMarquee(keptBase)
                startX = mouse.x
                startY = mouse.y
                startContentY = list.contentY + mouse.y
                pointerX = mouse.x
                pointerY = mouse.y
                active = true
                appliedInBand = false
                appliedFirstRow = -2
                appliedLastRow = -2
                // A plain drag starts from an empty selection, and the press is
                // what clears it — before the first move reaches the model.
                if (!keptBase)
                    root.selectionChanged()
                mouse.accepted = true
            }

            onPositionChanged: function (mouse) {
                if (!active)
                    return
                pointerX = mouse.x
                pointerY = mouse.y
                apply()
            }

            onReleased: {
                if (!active)
                    return
                const width = Math.abs(pointerX - startX)
                const height = Math.abs(list.contentY + pointerY - startContentY)
                active = false
                root.model.endMarquee()
                // A drag that never travelled is a click in the empty space
                // below the rows, which clears the selection.
                if (width < 4 && height < 4 && !keptBase) {
                    root.clearSelection()
                    root.selectionChanged()
                }
            }

            onCanceled: {
                active = false
                if (root.model !== null)
                    root.model.endMarquee()
            }

            Rectangle {
                visible: listMarquee.active
                // The band follows the pointer in both axes. A fixed
                // full-width plate jumped to the columns' edge on the first
                // pixel of the drag, which read as the bar animating on its
                // own rather than as the rectangle the user was drawing.
                x: Math.min(listMarquee.startX, listMarquee.pointerX)
                y: Math.max(0, Math.min(listMarquee.startContentY,
                                         list.contentY + listMarquee.pointerY) - list.contentY)
                width: Math.abs(listMarquee.pointerX - listMarquee.startX)
                height: Math.max(0, Math.abs(list.contentY + listMarquee.pointerY
                                             - listMarquee.startContentY))
                color: Theme.accentSoft
                border.width: 1
                border.color: Theme.accent
                radius: Theme.radiusSm
            }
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

        Rectangle {
            id: instantFilterBar

            visible: root.searchModel === null && root.model !== null
                && (root.instantFilterOpen || root.model.instantFilter !== "")
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.margins: 12
            height: 36
            z: 35
            radius: Theme.radiusMd
            color: Theme.raised
            border.width: 1
            border.color: instantFilterInput.activeFocus ? Theme.accent : Theme.hairline

            Row {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 8
                spacing: 8

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: "/"
                    color: Theme.accent
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeBody
                    font.weight: Font.Bold
                    Accessible.ignored: true
                }

                TextInput {
                    id: instantFilterInput
                    width: Math.max(80, parent.width - 140)
                    anchors.verticalCenter: parent.verticalCenter
                    color: root.textColor
                    selectionColor: Theme.accentSoft
                    selectedTextColor: root.textColor
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeBody
                    clip: true
                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("即时过滤当前目录")

                    Text {
                        anchors.fill: parent
                        verticalAlignment: Text.AlignVCenter
                        visible: instantFilterInput.text === ""
                        text: qsTr("即时过滤（支持文件名与拼音首字母）…")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeCaption
                        elide: Text.ElideRight
                        Accessible.ignored: true
                    }

                    onTextEdited: {
                        if (root.model !== null && root.searchModel === null)
                            root.model.setInstantFilter(text)
                    }
                    Keys.onEscapePressed: root.closeInstantFilter()
                    Keys.onReturnPressed: {
                        const idx = root.cursorIndex()
                        if (idx >= 0)
                            root.handleActivate(idx)
                        else
                            root.takeFocus()
                    }
                    Keys.onEnterPressed: {
                        const idx = root.cursorIndex()
                        if (idx >= 0)
                            root.handleActivate(idx)
                        else
                            root.takeFocus()
                    }
                    Keys.onDownPressed: {
                        root.takeFocus()
                        if (root.model !== null && root.model.loaded > 0 && root.cursorIndex() < 0)
                            root.model.selectOnly(0)
                    }
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.model !== null
                        ? qsTr("%n 项", "", root.model.loaded)
                        : ""
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    Accessible.ignored: true
                }

                Item {
                    width: 24
                    height: 24
                    anchors.verticalCenter: parent.verticalCenter
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("关闭即时过滤")
                    Accessible.onPressAction: root.closeInstantFilter()

                    Glyph {
                        anchors.centerIn: parent
                        kind: "close"
                        width: 12
                        height: 12
                        tint: closeFilterMouse.containsMouse ? root.textColor : Theme.inkTertiary
                    }

                    MouseArea {
                        id: closeFilterMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        Accessible.ignored: true
                        onClicked: root.closeInstantFilter()
                    }
                }
            }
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
                springTimer.stop()
                root.springPath = ""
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
