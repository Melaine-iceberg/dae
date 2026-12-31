pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The navigation column: the five places people reach for, then extra places
// and favourites, volumes, network storage and cloud accounts. The
// trash is parked at the bottom, where a bin belongs, instead of sharing a
// header with the overview. `SidebarModel` decides the order and resolves the
// rows; this file decides what a row looks like and where a click goes.
Item {
    id: root

    property bool dark: true
    property string material: "none"
    property string activePath: ""
    property bool trashActive: false
    property int trashCount: 0
    property bool remoteActive: false
    property real dpr: Screen.devicePixelRatio

    /// The volume tree expansion lives on the sidebar, not in the delegate:
    /// ListView recycles delegates, and a collapsed-then-restored volume must
    /// come back expanded. `volumeRevision` exists only to make the delegate's
    /// binding re-evaluate when the map is replaced.
    property var expandedVolumes: ({})
    /// Volumes whose tree has been opened at least once. The loader stays
    /// alive after a collapse, so the model keeps the folders the user had
    /// expanded and reopening a volume is instant instead of re-reading its
    /// root and flashing the loading line.
    property var openedVolumes: ({})
    property int volumeRevision: 0

    signal navigateRequested(string path)
    signal trashRequested()
    /// A tag row was clicked. The shell turns this into a `tag:` search.
    signal tagActivated(string name)
    /// A saved search was clicked: the shell restores its query and filters.
    signal savedSearchActivated(string id)
    /// The remove mark on a saved search was clicked.
    signal savedSearchRemoveRequested(string id)
    signal addRequested(string kind)
    signal restorePlacesRequested()
    /// An unmounted volume row was clicked: mount its device, then the shell
    /// opens the mount point the workspace reports.
    signal mountRequested(string device)
    /// A locked encrypted volume row was clicked: prompt for its passphrase,
    /// then unlock and mount it.
    signal unlockRequested(string device, string label)
    signal contextRequested(string kind, string path, string device, bool mounted,
                            bool removable, string volumeState, bool canLock,
                            string label, real x, real y)
    /// A row's trailing quick action ran (§A5). The id is a verb the row's
    /// context menu offers as well, so the shell resolves it through the same
    /// table and hover is never the only way to reach it.
    signal quickActionRequested(string id, string path)
    /// A discovered server was clicked. The shell pre-fills the connect dialog
    /// with protocol, host and port; credentials stay the user's to type.
    signal discoveredActivated(string protocol, string host, string port)
    /// A folder row could not be expanded. The window owns the toast.
    signal errorRequested(string message)
    signal shelfCopyHereRequested(var paths)
    signal shelfMoveHereRequested(var paths)
    signal shelfCompressRequested(var paths)
    signal shelfBulkRenameRequested(var paths)

    /// A folder drag is hovering the favorites group, which is the add target.
    /// Set by the section header and the empty hint row, so both light while
    /// the pointer is over them.
    property bool favoriteDropActive: false

    /// §7.3.2: folded groups, remembered across launches. The value is the
    /// same comma-separated list the preference stores, so there is one
    /// spelling of "Pinned is folded" in the process.
    readonly property list<string> emptyList: []
    readonly property list<string> foldedSections: {
        const raw = ExplorerPrefs.foldedSidebarSections
        return raw === "" ? root.emptyList : raw.split(",")
    }

    function isFolded(section: string): bool {
        if (section === "")
            return false
        return root.foldedSections.indexOf(section) >= 0
    }

    /// Folds or unfolds a group and persists the whole list. The order is the
    /// sidebar's own section order, so the stored value is stable.
    function toggleSection(section: string): void {
        if (section === "")
            return
        const next = root.foldedSections.slice()
        const at = next.indexOf(section)
        if (at >= 0)
            next.splice(at, 1)
        else
            next.push(section)
        ExplorerPrefs.setString("foldedSidebarSections", next.join(","))
        // A folded group cannot hold the cursor; move it to the header's row.
        if (list.currentIndex >= 0 && root.isFolded(root.sectionAtRow(list.currentIndex)))
            list.currentIndex = -1
    }

    /// The section of a row, asked of the model rather than of a delegate:
    /// folded rows have no delegate to ask.
    function sectionAtRow(row: int): string {
        if (!sidebarModel || row < 0 || row >= list.count)
            return ""
        return sidebarModel.sectionAt(row)
    }

    readonly property string trashLabel: Qt.platform.os === "osx"
        ? qsTr("废纸篓") : qsTr("回收站")

    readonly property color panelColor: Theme.backdropTint(material, dark, true)

    /// mDNS answers, as the bridge publishes them. Empty until the first scan
    /// finishes; a malformed string is treated as "nothing found" rather than
    /// breaking the column.
    readonly property var discovered: {
        const raw = NetworkDiscovery.servicesJson
        if (!raw || raw === "[]")
            return []
        try {
            return JSON.parse(raw)
        } catch (error) {
            return []
        }
    }

    property string dropTargetPath: ""

    SidebarModel {
        id: sidebarModel
    }

    function pathEquals(left: string, right: string): bool {
        if (left === "" || right === "")
            return false
        let a = left.replace(/[\\/]+$/, "")
        let b = right.replace(/[\\/]+$/, "")
        if (Qt.platform.os === "windows") {
            a = a.toLowerCase()
            b = b.toLowerCase()
        }
        return a === b
    }

    /// A mounted volume's name is its label, or the mount's own name when the
    /// model had to fall back; an unmounted one has no mount point, so its
    /// capacity is the only handle it has — the same "476 GB Volume" GNOME
    /// Files shows.
    function volumeTitle(row: var): string {
        if (!row.isVolume || row.name !== "")
            return row.name
        if (row.volumeState === "locked")
            return row.detail !== "" ? qsTr("%1 加密卷").arg(row.detail) : qsTr("加密卷")
        if (row.volumeState !== "")
            return root.stateLabel(row.volumeState)
        if (row.detail !== "")
            return qsTr("%1 卷").arg(row.detail)
        return qsTr("未挂载的卷")
    }

    /// The second line of an unmounted volume: why it cannot be opened.
    /// A mapped drive whose server is unreachable and a locked BitLocker
    /// volume keep a row, so the reason has to be named instead of "未挂载".
    function stateLabel(state: string): string {
        if (state === "locked")
            return qsTr("已锁定")
        if (state === "disconnected")
            return qsTr("未连接")
        return qsTr("未挂载")
    }

    function volumeExpanded(path: string): bool {
        return volumeRevision >= 0 && expandedVolumes[path] === true
    }

    function volumeOpened(path: string): bool {
        return volumeRevision >= 0 && openedVolumes[path] === true
    }

    function toggleVolume(path: string): void {
        if (path === "")
            return
        const next = ({})
        for (const key in expandedVolumes)
            next[key] = expandedVolumes[key]
        const opening = next[path] !== true
        if (opening)
            next[path] = true
        else
            delete next[path]
        expandedVolumes = next
        if (opening) {
            const opened = ({})
            for (const key in openedVolumes)
                opened[key] = openedVolumes[key]
            opened[path] = true
            openedVolumes = opened
        }
        volumeRevision += 1
    }

    /// §8.3: where F6 puts focus when the ring reaches the sidebar. The list
    /// holds the keyboard cursor, so focus goes there rather than to the pane.
    property bool discoveryExpanded: true
    property bool savedExpanded: true
    property bool tagsExpanded: true
    readonly property int rowStep: Theme.densityRow(Theme.rowDefault)
    /// Keep at least ~3 rows (or 35% of the sidebar) for the primary list so
    /// bottom-stacked sections cannot crush Pinned/Disks on short windows.
    readonly property int bottomSectionBudget: {
        const minMain = Math.min(root.height, Math.max(root.rowStep * 3, Math.round(root.height * 0.35)))
        const fixedChrome = trashArea.height + shelfArea.height
        return Math.max(root.rowStep * 2, root.height - minMain - fixedChrome - 12)
    }

    function takeFocus(): void {
        list.forceActiveFocus()
    }

    /// Moves the keyboard cursor by one row. A negative index means "nothing is
    /// under the cursor yet", which is why the first ↓ starts at 0 rather than
    /// at 1 — otherwise the first press after tabbing in would skip a row.
    /// Rows inside a folded group are stepped over: a cursor nobody can see is
    /// a cursor nobody can use.
    function moveCursor(delta: int): void {
        if (list.count === 0)
            return
        let index = list.currentIndex
        if (index < 0)
            index = delta > 0 ? -1 : list.count
        const step = delta > 0 ? 1 : -1
        let next = index + delta
        while (next >= 0 && next < list.count
                && root.isFolded(root.sectionAtRow(next)))
            next += step
        if (next < 0 || next >= list.count)
            return
        list.currentIndex = next
        list.positionViewAtIndex(next, ListView.Contain)
    }

    /// Runs the row under the cursor through the same branch the pointer uses.
    function activateCursor(): void {
        const item = list.currentItem
        // qmllint disable missing-property
        if (item !== null && item.activate !== undefined)
            item.activate()
        // qmllint enable missing-property
    }

    /// → opens a volume's tree, ← closes it. On any other row the key does
    /// nothing: a sidebar has no depth to walk into.
    function unfoldCursor(open: bool): void {
        const item = list.currentItem
        // qmllint disable missing-property
        if (item === null || item.isVolume !== true)
            return
        if (root.volumeExpanded(item.path) === open)
            return
        root.toggleVolume(item.path)
        // qmllint enable missing-property
    }

    function sectionLabel(value: string): string {
        switch (value) {
        case "Pinned": return qsTr("已固定")
        case "Disks": return Qt.platform.os === "osx" ? qsTr("宗卷") : qsTr("磁盘")
        case "Network Storage": return qsTr("网络存储")
        case "Cloud Storage": return qsTr("云存储")
        default: return value
        }
    }

    /// `name` comes from `SidebarModel`; translating only the built-in places
    /// and action rows keeps a favourite entry named "文档" intact.
    function rowLabel(name: string): string {
        switch (name) {
        case "Home": return qsTr("主目录")
        case "Desktop": return qsTr("桌面")
        case "Documents": return qsTr("文档")
        case "Downloads": return qsTr("下载")
        case "Pictures": return qsTr("图片")
        case "Music": return qsTr("音乐")
        case "Videos": return qsTr("视频")
        case "Connect network storage…": return qsTr("连接网络存储…")
        case "Add cloud account…": return qsTr("添加网盘账户…")
        case "Drop folders here to favorite them": return qsTr("将文件夹拖到这里固定")
        case "Restore hidden places": return qsTr("恢复隐藏的位置")
        default: return name
        }
    }

    function detailLabel(value: string): string {
        const count = /^(\d+) items?$/.exec(value)
        if (count)
            return qsTr("%n 项", "", Number(count[1]))
        const hidden = /^(\d+) hidden$/.exec(value)
        if (hidden)
            return qsTr("已隐藏 %n 项", "", Number(hidden[1]))
        return value
    }

    /// The model names a row's mark; this table is the one place that decides
    /// which drawn glyph that name becomes. A favourite is a star, a disk is a
    /// drive, and a WSL distro is a network location because that is how it is
    /// reached.
    function glyphKind(icon: string): string {
        switch (icon) {
        case "home": return "home"
        case "desktop": return "desktop"
        case "documents": return "documents"
        case "downloads": return "downloads"
        case "pictures": return "pictures"
        case "music": return "music"
        case "videos": return "videos"
        case "star": return "star"
        case "disk": return "drive"
        case "wsl": return "network"
        case "server": return "network"
        case "cloud": return "cloud"
        case "add": return "plus"
        case "eye": return "eye"
        default: return "file"
        }
    }

    /// A folder drag lands here from the listing or Explorer. Only local
    /// folders are pinned; `addFavoritePaths` drops the rest.
    function dropFavorites(drag: var): void {
        const paths = Workspace.localDropPaths(drag.urls)
        if (paths.length === 0) {
            drag.accepted = false
            return
        }
        drag.accept(Qt.CopyAction)
        Workspace.addFavoritePaths(paths)
        root.favoriteDropActive = false
    }

    /// Accepts a file drag for one destination and lights that row.
    function armDrop(path: string, drag: var): void {
        root.dropTargetPath = path
        drag.accept(Qt.MoveAction)
    }

    Component.onCompleted: {
        sidebarModel.refresh()
        // One probe per process: a second window reuses the answer and lets
        // the header's refresh affordance ask again.
        if (!NetworkDiscovery.scanned)
            NetworkDiscovery.refresh()
    }

    Connections {
        target: Workspace

        function onFavoritesChanged() {
            sidebarModel.refresh()
        }

        function onPlacesChanged() {
            sidebarModel.refresh()
        }

        function onVolumesChanged() {
            sidebarModel.refresh()
        }

        function onConnectionsChanged() {
            sidebarModel.refresh()
        }
    }

    Rectangle {
        anchors.fill: parent
        color: root.panelColor

        Rectangle {
            anchors.right: parent.right
            width: Theme.ruleWidth(Screen.devicePixelRatio)
            height: parent.height
            color: Theme.hairline
        }
    }

    ListView {
        id: list

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: discoveryArea.top
        anchors.topMargin: 8
        model: sidebarModel
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        spacing: 0
        section.property: "section"
        section.criteria: ViewSection.FullString

        ScrollBar {
            target: list
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.rightMargin: 2
        }

        /// The sidebar is a list of destinations, so the keyboard walks it the
        /// way the pointer does: ↑↓ move the cursor, ↵ opens, → and ← unfold
        /// and fold a volume. Until now the column answered only to a mouse,
        /// which left every place it offers out of reach of the keyboard.
        activeFocusOnTab: true
        currentIndex: -1

        Keys.onUpPressed: function (event) {
            root.moveCursor(-1)
            event.accepted = true
        }
        Keys.onDownPressed: function (event) {
            root.moveCursor(1)
            event.accepted = true
        }
        Keys.onReturnPressed: function (event) {
            root.activateCursor()
            event.accepted = true
        }
        Keys.onEnterPressed: function (event) {
            root.activateCursor()
            event.accepted = true
        }
        Keys.onRightPressed: function (event) {
            root.unfoldCursor(true)
            event.accepted = true
        }
        Keys.onLeftPressed: function (event) {
            root.unfoldCursor(false)
            event.accepted = true
        }

        /// Focus lands on the row the pointer last used, not on the first one:
        /// a keyboard user who tabbed in from the listing wants to keep their
        /// place, and the selected row is that place.
        onActiveFocusChanged: {
            if (!activeFocus || currentIndex >= 0 || count === 0)
                return
            for (let index = 0; index < count; index += 1) {
                const item = itemAtIndex(index)
                // The delegate's `focused` is declared on its anonymous Item
                // type, which qmllint cannot see through `itemAtIndex`.
                // qmllint disable missing-property
                if (item !== null && item.focused === true) {
                    currentIndex = index
                    return
                }
            }
            currentIndex = 0
        }

        section.delegate: Item {
            id: sectionRow

            required property string section

            readonly property bool pinnedSection: section === "Pinned"
            readonly property bool lit: pinnedSection && root.favoriteDropActive
            readonly property bool folded: root.isFolded(sectionRow.section)

            width: ListView.view.width
            height: 32

            /// The header is the fold control (§7.3.2): one click closes the
            /// group, the next opens it, and the state is remembered.
            Accessible.role: Accessible.Button
            Accessible.name: root.sectionLabel(sectionRow.section)
            Accessible.description: sectionRow.folded
                ? qsTr("已折叠，点击展开") : qsTr("已展开，点击折叠")
            Accessible.onPressAction: root.toggleSection(sectionRow.section)

            Rectangle {
                x: 8
                y: 2
                width: parent.width - 16
                height: parent.height - 4
                radius: Theme.radiusSm
                color: sectionRow.lit ? Theme.accentSoft
                    : (headerMouse.containsMouse ? Theme.hover : "transparent")
                Accessible.ignored: true

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Glyph {
                id: foldMark
                x: 20
                width: 12
                height: 12
                anchors.verticalCenter: parent.verticalCenter
                kind: "chevronRight"
                rotation: sectionRow.folded ? 0 : 90
                dpr: root.dpr
                tint: sectionRow.pinnedSection && sectionRow.lit
                    ? Theme.accent
                    : (headerMouse.containsMouse ? Theme.inkSecondary : Theme.inkTertiary)
                Accessible.ignored: true

                Behavior on rotation {
                    enabled: Theme.motion
                    SpringAnimation {
                        spring: Theme.springSpatialFast
                        damping: Theme.dampSpatialFast
                        epsilon: 0.5
                    }
                }
            }

            Text {
                x: 40
                anchors.verticalCenter: parent.verticalCenter
                text: root.sectionLabel(sectionRow.section)
                color: parent.lit ? Theme.accent
                    : (headerMouse.containsMouse ? Theme.inkSecondary : Theme.inkTertiary)
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            Text {
                anchors.right: parent.right
                anchors.rightMargin: 18
                anchors.verticalCenter: parent.verticalCenter
                visible: parent.lit && parent.pinnedSection
                text: qsTr("松开以固定")
                color: Theme.accent
                font.pixelSize: Theme.typeMicro
                textFormat: Text.PlainText
            }

            MouseArea {
                id: headerMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.toggleSection(sectionRow.section)
            }

            /// The group header is the favorites drop target while the group
            /// has rows; the empty hint row carries one when it does not.
            DropArea {
                anchors.fill: parent
                keys: ["text/uri-list"]
                enabled: parent.pinnedSection

                onEntered: function (drag) {
                    root.favoriteDropActive = true
                    drag.accept(Qt.CopyAction)
                }
                onPositionChanged: function (drag) {
                    root.favoriteDropActive = true
                    drag.accept(Qt.CopyAction)
                }
                onExited: {
                    if (parent.pinnedSection)
                        root.favoriteDropActive = false
                }
                onDropped: function (drop) {
                    root.dropFavorites(drop)
                }
            }
        }

        delegate: Item {
            id: row

            /// The click handler and the keyboard cursor both address the row
            /// by index. Qt Quick only injects `index` into a delegate that
            /// declares it, so without this the assignment below threw before
            /// `activate()` ran and every row in the column was unclickable.
            required property int index
            required property string name
            required property string path
            required property string kind
            required property string detail
            required property string icon
            required property bool isDir
            /// The block device an unmounted volume row can mount.
            required property string device
            /// False for a device that is present but has no mount point yet.
            required property bool mounted
            /// Removable media, the gate for eject. It has to be declared: a
            /// qualified `row.removable` finds no such property on the item and
            /// answers undefined, so every drive would read as fixed.
            required property bool removable
            /// A volume whose mount refuses writes; the row says so.
            required property bool readOnly
            /// True when a mounted encrypted volume can be unmounted and locked.
            required property bool canLock
            /// Why an unmounted volume cannot be opened: "locked" or
            /// "disconnected", empty otherwise. The role is named
            /// `volumeState` because a delegate cannot declare `state`: that
            /// name belongs to `Item`, and the row would then read the item's
            /// own empty state and call every volume plain "未挂载".
            required property string volumeState
            /// NTFS, APFS, ext4… Empty for everything that is not a volume.
            required property string fileSystem
            /// 0..1 for a sized volume, negative for an unsized network/GVfs
            /// mount, 0 for everything else.
            required property real fill
            /// Injected by the ListView from `section.property`; the fold state
            /// is per group, so every row has to know its own.
            required property string section

            /// §7.3.2: a folded group keeps its header and gives up its rows.
            /// Height 0 rather than `visible: false` so the ListView's own
            /// geometry stays consistent while a section is closed.
            readonly property bool folded: root.isFolded(row.section)

            readonly property bool isVolume: row.kind === "volume"
            readonly property bool treeOpen: row.isVolume && row.mounted
                && root.volumeExpanded(row.path)
            readonly property bool current: !root.trashActive
                && root.pathEquals(row.path, root.activePath)
            readonly property bool isAction: row.kind === "addConnection"
                || row.kind === "addCloud"
                || row.kind === "restorePlaces"
            readonly property bool isHint: row.kind === "favoriteHint"
            readonly property bool builtInName: row.isAction
                || row.isHint
                || row.icon === "home" || row.icon === "desktop"
                || row.icon === "documents" || row.icon === "downloads"
                || row.icon === "pictures" || row.icon === "music"
                || row.icon === "videos"
            /// `!== ""` matters: the add rows have an empty path, and an empty
            /// target would light every one of them at once.
            readonly property bool armed: root.dropTargetPath !== ""
                && root.dropTargetPath === row.path
            readonly property bool focused: row.current
            /// The keyboard cursor, drawn only while the column holds focus:
            /// an always-visible ring would claim focus the sidebar does not have.
            readonly property bool cursor: list.activeFocus
                && list.currentIndex === row.index
            readonly property bool lit: row.focused || row.armed
                || rowMouse.containsMouse
            /// Every destination is one line at the density preference's row
            /// height (§B3); a volume adds a second band under it for its
            /// capacity rule, which is what keeps the gauge out of the
            /// selection pill's rounded silhouette.
            readonly property int plateHeight: Theme.densityRow(Theme.rowDefault)
            readonly property int rowHeight: row.isVolume
                ? row.plateHeight + 8 : row.plateHeight

            /// §A5: the trailing quick action. Only rows that own a plain
            /// secondary verb get one — unpin a favourite, hide a built-in
            /// place, eject a removable volume — and every id below is a row
            /// the context menu offers too, so the slot is a shortcut and never
            /// the only entry.
            readonly property string quickActionId: {
                if (row.kind === "favorite")
                    return "removeFavorite"
                if (row.kind === "place")
                    return "hidePlace:" + row.icon
                if (row.isVolume && row.mounted && row.removable === true)
                    return "ejectDrive"
                return ""
            }
            readonly property string quickActionLabel: {
                switch (row.quickActionId) {
                case "removeFavorite": return qsTr("取消固定")
                case "ejectDrive": return qsTr("弹出")
                default: return qsTr("从侧栏隐藏")
                }
            }
            readonly property string quickActionGlyph: {
                switch (row.quickActionId) {
                case "removeFavorite": return "star"
                case "ejectDrive": return "drive"
                default: return "eye"
                }
            }
            /// The keyboard cursor shows it as well: a secondary action that
            /// only a mouse can reach is not an action (§6.2).
            readonly property bool quickActionShown: row.quickActionId !== ""
                && (rowMouse.containsMouse || row.cursor)

            width: ListView.view.width
            height: row.folded ? 0 : rowHeight + (row.treeOpen ? treeLoader.height : 0)
            visible: !row.folded

            /// A sidebar row is a destination: the name is what the reader says,
            /// the kind is where it goes, and the current row is the selected
            /// one. The volume's tree below it is a separate list of rows.
            Accessible.role: row.isHint ? Accessible.StaticText
                : (row.isAction ? Accessible.Button : Accessible.ListItem)
            /// Built-in places travel as their model names ("Home", "Desktop",
            /// …); `rowLabel` is the one table that localizes them.
            Accessible.name: row.builtInName ? root.rowLabel(row.name) : root.volumeTitle(row)
            Accessible.description: row.isVolume
                ? (row.fileSystem !== "" ? row.fileSystem + " · " : "")
                  + (row.mounted
                     ? (row.fill >= 0 ? qsTr("%1 可用").arg(row.detail) : row.detail)
                       + (row.readOnly ? qsTr(" · 只读") : "")
                     : root.stateLabel(row.volumeState))
                : row.detail
            Accessible.selectable: !row.isAction && !row.isHint
            Accessible.selected: row.focused && !row.isHint
            Accessible.onPressAction: { if (!row.isHint) row.activate() }

            /// The one place a row turns into a destination, so the pointer and
            /// a reader's press cannot disagree about what it opens.
            function activate() {
                if (row.kind === "addConnection") {
                    root.addRequested("network")
                    return
                }
                if (row.kind === "addCloud") {
                    root.addRequested("cloud")
                    return
                }
                if (row.kind === "restorePlaces") {
                    root.restorePlacesRequested()
                    return
                }
                if (row.kind === "favoriteHint")
                    return
                if (row.isVolume && !row.mounted) {
                    if (row.device !== "") {
                        if (row.volumeState === "locked")
                            root.unlockRequested(row.device, root.volumeTitle(row))
                        else
                            root.mountRequested(row.device)
                    }
                    return
                }
                root.navigateRequested(row.path)
            }

            /// The visible row is only the 28 px band; an expanded volume's
            /// tree hangs below it. Keeping that distinction explicit means the
            /// icon and label still centre on the row, not on the whole subtree.
            Item {
                id: rowBody

                width: parent.width
                height: row.plateHeight

                Rectangle {
                    id: plate

                    /// §A5 segmented: every row is its own rounded segment, so
                    /// two neighbours keep 2 dp between their plates instead of
                    /// fusing into one block. The shape itself is untouched.
                    x: 8
                    y: 1
                    width: rowBody.width - 16
                    height: rowBody.height - 2
                    radius: rowMouse.pressed ? Theme.radiusButtonPress : height / 2
                    /// M3 Navigation Drawer pill (`secondaryContainer`) for the
                    /// active destination, smooth state layer and ink ripple.
                    color: row.armed ? Theme.accentSoft
                        : row.isHint ? "transparent"
                        : row.focused ? Theme.selection
                        : (rowMouse.containsMouse ? Theme.hover : "transparent")
                    border.width: !row.isHint && row.cursor && !row.armed ? 2 : 0
                    border.color: Theme.accent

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
                        id: sidebarRowRipple
                        radius: plate.radius
                    }
                }

                /// The plate's edge for a drop target: a solid accent frame,
                /// where the keyboard cursor's ring is 2 dp and unfilled.
                Rectangle {
                    anchors.fill: plate
                    visible: row.armed
                    radius: height / 2
                    color: "transparent"
                    border.width: 2
                    border.color: Theme.accent
                }

                // A volume's chevron is a separate hit target from the row
                // itself: the label still navigates to the drive, only the
                // glyph toggles the subtree.
                Item {
                    id: chevron

                    visible: row.isVolume && row.mounted
                    x: 12
                    y: Math.round((rowBody.height - Theme.controlXs) / 2)
                    width: 16
                    height: Theme.controlXs
                    z: 2

                    /// Same split as the tree below: the row goes to the drive,
                    /// this 16 px strip opens the subtree.
                    Accessible.role: Accessible.Button
                    Accessible.name: row.treeOpen ? qsTr("折叠") : qsTr("展开")
                    Accessible.onPressAction: root.toggleVolume(row.path)

                    Glyph {
                        anchors.centerIn: parent
                        width: 12
                        height: 12
                        kind: "chevron"
                        dpr: root.dpr
                        tint: row.lit ? Theme.inkSecondary : Theme.inkTertiary
                        rotation: row.treeOpen ? 90 : 0

                        Behavior on rotation {
                            enabled: Theme.motion
                            SpringAnimation {
                                spring: Theme.springSpatialFast
                                damping: Theme.dampSpatialFast
                                epsilon: 0.5
                            }
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.toggleVolume(row.path)
                    }
                }

                Glyph {
                    id: rowIcon

                    x: row.isVolume ? 30 : 18
                    y: Math.round((rowBody.height - 16) / 2)
                    width: 16
                    height: 16
                    kind: root.glyphKind(row.icon)
                    dpr: root.dpr
                    tint: row.isHint
                        ? (root.favoriteDropActive ? Theme.accent : Theme.inkTertiary)
                        : row.focused && !row.armed ? Theme.selectionInk
                        : (row.lit ? Theme.inkSecondary : Theme.inkTertiary)
                }

                Text {
                    id: nameText

                    x: row.isVolume ? 50 : 40
                    y: 0
                    height: rowBody.height
                    // A volume's free-space figure owns the right edge, so the
                    // drive name elides only against that one run.
                    width: Math.max(0, (row.isVolume
                        ? freeText.x
                        : detailText.x) - x - 6)
                    verticalAlignment: Text.AlignVCenter
                    text: row.builtInName ? root.rowLabel(row.name) : root.volumeTitle(row)
                    color: row.isHint
                        ? (root.favoriteDropActive ? Theme.accent : Theme.inkTertiary)
                        : row.focused && !row.armed ? Theme.selectionInk
                        : (row.lit ? Theme.ink : Theme.inkSecondary)
                    font.pixelSize: Theme.typeRow
                    font.weight: row.focused ? Theme.weightStrong : Font.Normal
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                /// A volume says how much is free, not how full it is: the
                /// percentage is the 2 dp bar below, where it costs neither a
                /// line nor a monospace numeral (§7.3.2).
                Text {
                    id: freeText

                    visible: row.isVolume
                    anchors.right: parent.right
                    anchors.rightMargin: 16
                    height: rowBody.height
                    width: Math.min(implicitWidth, Math.max(0, rowBody.width * 0.45))
                    opacity: quickAction.visible ? 0 : 1
                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                    verticalAlignment: Text.AlignVCenter
                    horizontalAlignment: Text.AlignRight
                    text: row.mounted
                        ? (row.fill >= 0 ? qsTr("%1 可用").arg(row.detail) : row.detail)
                          + (row.readOnly ? qsTr(" · 只读") : "")
                        : root.stateLabel(row.volumeState)
                    color: row.focused && !row.armed ? Theme.selectionInk
                        : row.mounted && row.fill > 0.9 ? Theme.warning : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }

                /// One continuous bar over `hairline`, not a segmented gauge:
                /// the only question a volume row answers is "how full". An
                /// unmounted volume has no free-space figure to draw.
                Rectangle {
                    id: capacity

                    visible: row.isVolume && row.mounted && row.fill >= 0
                    x: 50
                    y: rowBody.height + 2
                    width: Math.max(0, rowBody.width - 50 - 16)
                    height: 3
                    radius: height / 2
                    color: Theme.outlineVariant

                    Rectangle {
                        width: Math.round(parent.width
                            * Math.max(0, Math.min(1, row.fill)))
                        height: parent.height
                        radius: height / 2
                        color: row.fill > 0.95 ? Theme.danger
                            : (row.fill > 0.85 ? Theme.warning : Theme.primary)
                    }
                }

                Text {
                    id: detailText

                    visible: !row.isVolume
                    anchors.right: parent.right
                    anchors.rightMargin: 16
                    height: rowBody.height
                    width: Math.min(implicitWidth, 112)
                    opacity: quickAction.visible ? 0 : 1
                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                    verticalAlignment: Text.AlignVCenter
                    horizontalAlignment: Text.AlignRight
                    text: root.detailLabel(row.detail)
                    color: row.focused && !row.armed ? Theme.selectionInk
                        : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }

                /// §A5: the trailing quick action. It sits above the row's own
                /// pointer area, so a click on it runs the verb instead of
                /// opening the destination.
                Item {
                    id: quickAction

                    visible: row.quickActionShown
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    width: 20
                    height: 20
                    z: 3

                    Accessible.role: Accessible.Button
                    Accessible.name: row.quickActionLabel
                    Accessible.onPressAction: root.quickActionRequested(
                        row.quickActionId, row.path)

                    Rectangle {
                        anchors.fill: parent
                        radius: width / 2
                        color: quickActionMouse.containsMouse ? Theme.hover : "transparent"

                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                        }
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: 12
                        height: 12
                        kind: row.quickActionGlyph
                        dpr: root.dpr
                        tint: quickActionMouse.containsMouse ? Theme.ink : Theme.inkTertiary
                    }

                    ToolTip { text: row.quickActionLabel }

                    MouseArea {
                        id: quickActionMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.quickActionRequested(
                            row.quickActionId, row.path)
                    }
                }

                // Files dragged in from the listing or from Explorer. The row
                // owns the area rather than the list, because the target is the
                // row: every destination in a sidebar is a folder.
                DropArea {
                    anchors.fill: parent
                    keys: ["text/uri-list"]
                    enabled: row.isDir && !row.isAction

                    onEntered: function (drag) { root.armDrop(row.path, drag) }
                    onPositionChanged: function (drag) { root.armDrop(row.path, drag) }
                    onExited: {
                        if (root.dropTargetPath === row.path)
                            root.dropTargetPath = ""
                    }

                    onDropped: function (drop) {
                        const paths = Workspace.localDropPaths(drop.urls)
                        const target = row.path
                        root.dropTargetPath = ""
                        if (paths.length === 0 || !row.isDir || row.isAction) {
                            drop.accepted = false
                            return
                        }
                        drop.accept(Qt.MoveAction)
                        Workspace.transferEntries(paths, target, false)
                    }
                }

                /// The empty favorites group pins whatever folder is dropped
                /// on it; the header carries the same target once it has rows.
                DropArea {
                    anchors.fill: parent
                    keys: ["text/uri-list"]
                    enabled: row.kind === "favoriteHint"

                    onEntered: function (drag) {
                        root.favoriteDropActive = true
                        drag.accept(Qt.CopyAction)
                    }
                    onPositionChanged: function (drag) {
                        root.favoriteDropActive = true
                        drag.accept(Qt.CopyAction)
                    }
                    onExited: root.favoriteDropActive = false
                    onDropped: function (drop) { root.dropFavorites(drop) }
                }

                MouseArea {
                    id: rowMouse

                    anchors.fill: parent
                    hoverEnabled: !row.isHint
                    cursorShape: row.isHint ? Qt.ArrowCursor : Qt.PointingHandCursor
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    onPressed: function (event) {
                        if (!row.isHint && event.button === Qt.LeftButton) {
                            const pt = plate.mapFromItem(rowMouse, event.x, event.y)
                            sidebarRowRipple.burst(pt.x, pt.y)
                        }
                    }
                    onReleased: sidebarRowRipple.release()
                    onCanceled: sidebarRowRipple.release()
                    onClicked: function (event) {
                        if (row.isHint)
                            return
                        // The keyboard cursor follows the pointer, so tabbing
                        // back into the column resumes where the mouse left it.
                        list.currentIndex = row.index
                        if (event.button === Qt.RightButton) {
                            if (row.isAction || row.kind === "favoriteHint")
                                return
                            const point = row.mapToItem(null, event.x, event.y)
                            root.contextRequested(
                                row.kind === "place" ? "place:" + row.icon : row.kind,
                                row.path, row.device, row.mounted,
                                row.removable === true, row.volumeState,
                                row.canLock === true, root.volumeTitle(row),
                                point.x, point.y)
                            return
                        }
                        row.activate()
                    }
                }
            }

            // One lazily loaded tree per volume. The loader stays active after
            // the first open so a collapse does not throw away the model's
            // expansion set or re-read the root; it is only hidden and zero
            // high. `openedVolumes` is what keeps it from loading a volume the
            // user has never opened.
            Loader {
                id: treeLoader

                anchors.left: parent.left
                anchors.right: parent.right
                y: row.rowHeight
                height: row.treeOpen && active && status === Loader.Ready && item !== null
                    ? (item as SidebarTree).implicitHeight : 0
                active: row.treeOpen || (row.isVolume && root.volumeOpened(row.path))
                visible: row.treeOpen

                sourceComponent: Component {
                    SidebarTree {
                        width: treeLoader.width
                        dark: root.dark
                        material: root.material
                        dpr: root.dpr
                        maxTreeHeight: Math.max(192, Math.floor(list.height * 0.55))
                        activePath: root.activePath
                        showHidden: ExplorerPrefs.showHiddenFiles

                        onNavigateRequested: function (path) {
                            root.navigateRequested(path)
                        }
                        onContextRequested: function (path, x, y) {
                            root.contextRequested("tree", path, "", true, false, "", false, "", x, y)
                        }
                        onErrorRequested: function (message) {
                            root.errorRequested(message)
                        }
                    }
                }

                onLoaded: {
                    if (item !== null)
                        (item as SidebarTree).rootPath = row.path
                }
            }
        }
    }

    /// mDNS advertisers, above the tags. These are not saved connections: a
    /// click only pre-fills the connect dialog with protocol, host and port,
    /// because credentials — and whether this is the server the user means —
    /// are still theirs to confirm. The list is capped like the tag list so a
    /// noisy network cannot push the bin off the column.
    Item {
        id: discoveryArea

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: savedArea.top
        visible: root.discovered.length > 0
        height: visible ? 32 + (root.discoveryExpanded ? serverList.height + 8 : 0) : 0

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(root.dpr)
            color: Theme.hairline
        }

        Item {
            id: discoveryHeader
            anchors.left: parent.left
            anchors.right: refreshMark.visible ? refreshMark.left : parent.right
            anchors.top: parent.top
            height: 28
            activeFocusOnTab: discoveryArea.visible
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("网络")
            Accessible.onPressAction: root.discoveryExpanded = !root.discoveryExpanded
            Keys.onReturnPressed: root.discoveryExpanded = !root.discoveryExpanded
            Keys.onSpacePressed: root.discoveryExpanded = !root.discoveryExpanded

            Glyph {
                x: 16
                anchors.verticalCenter: parent.verticalCenter
                width: 10
                height: 10
                kind: "chevron"
                dpr: root.dpr
                tint: Theme.inkTertiary
                rotation: root.discoveryExpanded ? 90 : 0
                Behavior on rotation {
                    enabled: Theme.motion
                    NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Text {
                x: 30
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("网络")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            MouseArea {
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.discoveryExpanded = !root.discoveryExpanded
            }
        }

        Glyph {
            id: refreshMark
            anchors.right: parent.right
            anchors.rightMargin: 14
            y: 8
            width: 12
            height: 12
            visible: !NetworkDiscovery.busy
            kind: "refresh"
            dpr: root.dpr
            tint: refreshMouse.containsMouse ? Theme.inkSecondary : Theme.inkTertiary

            MouseArea {
                id: refreshMouse
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("刷新网络设备")
                anchors.fill: parent
                anchors.margins: -4
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: NetworkDiscovery.refresh()
            }
        }

        Text {
            anchors.right: parent.right
            anchors.rightMargin: 14
            y: 8
            visible: NetworkDiscovery.busy
            text: qsTr("搜索中…")
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            textFormat: Text.PlainText
        }

        ListView {
            id: serverList
            visible: root.discoveryExpanded
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.topMargin: 32
            height: Math.min(contentHeight, 3 * root.rowStep,
                             Math.max(root.rowStep, Math.floor(root.bottomSectionBudget * 0.25)))
            clip: true
            reuseItems: true
            interactive: contentHeight > height
            boundsBehavior: Flickable.StopAtBounds
            model: root.discovered

            ScrollBar {
                target: serverList
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.rightMargin: 2
            }

            delegate: Item {
                id: serverRow
                required property var modelData

                width: ListView.view.width
                height: Theme.densityRow(Theme.rowDefault)

                readonly property bool hovered: serverMouse.containsMouse
                readonly property string label: modelData.name !== ""
                    ? modelData.name : modelData.host

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    radius: Theme.radiusSm
                    color: serverRow.hovered ? Theme.hover : "transparent"
                }

                Glyph {
                    x: 18
                    width: 16
                    height: 16
                    anchors.verticalCenter: parent.verticalCenter
                    kind: "network"
                    dpr: root.dpr
                    tint: Theme.inkTertiary
                }

                Text {
                    x: 40
                    anchors.right: protocolText.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    text: serverRow.label
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeBody
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }

                Text {
                    id: protocolText
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    text: String(serverRow.modelData.protocol).toUpperCase()
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.preferShaping: false
                    textFormat: Text.PlainText
                }

                MouseArea {
                    id: serverMouse
                    Accessible.role: Accessible.ListItem
                    Accessible.name: qsTr("连接到 %1").arg(serverRow.modelData.host)
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.discoveredActivated(serverRow.modelData.protocol,
                                                         serverRow.modelData.host,
                                                         String(serverRow.modelData.port))
                }
            }
        }
    }

    /// Saved searches are not paths either: a row re-runs the query with the
    /// mode, scope and filters it was stored with. The list is capped and
    /// scrolls, like the tag list, so a long list cannot push the bin off the
    /// column.
    Item {
        id: savedArea

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: tagsArea.top
        visible: savedSearches.length > 0
        height: visible ? 32 + (root.savedExpanded ? savedList.height + 8 : 0) : 0

        /// A malformed document reads as "no saved searches" rather than
        /// breaking the column; the preference setter already drops entries
        /// that could never run.
        readonly property var savedSearches: {
            try {
                const parsed = JSON.parse(ExplorerPrefs.savedSearches)
                return Array.isArray(parsed) ? parsed : []
            } catch (error) {
                return []
            }
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(root.dpr)
            color: Theme.hairline
        }

        Item {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 28
            activeFocusOnTab: savedArea.visible
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("保存的搜索")
            Accessible.onPressAction: root.savedExpanded = !root.savedExpanded
            Keys.onReturnPressed: root.savedExpanded = !root.savedExpanded
            Keys.onSpacePressed: root.savedExpanded = !root.savedExpanded

            Glyph {
                x: 16
                anchors.verticalCenter: parent.verticalCenter
                width: 10
                height: 10
                kind: "chevron"
                dpr: root.dpr
                tint: Theme.inkTertiary
                rotation: root.savedExpanded ? 90 : 0
                Behavior on rotation {
                    enabled: Theme.motion
                    NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Text {
                x: 30
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("保存的搜索")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            MouseArea {
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.savedExpanded = !root.savedExpanded
            }
        }

        ListView {
            id: savedList
            visible: root.savedExpanded
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.topMargin: 32
            height: Math.min(contentHeight, 4 * root.rowStep,
                             Math.max(root.rowStep, Math.floor(root.bottomSectionBudget * 0.35)))
            clip: true
            reuseItems: true
            interactive: contentHeight > height
            boundsBehavior: Flickable.StopAtBounds
            model: savedArea.savedSearches

            ScrollBar {
                target: savedList
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.rightMargin: 2
            }

            delegate: Item {
                id: savedRow
                required property var modelData

                width: ListView.view.width
                height: Theme.densityRow(Theme.rowDefault)

                readonly property bool hovered: savedMouse.containsMouse
                    || savedRemoveMouse.containsMouse || savedRemove.activeFocus

                Accessible.role: Accessible.Button
                Accessible.name: savedRow.modelData.name
                Accessible.description: savedRow.modelData.query

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    radius: Theme.radiusSm
                    color: savedRow.hovered ? Theme.hover : "transparent"
                }

                Glyph {
                    x: 18
                    anchors.verticalCenter: parent.verticalCenter
                    width: 16
                    height: 16
                    kind: "search"
                    dpr: root.dpr
                    tint: Theme.inkTertiary
                }

                Text {
                    id: savedName

                    x: 40
                    anchors.right: parent.right
                    anchors.rightMargin: savedRow.hovered ? 32 : 18
                    anchors.verticalCenter: parent.verticalCenter
                    text: savedRow.modelData.name
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeBody
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }

                MouseArea {
                    id: savedMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.savedSearchActivated(savedRow.modelData.id)
                }

                /// Only while the row is hovered: a permanent cross on every
                /// row would read as "delete" before it read as "this search".
                Item {
                    id: savedRemove

                    anchors.right: parent.right
                    anchors.rightMargin: 12
                    anchors.verticalCenter: parent.verticalCenter
                    width: 16
                    height: 16
                    visible: savedRow.hovered

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("删除保存的搜索“%1”").arg(savedRow.modelData.name)
                    Accessible.onPressAction: root.savedSearchRemoveRequested(
                        savedRow.modelData.id)
                    activeFocusOnTab: savedRow.hovered
                    Keys.onReturnPressed: root.savedSearchRemoveRequested(
                        savedRow.modelData.id)
                    Keys.onSpacePressed: root.savedSearchRemoveRequested(
                        savedRow.modelData.id)

                    Glyph {
                        anchors.centerIn: parent
                        width: 9
                        height: 9
                        kind: "close"
                        dpr: root.dpr
                        tint: savedRemoveMouse.containsMouse ? Theme.ink : Theme.inkTertiary
                    }

                    MouseArea {
                        id: savedRemoveMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.savedSearchRemoveRequested(savedRow.modelData.id)
                    }
                }
            }
        }
    }

    /// File tags are not paths, so they are not rows of `SidebarModel`: a
    /// click runs a `tag:` search and a drop writes the tag onto the files.
    /// The list is capped and scrolls, so a user with forty tags does not push
    /// the bin off the column.
    Item {
        id: tagsArea

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: shelfArea.top
        visible: tags.length > 0
        height: visible ? 32 + (root.tagsExpanded ? tagList.height + 8 : 0) : 0

        readonly property var tags: {
            try {
                return JSON.parse(TagStore.tagsJson)
            } catch (error) {
                return []
            }
        }

        function dropTag(drag: var, tagId: string): void {
            const paths = Workspace.localDropPaths(drag.urls)
            if (paths.length === 0) {
                drag.accepted = false
                return
            }
            drag.accept(Qt.CopyAction)
            TagStore.setTags(paths, [tagId])
        }

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(root.dpr)
            color: Theme.hairline
        }

        Item {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 28
            activeFocusOnTab: tagsArea.visible
            Accessible.role: Accessible.Button
            Accessible.name: qsTr("标签")
            Accessible.onPressAction: root.tagsExpanded = !root.tagsExpanded
            Keys.onReturnPressed: root.tagsExpanded = !root.tagsExpanded
            Keys.onSpacePressed: root.tagsExpanded = !root.tagsExpanded

            Glyph {
                x: 16
                anchors.verticalCenter: parent.verticalCenter
                width: 10
                height: 10
                kind: "chevron"
                dpr: root.dpr
                tint: Theme.inkTertiary
                rotation: root.tagsExpanded ? 90 : 0
                Behavior on rotation {
                    enabled: Theme.motion
                    NumberAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }
            }

            Text {
                x: 30
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("标签")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                font.weight: Theme.weightStrong
                textFormat: Text.PlainText
            }

            MouseArea {
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.tagsExpanded = !root.tagsExpanded
            }
        }

        ListView {
            id: tagList
            visible: root.tagsExpanded
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.topMargin: 32
            height: Math.min(contentHeight, 6 * root.rowStep,
                             Math.max(root.rowStep, Math.floor(root.bottomSectionBudget * 0.45)))
            clip: true
            reuseItems: true
            interactive: contentHeight > height
            boundsBehavior: Flickable.StopAtBounds
            model: tagsArea.tags

            ScrollBar {
                target: tagList
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.rightMargin: 2
            }

            delegate: Item {
                id: tagRow
                required property var modelData

                width: ListView.view.width
                height: Theme.densityRow(Theme.rowDefault)

                readonly property bool hovered: tagMouse.containsMouse
                readonly property bool armed: tagDrop.containsDrag

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    radius: Theme.radiusSm
                    color: tagRow.armed ? Theme.accentSoft
                        : (tagRow.hovered ? Theme.hover : "transparent")
                }

                Rectangle {
                    x: 20
                    width: 8
                    height: 8
                    radius: 4
                    anchors.verticalCenter: parent.verticalCenter
                    color: tagRow.modelData.color
                }

                Text {
                    x: 36
                    anchors.right: countText.left
                    anchors.rightMargin: 8
                    anchors.verticalCenter: parent.verticalCenter
                    text: tagRow.modelData.name
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeBody
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }

                Text {
                    id: countText
                    anchors.right: parent.right
                    anchors.rightMargin: 18
                    anchors.verticalCenter: parent.verticalCenter
                    visible: tagRow.modelData.count > 0
                    text: tagRow.modelData.count
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    textFormat: Text.PlainText
                }

                DropArea {
                    id: tagDrop
                    anchors.fill: parent
                    keys: ["text/uri-list"]
                    onDropped: function (drag) {
                        tagsArea.dropTag(drag, tagRow.modelData.id)
                    }
                }

                MouseArea {
                    id: tagMouse
                    Accessible.role: Accessible.ListItem
                    Accessible.name: tagRow.modelData.name
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.tagActivated(tagRow.modelData.name)
                }
            }
        }
    }

    ShelfPanel {
        id: shelfArea
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: trashArea.top
        activeDirectory: root.activePath
        remoteActive: root.remoteActive
        dpr: root.dpr

        onCopyHereRequested: function (paths) { root.shelfCopyHereRequested(paths) }
        onMoveHereRequested: function (paths) { root.shelfMoveHereRequested(paths) }
        onCompressRequested: function (paths) { root.shelfCompressRequested(paths) }
        onBulkRenameRequested: function (paths) { root.shelfBulkRenameRequested(paths) }
    }

    /// The bin is a fixed destination at the bottom, not a path the model
    /// resolves, and not a header item next to the overview.
    Item {
        id: trashArea

        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: 46

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            height: Theme.ruleWidth(root.dpr)
            color: Theme.hairline
        }

        Rectangle {
            id: trashRow

            x: 8
            y: 7
            width: parent.width - 16
            height: Theme.controlLg
            radius: Theme.radiusSm
            color: root.trashActive
                ? Theme.selection
                : (trashMouse.containsMouse || trashRow.activeFocus ? Theme.hover : "transparent")
            border.width: trashRow.activeFocus ? 2 : 0
            border.color: Theme.primary
            activeFocusOnTab: true
            Keys.onReturnPressed: root.trashRequested()
            Keys.onSpacePressed: root.trashRequested()

            Accessible.role: Accessible.Button
            Accessible.name: root.trashLabel
            Accessible.onPressAction: root.trashRequested()

            Glyph {
                x: 10
                y: 9
                width: 14
                height: 14
                kind: "trash"
                dpr: root.dpr
                tint: root.trashActive ? Theme.selectionInk
                    : (trashMouse.containsMouse ? Theme.ink : Theme.inkSecondary)
            }

            Text {
                x: 32
                anchors.right: trashCountBadge.visible ? trashCountBadge.left : parent.right
                anchors.rightMargin: trashCountBadge.visible ? 8 : 10
                anchors.verticalCenter: parent.verticalCenter
                text: root.trashLabel
                color: root.trashActive ? Theme.selectionInk
                    : (trashMouse.containsMouse ? Theme.ink : Theme.inkSecondary)
                font.pixelSize: Theme.typeBody
                font.weight: root.trashActive ? Theme.weightEmphasis : Font.Normal
                elide: Text.ElideRight
                textFormat: Text.PlainText
            }

            Text {
                id: trashCountBadge
                anchors.right: parent.right
                anchors.rightMargin: 10
                anchors.verticalCenter: parent.verticalCenter
                visible: root.trashCount > 0
                text: qsTr("%n 项", "", root.trashCount)
                color: root.trashActive ? Theme.selectionInk : Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }

            MouseArea {
                id: trashMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: root.trashRequested()
            }
        }
    }
}
