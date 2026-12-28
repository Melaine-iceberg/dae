pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import dae 1.0
import "Localize.js" as Localize

// The recycle bin: newest deletion first, with restore, purge and empty.
//
// This view only paints and collects intent. The commands and their
// confirmation live on ShellWindow, next to every other dialog; the rows come
// from `TrashModel`, which does the blocking scan off the Qt thread.
Item {
    id: root

    property TrashModel model: null
    readonly property list<string> emptyList: []
    property color headerColor: Theme.canvas
    property real dpr: Screen.devicePixelRatio

    /// Selection lives on the rows in TrashModel. Ids are used only at the
    /// restore/purge command boundary and never outlive a reload.
    property int anchorIndex: -1

    readonly property int rowHeight: Theme.rowSpacious

    /// Below this width the four columns cannot all be read: the name column
    /// would be squeezed under the original location and the two would paint on
    /// top of each other. The pane is narrow whenever the preview is open, so
    /// the location column steps out and the name takes its room.
    readonly property bool compactColumns: width < 560
    /// Caps the Name + metadata column span in fullscreen / ultrawide windows
    /// to match `FileList`'s readable measure; `ListRow` caps row plates to
    /// the same track so left-aligned tables share one consistent policy.
    readonly property int tableMaxWidth: Theme.listNameMaxWidth + 42
        + (root.compactColumns ? 0 : 190) + 76 + 150 + 56
    readonly property color contentColor: Theme.content
    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline
    /// Set while an arrow key owns the cursor, so the focus ring only shows
    /// for keyboard movement, never for a click — the same rule as the list.
    property bool keyboardCursor: false

    readonly property int selectionCount: root.model !== null
        ? root.model.selectedCount : 0
    readonly property bool allSelected: root.model !== null
        && root.model.count > 0 && root.selectionCount === root.model.count

    signal restoreRequested(var ids)
    signal restoreToRequested(var ids)
    signal purgeRequested(var ids)
    signal emptyRequested()
    signal contextRequested(string id, string originalParent, real x, real y)
    /// The preview pane's row, or null when nothing (or several things) is
    /// selected. Trash entries no longer exist on disk, so the pane cannot ask
    /// the filesystem about them; these strings are the whole description.
    signal previewRequested(var item)

    /// Pushes the cursor's row to the preview. The cursor is the row a click or
    /// an arrow key landed on, which is the one the user means when exactly one
    /// entry is selected.
    function pushPreview(): void {
        if (root.model === null || root.selectionCount !== 1 || list.currentIndex < 0) {
            root.previewRequested(null)
            return
        }
        const index = list.currentIndex
        root.previewRequested({
            "name": root.model.nameAt(index),
            "originalParent": root.model.originalParentAt(index),
            "deletedText": root.model.deletedTextAt(index),
            "sizeText": root.model.sizeTextAt(index),
            "isDir": root.model.isDirAt(index)
        })
    }

    onModelChanged: root.pushPreview()

    Connections {
        target: list

        function onCurrentIndexChanged() {
            root.pushPreview()
        }
    }

    Connections {
        target: root.model

        function onCountChanged() {
            root.pushPreview()
        }

        function onSelectedCountChanged() {
            root.pushPreview()
        }
    }

    function selectedIdList(): list<string> {
        return root.model !== null ? root.model.selectedIds() : root.emptyList
    }

    function isSelectedAt(index: int): bool {
        return root.model !== null && root.model.isSelectedAt(index)
    }

    function clearSelection(): void {
        if (root.model !== null)
            root.model.clearSelection()
        anchorIndex = -1
    }

    function idAt(index: int): string {
        return root.model !== null ? root.model.idAt(index) : ""
    }

    function currentId(): string {
        return list.currentIndex >= 0 ? root.idAt(list.currentIndex) : ""
    }

    /// Delete acts on the whole selection when the cursor is inside it,
    /// otherwise only on the cursor — the same rule the file list uses, so a
    /// Delete press never destroys rows the user can see highlighted.
    function targetIds(): list<string> {
        const active = root.currentId()
        if (active === "")
            return root.emptyList
        return root.isSelectedAt(list.currentIndex) ? root.selectedIdList() : [active]
    }

    function takeFocus(): void {
        if (root.model !== null && list.currentIndex < 0 && root.model.count > 0)
            list.currentIndex = 0
        list.forceActiveFocus()
    }

    function selectAll(): void {
        if (root.model !== null)
            root.model.selectAll()
    }

    function handleClick(index: int, shift: bool, ctrl: bool): void {
        if (root.model === null)
            return
        root.keyboardCursor = false
        root.takeFocus()
        list.currentIndex = index
        if (shift && root.anchorIndex >= 0) {
            root.model.selectRange(Math.min(root.anchorIndex, index),
                                   Math.max(root.anchorIndex, index))
            return
        }
        if (ctrl)
            root.model.toggleAt(index)
        else
            root.model.selectOnly(index)
        root.anchorIndex = index
    }

    function clearFilter(): void {
        trashFilterInput.text = ""
        if (root.model !== null)
            root.model.setFilterText("")
    }

    function sortIndicator(key: string): string {
        if (root.model === null || root.model.sortKey !== key)
            return ""
        return root.model.sortOrder === "asc" ? " ▲" : " ▼"
    }

    function handleKey(event: var): bool {
        const ctrl = (event.modifiers & Qt.ControlModifier) !== 0
        if ((ctrl && event.key === Qt.Key_F) || (event.text === "/" && !ctrl)) {
            trashFilterInput.forceActiveFocus()
            trashFilterInput.selectAll()
            return true
        }
        if (event.key === Qt.Key_Delete) {
            const ids = root.targetIds()
            if (ids.length > 0)
                root.purgeRequested(ids)
            return true
        }
        if (event.key === Qt.Key_F5) {
            if (root.model !== null)
                root.model.refresh()
            return true
        }
        if (event.key === Qt.Key_Escape) {
            root.clearSelection()
            return true
        }
        if (ctrl && event.key === Qt.Key_A) {
            root.selectAll()
            return true
        }
        if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
            const id = root.currentId()
            if (id !== "")
                root.restoreRequested([id])
            return true
        }
        if (event.key === Qt.Key_Space) {
            if (root.currentId() !== "")
                root.model.toggleAt(list.currentIndex)
            return true
        }
        return false
    }

    Connections {
        target: root.model

        function onLoadedChanged() {
            if (root.model !== null && root.model.loaded) {
                list.currentIndex = -1
                root.clearSelection()
            }
        }
    }

    Rectangle {
        anchors.fill: parent
        color: root.contentColor
    }

    // Filter strip above the sortable column headers.
    Rectangle {
        id: filterStrip
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        height: 40
        color: root.headerColor

        Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: Theme.ruleWidth(root.dpr)
            color: root.hairline
        }

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 8

            Rectangle {
                Layout.fillWidth: true
                Layout.maximumWidth: 360
                Layout.preferredHeight: Theme.controlSm
                radius: Theme.radiusSm
                color: Theme.field
                border.width: trashFilterInput.activeFocus ? 1.5 : 1
                border.color: trashFilterInput.activeFocus ? Theme.accent : Theme.hairline

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 6
                    spacing: 6

                    Glyph {
                        Layout.preferredWidth: 14
                        Layout.preferredHeight: 14
                        kind: "search"
                        dpr: root.dpr
                        tint: Theme.inkTertiary
                    }

                    TextInput {
                        id: trashFilterInput
                        Layout.fillWidth: true
                        verticalAlignment: TextInput.AlignVCenter
                        color: Theme.ink
                        selectionColor: Theme.accent
                        selectedTextColor: Theme.inkOnAccent
                        font.family: Theme.uiFamily
                        font.pixelSize: Theme.typeCaption
                        selectByMouse: true
                        clip: true

                        Accessible.role: Accessible.EditableText
                        Accessible.name: qsTr("过滤回收站项目")

                        onTextEdited: {
                            if (root.model !== null)
                                root.model.setFilterText(text)
                        }

                        Keys.onEscapePressed: {
                            if (text !== "")
                                root.clearFilter()
                            else
                                list.forceActiveFocus()
                        }

                        Text {
                            anchors.fill: parent
                            verticalAlignment: Text.AlignVCenter
                            visible: trashFilterInput.text === ""
                            text: qsTr("过滤回收站项目…")
                            color: Theme.inkTertiary
                            font.family: Theme.uiFamily
                            font.pixelSize: Theme.typeCaption
                            elide: Text.ElideRight
                        }
                    }

                    Rectangle {
                        Layout.preferredWidth: 18
                        Layout.preferredHeight: 18
                        radius: 9
                        visible: trashFilterInput.text !== ""
                        color: clearFilterMouse.containsMouse ? Theme.hover : "transparent"

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("清除过滤")
                        Accessible.onPressAction: {
                            root.clearFilter()
                            trashFilterInput.forceActiveFocus()
                        }

                        Glyph {
                            anchors.centerIn: parent
                            width: 10
                            height: 10
                            kind: "close"
                            dpr: root.dpr
                            tint: Theme.inkSecondary
                        }

                        MouseArea {
                            id: clearFilterMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                root.clearFilter()
                                trashFilterInput.forceActiveFocus()
                            }
                        }
                    }
                }
            }

            Item { Layout.fillWidth: true }

            Text {
                visible: root.model !== null && root.model.loaded && root.model.totalCount > 0
                text: root.model !== null && root.model.filterText.trim() !== ""
                    ? qsTr("%1 / %2 项").arg(root.model.count).arg(root.model.totalCount)
                    : qsTr("%1 项").arg(root.model !== null ? root.model.totalCount : 0)
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
            }
        }
    }

    // Column labels outside the scroller, like the file list. The Empty Trash
    // action lives once in the toolbar so the bin does not stack two controls.
    Item {
        id: columnHeader
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: filterStrip.bottom
        height: Theme.rowCompact

        Rectangle {
            anchors.fill: parent
            color: root.headerColor

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: Theme.ruleWidth(root.dpr)
                color: root.hairline
            }
        }

        RowLayout {
            anchors.left: parent.left
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.leftMargin: 8
            width: Math.max(0, Math.min(parent.width, root.tableMaxWidth) - 16)
            spacing: 10

            Item {
                Layout.preferredWidth: 42
                Layout.preferredHeight: 14

                Rectangle {
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    width: 14
                    height: 14
                    radius: 2
                    border.width: 1
                    border.color: root.allSelected ? Theme.accent : Theme.outline
                    color: root.allSelected ? Theme.accent : "transparent"

                    Glyph {
                        anchors.centerIn: parent
                        visible: root.allSelected
                        width: 9
                        height: 9
                        kind: "check"
                        tint: Theme.inkOnAccent
                    }

                    MouseArea {
                        Accessible.role: Accessible.CheckBox
                        Accessible.name: qsTr("全选")
                        Accessible.checkable: true
                        Accessible.checked: root.allSelected
                        anchors.fill: parent
                        anchors.margins: -5
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            if (root.allSelected)
                                root.clearSelection()
                            else
                                root.selectAll()
                        }
                    }
                }
            }

            Item {
                Layout.fillWidth: true
                Layout.fillHeight: true

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("按名称排序")
                Accessible.onPressAction: if (root.model !== null) root.model.toggleSort("name")

                Text {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("名称") + root.sortIndicator("name")
                    color: root.model !== null && root.model.sortKey === "name"
                        ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                    elide: Text.ElideRight
                }

                MouseArea {
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (root.model !== null) root.model.toggleSort("name")
                }
            }

            Item {
                Layout.preferredWidth: 180
                Layout.fillHeight: true
                visible: !root.compactColumns

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("按原位置排序")
                Accessible.onPressAction: if (root.model !== null) root.model.toggleSort("location")

                Text {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("原位置") + root.sortIndicator("location")
                    color: root.model !== null && root.model.sortKey === "location"
                        ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                    elide: Text.ElideRight
                }

                MouseArea {
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (root.model !== null) root.model.toggleSort("location")
                }
            }

            Item {
                Layout.preferredWidth: 76
                Layout.fillHeight: true

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("按大小排序")
                Accessible.onPressAction: if (root.model !== null) root.model.toggleSort("size")

                Text {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    horizontalAlignment: Text.AlignRight
                    text: qsTr("大小") + root.sortIndicator("size")
                    color: root.model !== null && root.model.sortKey === "size"
                        ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                }

                MouseArea {
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (root.model !== null) root.model.toggleSort("size")
                }
            }

            Item {
                Layout.preferredWidth: 150
                Layout.fillHeight: true

                Accessible.role: Accessible.Button
                Accessible.name: qsTr("按删除时间排序")
                Accessible.onPressAction: if (root.model !== null) root.model.toggleSort("deleted")

                Text {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    horizontalAlignment: Text.AlignRight
                    text: qsTr("删除时间") + root.sortIndicator("deleted")
                    color: root.model !== null && root.model.sortKey === "deleted"
                        ? Theme.ink : Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                    font.weight: Font.Medium
                }

                MouseArea {
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: if (root.model !== null) root.model.toggleSort("deleted")
                }
            }
        }
    }

    EmptyState {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        visible: root.model !== null && root.model.loaded
                 && root.model.error === "" && root.model.totalCount === 0
        glyph: "trash"
        title: qsTr("回收站为空")
    }

    Column {
        anchors.centerIn: parent
        anchors.verticalCenterOffset: 40
        spacing: 10
        visible: root.model !== null && root.model.loaded
                 && root.model.error === ""
                 && root.model.totalCount > 0 && root.model.count === 0

        Glyph {
            anchors.horizontalCenter: parent.horizontalCenter
            width: 28
            height: 28
            kind: "search"
            dpr: root.dpr
            tint: Theme.inkSecondary
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: qsTr("没有匹配项")
            color: Theme.ink
            font.pixelSize: Theme.typeBody
        }

        M3Button {
            anchors.horizontalCenter: parent.horizontalCenter
            variant: "tonal"
            size: "md"
            label: qsTr("清除过滤")
            onClicked: root.clearFilter()
        }
    }

    MouseArea {
        Accessible.ignored: true
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        acceptedButtons: Qt.RightButton
        enabled: root.model !== null
        onClicked: root.clearSelection()
    }

    ListView {
        id: list
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
        bottomMargin: root.selectionCount > 0 ? Theme.floatingBarClearance : 0
        model: root.model
        reuseItems: true
        cacheBuffer: 1600
        clip: true
        focus: true
        activeFocusOnTab: true
        boundsBehavior: Flickable.StopAtBounds
        spacing: 0
        currentIndex: -1

        // The tap only moves focus into the list. Focus is not an action, and
        // the list itself already carries the name.
        // a11y:decorative
        TapHandler {
            acceptedButtons: Qt.LeftButton
            onTapped: root.takeFocus()
        }

        Keys.onPressed: function (event) {
            if (event.key === Qt.Key_Up || event.key === Qt.Key_Down
                    || event.key === Qt.Key_Home || event.key === Qt.Key_End
                    || event.key === Qt.Key_PageUp || event.key === Qt.Key_PageDown)
                root.keyboardCursor = true
            if (root.handleKey(event))
                event.accepted = true
        }

        delegate: ListRow {
            id: row

            required property int index
            required property string entryId
            required property string fileName
            required property string originalParent
            required property string deletedText
            required property string sizeText
            required property bool isDir
            required property string category
            required property bool selected
            required property bool rowAboveSelected
            required property bool rowBelowSelected

            width: list.width
            maxContentWidth: root.tableMaxWidth
            rowHeight: root.rowHeight
            contentInset: 8
            spacing: 10
            dpr: root.dpr

            isSelected: row.selected
            previousSelected: row.rowAboveSelected
            nextSelected: row.rowBelowSelected
            isCurrent: list.currentIndex === row.index
            keyboardCursor: root.keyboardCursor && list.activeFocus
            title: row.fileName
            accessibleName: row.fileName
            accessibleDescription: row.originalParent !== ""
                ? row.originalParent : qsTr("原位置未知")

            /// A trashed item is one row, and its "open" gesture is restore.
            showIcon: false
            showLeading: true

            leading: Row {
                width: 42
                height: 18
                spacing: 10

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 14
                    height: 14
                    radius: 2
                    border.width: 1
                    border.color: row.selected ? Theme.accent : Theme.outline
                    color: row.selected ? Theme.accent : "transparent"

                    Glyph {
                        anchors.centerIn: parent
                        visible: row.selected
                        width: 9
                        height: 9
                        kind: "check"
                        dpr: root.dpr
                        tint: Theme.inkOnAccent
                    }

                    MouseArea {
                        Accessible.role: Accessible.CheckBox
                        Accessible.name: qsTr("选择此行")
                        Accessible.checkable: true
                        Accessible.checked: row.selected
                        anchors.fill: parent
                        anchors.margins: -5
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            root.takeFocus()
                            list.currentIndex = row.index
                            root.model.toggleAt(row.index)
                            root.anchorIndex = row.index
                        }
                    }
                }

                FileIcon {
                    anchors.verticalCenter: parent.verticalCenter
                    dpr: root.dpr
                    category: row.isDir ? "folder" : row.category
                    edge: 18
                }
            }

            /// The original location is the column that gives way first; the
            /// delete time and the size stay.
            Text {
                Layout.preferredWidth: 180
                visible: !root.compactColumns
                text: row.originalParent !== "" ? row.originalParent : qsTr("原位置未知")
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                elide: Text.ElideMiddle
                textFormat: Text.PlainText
            }

            meta: row.sizeText
            metaWidth: 76

            trailing: Text {
                width: 150
                horizontalAlignment: Text.AlignRight
                text: row.deletedText
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                font.features: { "tnum": 1 }
                textFormat: Text.PlainText
                elide: Text.ElideRight
            }

            onClicked: function (mouse) {
                if (mouse.button === Qt.RightButton) {
                    list.forceActiveFocus()
                    root.keyboardCursor = false
                    list.currentIndex = row.index
                    root.anchorIndex = row.index
                    if (!row.selected)
                        root.model.selectOnly(row.index)
                    const point = row.mapToItem(null, mouse.x, mouse.y)
                    root.contextRequested(row.entryId, row.originalParent, point.x, point.y)
                    return
                }
                root.handleClick(row.index,
                                 (mouse.modifiers & Qt.ShiftModifier) !== 0,
                                 (mouse.modifiers & Qt.ControlModifier) !== 0)
            }
            onDoubleClicked: function (mouse) {
                if (mouse.button === Qt.LeftButton)
                    root.restoreRequested([row.entryId])
            }
            onActivated: root.restoreRequested([row.entryId])
        }
    }

    /// The bin spans from the column header to the floor; its bar matches.
    ScrollBar {
        target: list
        anchors.right: parent.right
        anchors.rightMargin: 2
        anchors.top: columnHeader.bottom
        anchors.bottom: parent.bottom
    }

    /// Unified M3 Expressive floating contextual toolbar for selected trash rows.
    FloatingActionBar {
        id: trashFloatingBar
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 14
        z: 10
        mode: "trash"
        count: root.selectionCount
        availableWidth: root.width
        shown: root.selectionCount > 0
        onClearRequested: root.clearSelection()
        onActionRequested: function (id) {
            if (id === "restore")
                root.restoreRequested(root.selectedIdList())
            else if (id === "restoreTo")
                root.restoreToRequested(root.selectedIdList())
            else if (id === "purge")
                root.purgeRequested(root.selectedIdList())
        }
    }

    Column {
        anchors.centerIn: parent
        width: Math.min(420, parent.width - 48)
        spacing: 8
        visible: root.model !== null && root.model.error !== ""
        z: 2

        Text {
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: qsTr("无法读取回收站")
            color: Theme.danger
            font.pixelSize: Theme.typeBody
        }

        Text {
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: root.model !== null ? Localize.message(root.model.error) : ""
            color: root.mutedColor
            font.pixelSize: Theme.typeMicro
            wrapMode: Text.Wrap
            elide: Text.ElideRight
            maximumLineCount: 3
        }

        M3Button {
            anchors.horizontalCenter: parent.horizontalCenter
            variant: "tonal"
            size: "md"
            label: qsTr("重试")
            onClicked: {
                if (root.model !== null)
                    root.model.refresh()
            }
        }
    }
}
