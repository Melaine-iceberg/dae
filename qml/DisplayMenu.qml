pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// The toolbar's one display menu: view mode, density, icon set, row
// thumbnails, sort key/direction, folder pinning and the split layout.
//
// It reads and writes `ExplorerPrefs` directly, so the menu has no second copy
// of the state and a second window's menu is already showing the same ticks.
// The panel itself is `Menu`, shared with the context and filter menus; this
// file owns the rows and the icon-size band pinned under them.
Menu {
    id: root

    property color accent: Theme.accent
    /// The shell's pane visibility. These are window state, not preferences,
    /// so the menu asks the window to flip them instead of writing prefs.
    property bool sidebarVisible: true
    /// The docked inspector (§11.5). Off by default, so a window that never
    /// opens it keeps the full width for the listing.
    property bool inspectorVisible: false
    property bool terminalVisible: false
    property bool flattenActive: false

    signal toggleRequested(string property)
    signal actionRequested(string id)

    readonly property var items: {
        const base = [
            { kind: "label", label: qsTr("视图") },
            { kind: "radio", group: "viewMode", value: "list", glyph: "list",
              label: qsTr("列表") },
            { kind: "radio", group: "viewMode", value: "grid", glyph: "grid",
              label: qsTr("网格") },
            { kind: "radio", group: "viewMode", value: "column", glyph: "column",
              label: qsTr("分栏") },
            { kind: "sep" },
            { kind: "action", id: "overview", label: qsTr("概览") },
            { kind: "sep" },
            { kind: "shellToggle", property: "sidebarVisible", glyph: "panel",
              label: qsTr("侧栏") },
            { kind: "shellToggle", property: "inspectorVisible", glyph: "panel",
              label: qsTr("检查器") },
            { kind: "shellToggle", property: "terminalVisible", glyph: "terminal",
              label: qsTr("终端") },
            { kind: "shellToggle", property: "flattenActive", glyph: "branch",
              label: qsTr("压平视图（展开子目录）") },
            { kind: "toggle", property: "treeInList", glyph: "folder",
              label: qsTr("树形展开列表（折叠三角）") },
            { kind: "sep" },
            { kind: "label", label: qsTr("排序") },
            { kind: "radio", group: "sortKey", value: "name", label: qsTr("名称") },
            { kind: "radio", group: "sortKey", value: "modified", label: qsTr("修改时间") },
            { kind: "radio", group: "sortKey", value: "created", label: qsTr("创建时间") },
            { kind: "radio", group: "sortKey", value: "size", label: qsTr("大小") },
            { kind: "radio", group: "sortKey", value: "type", label: qsTr("类型") },
            { kind: "radio", group: "sortKey", value: "path", label: qsTr("路径") },
            { kind: "radio", group: "sortKey", value: "tag", label: qsTr("标签") },
            { kind: "sep" },
            { kind: "label", label: qsTr("分组") },
            { kind: "radio", group: "groupKey", value: "", label: qsTr("不分组") },
            { kind: "radio", group: "groupKey", value: "name", label: qsTr("按名称") },
            { kind: "radio", group: "groupKey", value: "modified", label: qsTr("按修改时间") },
            { kind: "radio", group: "groupKey", value: "created", label: qsTr("按创建时间") },
            { kind: "radio", group: "groupKey", value: "size", label: qsTr("按大小") },
            { kind: "radio", group: "groupKey", value: "type", label: qsTr("按类型") },
            { kind: "radio", group: "groupKey", value: "tag", label: qsTr("按标签") },
            { kind: "sep" },
            { kind: "label", label: qsTr("文件夹") },
            { kind: "radio", group: "folderOrder", value: "foldersFirst", label: qsTr("文件夹优先") },
            { kind: "radio", group: "folderOrder", value: "filesFirst", label: qsTr("文件优先") },
            { kind: "radio", group: "folderOrder", value: "mixed", label: qsTr("混合排列") },
            { kind: "sep" },
            { kind: "label", label: qsTr("列") },
            { kind: "column", value: "type", label: qsTr("类型") },
            { kind: "column", value: "size", label: qsTr("大小") },
            { kind: "column", value: "modified", label: qsTr("修改时间") },
            { kind: "column", value: "created", label: qsTr("创建时间") },
            { kind: "column", value: "tags", label: qsTr("标签") }
        ]
        const rev = Extensions.revision
        void rev
        try {
            const customCols = JSON.parse(Extensions.columnsJson || "[]")
            if (Array.isArray(customCols)) {
                for (let i = 0; i < customCols.length; i += 1) {
                    const col = customCols[i]
                    if (col && col.id)
                        base.push({ kind: "column", value: String(col.id), label: String(col.label || col.id) })
                }
            }
        } catch (error) {
        }
        base.push(
            { kind: "toggle", property: "showExtensions", label: qsTr("显示扩展名") },
            { kind: "sep" },
            { kind: "label", label: qsTr("密度") },
            { kind: "radio", group: "density", value: "compact", label: qsTr("紧凑") },
            { kind: "radio", group: "density", value: "comfortable", label: qsTr("舒适") },
            { kind: "radio", group: "density", value: "spacious", label: qsTr("宽松") },
            { kind: "sep" },
            { kind: "label", label: qsTr("图标") },
            { kind: "radio", group: "iconStyle", value: "themed", label: qsTr("内置图标") },
            { kind: "radio", group: "iconStyle", value: "system", label: qsTr("系统图标") },
            { kind: "toggle", property: "rowThumbnails", glyph: "image",
              label: qsTr("行内显示缩略图") },
            { kind: "sep" },
            { kind: "toggle", property: "splitEnabled", glyph: "split",
              label: qsTr("分屏") },
            { kind: "sep" },
            { kind: "toggle", property: "syncLayout", glyph: "refresh",
              label: qsTr("所有目录使用同一布局") },
            { kind: "toggle", property: "adaptiveLayout", glyph: "grid",
              label: qsTr("按内容自动选择布局") }
        )
        return base
    }

    rows: root.everOpened ? root.normalized() : []

    function checked(item: var): bool {
        if (item.kind === "shellToggle")
            return root[item.property] === true
        if (item.kind === "toggle")
            return ExplorerPrefs[item.property] === true
        if (item.kind === "radio")
            return ExplorerPrefs[item.group] === item.value
        if (item.kind === "column")
            return (ExplorerPrefs.columns || "").split(",").indexOf(item.value) >= 0
        // Actions and labels never carry a tick; `undefined === undefined`
        // would otherwise mark the overview row.
        return false
    }

    function choose(item: var): void {
        if (item === undefined)
            return
        if (item.kind === "action") {
            root.close()
            root.actionRequested(item.id)
            return
        }
        if (item.kind === "shellToggle") {
            root.toggleRequested(item.property)
            return
        }
        if (item.kind === "toggle") {
            ExplorerPrefs.setBool(item.property, !ExplorerPrefs[item.property])
            return
        }
        if (item.kind === "radio")
            ExplorerPrefs.setString(item.group, item.value)
        if (item.kind === "column") {
            const configured = (ExplorerPrefs.columns || "").split(",").filter(function (value) {
                return value.length > 0
            })
            const index = configured.indexOf(item.value)
            if (index >= 0)
                configured.splice(index, 1)
            else
                configured.push(item.value)
            ExplorerPrefs.setString("columns", configured.join(","))
        }
    }

    function normalized() {
        const mapped = []
        for (let index = 0; index < root.items.length; index += 1) {
            const entry = root.items[index]
            const kind = entry.kind === "label" ? "header"
                : (entry.kind === "sep" ? "separator" : "item")
            mapped.push({
                kind: kind,
                label: entry.label,
                glyph: entry.glyph || "",
                checked: kind === "item" && root.checked(entry),
                checkable: kind === "item" && (entry.kind === "radio"
                    || entry.kind === "toggle" || entry.kind === "shellToggle"
                    || entry.kind === "column")
            })
        }
        return mapped
    }

    /// §6.2: the − / + pair the desktop interaction page asks for
    /// beside a zoom control, so a pointer never has to drag the
    /// strip or reach for the wheel. Declared at file scope because
    /// Qt 6.12's `qmltc` segfaults on an inline component nested
    /// inside a `Component` property wrapper.
    component ZoomStep: Item {
        id: step

        property string glyph: "minus"
        property string label: ""
        signal clicked()

        width: 24
        height: 24

        activeFocusOnTab: true
        Keys.onReturnPressed: { stepRipple.pulse(); step.clicked() }
        Keys.onSpacePressed: { stepRipple.pulse(); step.clicked() }

        Accessible.role: Accessible.Button
        Accessible.name: step.label
        Accessible.onPressAction: step.clicked()

        Rectangle {
            id: stepPlate
            anchors.fill: parent
            radius: stepMouse.pressed ? Theme.radiusButtonPress : height / 2
            color: stepMouse.pressed ? Theme.ripple
                : (stepMouse.containsMouse ? Theme.hover : "transparent")
            border.width: step.activeFocus ? 2 : 0
            border.color: Theme.accent
            Accessible.ignored: true

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }
            Behavior on radius {
                enabled: Theme.motion
                SpringAnimation { spring: Theme.springSpatialFast; damping: Theme.dampSpatialFast; epsilon: 0.25 }
            }

            InkRipple { id: stepRipple; radius: stepPlate.radius }
        }

        Glyph {
            anchors.centerIn: parent
            width: 14
            height: 14
            kind: step.glyph
            tint: stepMouse.containsMouse ? Theme.ink : Theme.inkSecondary
        }

        ToolTip { text: step.label }

        MouseArea {
            id: stepMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { stepRipple.burst(mouse.x, mouse.y) }
            onReleased: stepRipple.release()
            onCanceled: stepRipple.release()
            onClicked: step.clicked()
        }
    }

    onRowTriggered: function (index) { root.choose(root.items[index]) }

    /// The icon size is a discrete choice over a range, so it is a scroll field
    /// rather than five radio rows or a slider: the rows above already carry
    /// enough discrete ticks, the band stays put while they scroll, and the
    /// centre value can be typed directly. The field's own wheel handler takes
    /// the wheel over the band, so the menu does not scroll under it.
    footer: Component {
        Item {
            implicitHeight: 30
            /// Label + − + 80 dp field + + + value + spacing, plus 24 dp
            /// side margins; `openDisplayMenu()` also anchors a 292 dp panel
            /// so localized labels (e.g. German/French/Russian) stay unclipped.
            implicitWidth: 292

            Row {
                id: iconRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 12
                anchors.rightMargin: 12
                height: parent.height
                spacing: 8

                Text {
                    id: iconLabel
                    anchors.verticalCenter: parent.verticalCenter
                    text: qsTr("图标大小")
                    color: Theme.inkTertiary
                    font.pixelSize: Theme.typeMicro
                }

                ZoomStep {
                    anchors.verticalCenter: parent.verticalCenter
                    glyph: "minus"
                    label: qsTr("减小图标")
                    onClicked: iconField.step(-1)
                }

                ScrollField {
                    id: iconField
                    width: Math.max(80, iconRow.width - iconLabel.width
                                   - iconValue.width - 48 - 32)
                    anchors.verticalCenter: parent.verticalCenter
                    label: qsTr("图标大小")
                    from: 24
                    to: 96
                    stepSize: 1
                    /// The field writes `value` itself when it steps, which
                    /// drops a binding on it — so the preference is read once
                    /// here and re-read on every change below. Without that the
                    /// strip would stop following the wheel, the pinch and the
                    /// chords after the first step.
                    Component.onCompleted: iconField.value = ExplorerPrefs.iconSize
                    onMoved: function (value) {
                        ExplorerPrefs.setNumber("iconSize", value)
                    }
                }

                ZoomStep {
                    anchors.verticalCenter: parent.verticalCenter
                    glyph: "plus"
                    label: qsTr("增大图标")
                    onClicked: iconField.step(1)
                }

                Text {
                    id: iconValue
                    anchors.verticalCenter: parent.verticalCenter
                    text: ExplorerPrefs.iconSize
                    color: Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    width: 24
                    horizontalAlignment: Text.AlignRight
                }
            }

            Connections {
                target: ExplorerPrefs
                function onIconSizeChanged() {
                    if (iconField.value !== ExplorerPrefs.iconSize)
                        iconField.value = ExplorerPrefs.iconSize
                }
            }
        }
    }
}
