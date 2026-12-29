pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
import dae 1.0

// Sortable, resizable detail-list column header extracted from `FileList.qml`.
Rectangle {
    id: header

    property real tableWidth: 0
    property real dpr: 1
    property color hairline: Theme.hairline
    property int totalRows: 0
    property int selectionCount: 0
    property real detailsLeft: 0
    property var shownColumns: []
    property var shownCustomColumns: []
    property int columnGutter: 12
    property var columnOverrides: ({})
    property var columnLabelFn: null
    property var effectiveColumnWidthFn: null
    property Item focusedCell: null

    signal selectAllRequested()
    signal clearSelectionRequested()
    signal sortRequested(string key)
    signal columnWidthChanged(string id, real width, bool live)
    signal autoFitColumnRequested(string id)

    /// The head band is one tonal step below the rows: the labels are the
    /// table's legend, and a band separates them from the first row without
    /// a second rule.
    color: Theme.surfaceContainerLow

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
                header.focusedCell = cell
            else if (header.focusedCell === cell)
                header.focusedCell = null
        }

        Accessible.role: Accessible.Button
        Accessible.name: qsTranslate("FileList", "按%1排序").arg(cell.label)
        Accessible.description: cell.columnId !== ""
            ? qsTranslate("FileList", "Alt+左右方向键调整列宽") : ""
        Accessible.onPressAction: cell.clicked()

        Keys.onPressed: function (event) {
            if ((event.modifiers & Qt.AltModifier) !== 0
                    && cell.columnId !== ""
                    && (event.key === Qt.Key_Left || event.key === Qt.Key_Right)) {
                const step = event.key === Qt.Key_Right ? 8 : -8
                const current = header.effectiveColumnWidthFn !== null
                    ? header.effectiveColumnWidthFn(cell.columnId) : cell.width
                header.columnWidthChanged(cell.columnId, current + step, false)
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
            width: Theme.ruleWidth(header.dpr)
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
                header.columnWidthChanged(cell.columnId,
                                          dividerMouse.pressWidth + (x - dividerMouse.pressX),
                                          true)
            }
            onReleased: {
                if (cell.columnId !== "" && header.columnOverrides[cell.columnId] !== undefined)
                    header.columnWidthChanged(cell.columnId,
                                              header.columnOverrides[cell.columnId], false)
            }
            onCanceled: {
                if (cell.columnId !== "" && header.columnOverrides[cell.columnId] !== undefined)
                    header.columnWidthChanged(cell.columnId,
                                              header.columnOverrides[cell.columnId], false)
            }
            onDoubleClicked: {
                if (cell.columnId !== "")
                    header.autoFitColumnRequested(cell.columnId)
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

    /// The column track shares the row cap, so a heading never floats
    /// over blank background to the right of the rows it labels.
    Item {
        id: headerTrack
        anchors.left: parent.left
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        width: header.tableWidth

        HoverHandler {
            id: headerHover
        }

        readonly property bool allSelected: header.totalRows > 0
            && header.selectionCount >= header.totalRows
        readonly property bool someSelected: header.selectionCount > 0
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
                || header.selectionCount > 0 || selectAllMouse.containsMouse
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

            activeFocusOnTab: header.totalRows > 0 || activeFocus
            Accessible.role: Accessible.CheckBox
            Accessible.name: qsTranslate("FileList", "全选")
            Accessible.checkable: true
            Accessible.checked: headerTrack.allSelected
            Accessible.onPressAction: {
                if (headerTrack.allSelected)
                    header.clearSelectionRequested()
                else
                    header.selectAllRequested()
            }
            Keys.onSpacePressed: {
                if (headerTrack.allSelected)
                    header.clearSelectionRequested()
                else
                    header.selectAllRequested()
            }
            Keys.onReturnPressed: {
                if (headerTrack.allSelected)
                    header.clearSelectionRequested()
                else
                    header.selectAllRequested()
            }

            Glyph {
                anchors.centerIn: parent
                width: 10
                height: 10
                visible: headerTrack.allSelected || headerTrack.someSelected
                kind: headerTrack.allSelected ? "check" : "minus"
                dpr: header.dpr
                tint: Theme.inkOnAccent
            }

            ToolTip {
                text: headerTrack.allSelected
                    ? qsTranslate("FileList", "取消全选")
                    : qsTranslate("FileList", "全选 (Ctrl+A)")
            }

            MouseArea {
                id: selectAllMouse
                anchors.fill: parent
                anchors.margins: -4
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    if (headerTrack.allSelected)
                        header.clearSelectionRequested()
                    else
                        header.selectAllRequested()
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
            label: qsTranslate("FileList", "名称")
            labelInset: 26
            sortKey: "name"
            onClicked: header.sortRequested("name")
        }

        /// The details columns are one right-anchored row, so their
        /// order, widths and visibility come from the directory's layout
        /// instead of four anchor rules that have to be edited together.
        Row {
            id: detailsHeader
            x: header.detailsLeft
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            spacing: 0

            Repeater {
                model: header.shownColumns

                SortHeader {
                    required property string modelData
                    width: header.effectiveColumnWidthFn !== null
                        ? header.effectiveColumnWidthFn(modelData) : 88
                    height: detailsHeader.height
                    label: header.columnLabelFn !== null
                        ? header.columnLabelFn(modelData) : modelData
                    sortKey: modelData
                    alignRight: modelData !== "type"
                    gutter: header.columnGutter
                    columnId: modelData
                    onClicked: header.sortRequested(modelData)
                }
            }

            Repeater {
                model: header.shownCustomColumns

                Text {
                    required property var modelData
                    width: Number(modelData.width || modelData.defaultWidth || 120)
                    height: detailsHeader.height
                    rightPadding: header.columnGutter
                    horizontalAlignment: modelData.align === "right"
                        ? Text.AlignRight : Text.AlignLeft
                    verticalAlignment: Text.AlignVCenter
                    text: String(modelData.label || modelData.id || "")
                    color: Theme.inkTertiary
                    font.family: Theme.uiFamily
                    font.pixelSize: Theme.typeCaption
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                    Accessible.ignored: true
                }
            }
        }
    }

    Rectangle {
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: Theme.ruleWidth(header.dpr)
        color: header.hairline
    }
}
