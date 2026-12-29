pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import dae.m3 1.0

// The Chrome Desktop pill Omnibox: one capsule control that serves as the
// breadcrumb trail, surface readout, path editor with autocompletion, and
// search input, complete with a leading location chip and trailing bookmark
// star + copy-path actions.
Item {
    id: bar

    /// "breadcrumb", "address", "search", or "surface".
    property string mode: "breadcrumb"
    /// False for a surface label (overview, recycle bin) and read-only trails.
    property bool interactive: true
    /// Draws the shared pill well.
    property bool framed: true
    /// In split view the active pane's bar is outlined in the accent.
    property bool paneFocused: false
    /// Non-folder surface title and glyph (overview, trash).
    property string surfaceTitle: ""
    property string surfaceGlyph: "home"
    property bool isRemote: false
    property bool isFavorite: false

    /// The listed directory's ancestors, outermost first.
    property list<string> names: []
    property list<string> paths: []

    property bool dark: true
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary

    /// §B1: a narrow window folds the trail earlier. The crumbs only get half
    /// the field, so the bar keeps a readable measure instead of filling up
    /// with ancestors that leave no room for the path editor.
    property bool compactTrail: false

    property string addressPath: ""
    property string searchMode: "name"
    property bool searchBusy: false
    property string searchText: ""

    /// Path of the breadcrumb segment whose subdirectories menu is expanded.
    property string expandedPath: ""

    signal crumbActivated(string path)
    signal ancestorsRequested(real x, real y, var names, var paths)
    signal childrenRequested(real x, real y, string path)
    signal filesDropped(var paths, string path)
    signal contextMenuRequested(real x, real y)
    signal addressRequested()
    signal addressAccepted(string path)
    signal addressCanceled()
    signal searchEdited(string value)
    signal searchCleared()
    signal searchDismissed()
    /// The field's trailing chip asked for the other search mode.
    signal modeRequested(string mode)
    signal favoriteToggled()
    signal copyPathRequested()

    implicitHeight: 34
    height: 34

    readonly property bool editing: mode === "address"
    readonly property bool searching: mode === "search"
    readonly property bool surfaceOnly: mode === "surface"
    readonly property bool breadcrumb: mode === "breadcrumb"
    readonly property bool inputFocused: addressInput.activeFocus
        || searchInput.activeFocus
    readonly property bool showTrailingActions: bar.framed && bar.interactive
        && bar.breadcrumb && bar.width >= 260
    readonly property real leadingOffset: bar.framed ? 36 : 8
    readonly property real trailingReserve: bar.showTrailingActions
        ? (bar.isRemote ? 34 : 62) : (bar.searching ? 34 : 10)

    function focusAddress(): void {
        if (mode !== "address")
            return
        addressInput.forceActiveFocus()
        addressInput.selectAll()
    }

    function focusSearch(): void {
        if (mode !== "search")
            return
        searchInput.forceActiveFocus()
        searchInput.selectAll()
    }

    function setSearchText(value: string): void {
        if (searchInput.text !== value)
            searchInput.text = value
    }

    onModeChanged: {
        if (mode === "address") {
            addressInput.text = bar.addressPath
            bar.recentPaths = Workspace.recentDirectories()
            Qt.callLater(bar.focusAddress)
        } else if (mode === "search") {
            bar.setSearchText(bar.searchText)
            Qt.callLater(bar.focusSearch)
        }
    }

    onSearchTextChanged: bar.setSearchText(searchText)

    HoverHandler {
        id: wellHover
    }

    // Chrome Omnibox capsule well: softly tinted at rest, lifting to the
    // toolbar surface with a crisp accent ring when focused or editing.
    Rectangle {
        id: well
        anchors.fill: parent
        visible: bar.framed
        radius: height / 2
        color: (bar.inputFocused || bar.editing || bar.searching)
            ? Theme.toolbar
            : (wellHover.hovered ? Theme.fieldHover : Theme.field)
        border.width: (bar.inputFocused || bar.paneFocused)
            ? 2
            : ((bar.editing || bar.searching) ? 1 : 0)
        border.color: (bar.inputFocused || bar.paneFocused)
            ? bar.accent : Theme.hairline

        Behavior on color {
            enabled: Theme.motion
            ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
        }
    }

    // Leading context icon chip (Chrome's site-info / search pill on the left
    // of the Omnibox). While searching it is the way out: the query and the
    // field go together, so the pill turns into a back arrow (§A3).
    Item {
        id: leadingChip
        visible: bar.framed
        x: 5
        anchors.verticalCenter: parent.verticalCenter
        width: 24
        height: 24

        Rectangle {
            anchors.fill: parent
            radius: width / 2
            color: (bar.editing || bar.searching)
                ? Theme.accentSoft
                : (leadingMouse.containsMouse ? Theme.hover
                    : (Theme.dark ? Theme.surfaceContainer : Theme.toolbar))

            Behavior on color {
                enabled: Theme.motion
                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
            }

            InkRipple { id: leadingRipple; radius: parent.height / 2 }
        }

        Glyph {
            anchors.centerIn: parent
            width: 13
            height: 13
            kind: bar.searching ? "arrowLeft"
                : (bar.surfaceOnly ? bar.surfaceGlyph
                    : (bar.isRemote ? "cloud" : "folder"))
            tint: (bar.editing || bar.searching) ? bar.accent : Theme.inkSecondary
        }

        Accessible.role: Accessible.Button
        Accessible.name: bar.searching ? qsTr("退出搜索")
            : (bar.surfaceOnly ? bar.surfaceTitle : qsTr("编辑路径"))
        Accessible.onPressAction: {
            if (bar.searching)
                bar.searchDismissed()
            else if (bar.interactive && bar.breadcrumb)
                bar.addressRequested()
        }

        MouseArea {
            id: leadingMouse
            anchors.fill: parent
            enabled: bar.interactive
            hoverEnabled: true
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
            onPressed: function (mouse) { leadingRipple.burst(mouse.x, mouse.y) }
            onReleased: leadingRipple.release()
            onCanceled: leadingRipple.release()
            onClicked: function (mouse) {
                if (bar.searching)
                    bar.searchDismissed()
                else if (bar.breadcrumb)
                    bar.addressRequested()
                else if (bar.editing)
                    bar.focusAddress()
            }
        }
    }

    // Surface title readout when showing Overview or Recycle Bin inside the
    // unified Omnibox pill.
    Text {
        visible: bar.surfaceOnly
        anchors.left: parent.left
        anchors.leftMargin: bar.leadingOffset
        anchors.right: parent.right
        anchors.rightMargin: 14
        anchors.verticalCenter: parent.verticalCenter
        text: bar.surfaceTitle
        color: bar.textColor
        font.pixelSize: Theme.typeBody
        font.weight: Theme.weightStrong
        textFormat: Text.PlainText
        elide: Text.ElideRight
    }

    // ── Breadcrumb ──────────────────────────────────────────────────────────
    readonly property real fontSize: Theme.typeRow
    readonly property real crumbGap: 3
    readonly property real crumbPad: 9
    readonly property real chevronWidth: 16
    readonly property real plateHeight: 24
    readonly property real ellipsisWidth: 24
    readonly property real maxAncestorWidth: 160
    readonly property real maxCurrentWidth: 256
    readonly property real minCurrentWidth: bar.crumbPad + bar.fontSize * 2
        + (bar.interactive ? (4 + bar.chevronWidth) : bar.crumbPad)

    Text {
        id: nameMeasureNormal
        visible: false
        font.pixelSize: bar.fontSize
        font.weight: Font.Normal
        textFormat: Text.PlainText
    }

    Text {
        id: nameMeasureEmphasis
        visible: false
        font.pixelSize: bar.fontSize
        font.weight: Theme.weightEmphasis
        textFormat: Text.PlainText
    }

    TextMetrics {
        id: separatorMeasure
        text: "\u203A"
        font.pixelSize: bar.fontSize
    }

    readonly property real unit: separatorMeasure.advanceWidth
        + bar.crumbGap * 2

    property var crumbs: []
    property list<string> hiddenNames: []
    property list<string> hiddenPaths: []

    function gapAfter(entry: var): real {
        if (!bar.interactive || entry.ellipsis === true)
            return bar.unit
        return bar.crumbGap
    }

    function crumbWidth(name: string, current: bool): real {
        const measure = current ? nameMeasureEmphasis : nameMeasureNormal
        measure.text = name
        const measured = Math.ceil(measure.implicitWidth) + 1
        const nameWidth = Math.min(measured,
                                   current ? bar.maxCurrentWidth
                                           : bar.maxAncestorWidth)
        return nameWidth + bar.crumbPad
            + (bar.interactive ? (4 + bar.chevronWidth) : bar.crumbPad)
    }

    function fit(all: var): var {
        const count = all.length
        if (count <= 2)
            return { "visible": all, "hidden": [] }

        const budget = bar.compactTrail ? trail.width * 0.5 : trail.width
        const widths = []
        let total = 0
        for (let index = 0; index < count; index += 1) {
            const width = bar.crumbWidth(all[index].name, all[index].current)
            widths.push(width)
            total += width
            if (index < count - 1)
                total += bar.gapAfter(all[index])
        }
        if (total <= budget)
            return { "visible": all, "hidden": [] }

        let used = widths[0] + bar.gapAfter(all[0]) + bar.ellipsisWidth + bar.unit
            + widths[count - 1]
        let start = count - 1
        while (start > 1 && used + widths[start - 1] + bar.gapAfter(all[start - 1]) <= budget) {
            used += widths[start - 1] + bar.gapAfter(all[start - 1])
            start -= 1
        }

        if (start <= 1)
            return { "visible": all, "hidden": [] }

        const visible = [all[0], { "ellipsis": true }]
        for (let index = start; index < count; index += 1)
            visible.push(all[index])
        return { "visible": visible, "hidden": all.slice(1, start) }
    }

    function place(entries: var): var {
        let x = 0
        for (let index = 0; index < entries.length; index += 1) {
            const entry = entries[index]
            entry.width = entry.ellipsis === true
                ? bar.ellipsisWidth : bar.crumbWidth(entry.name, entry.current)
            entry.x = index === 0 ? 0 : x + bar.gapAfter(entries[index - 1])
            x = entry.x + entry.width
        }

        const last = entries[entries.length - 1]
        if (entries.length > 1) {
            const room = trail.width - last.x
            if (last.width > room)
                last.width = Math.min(last.width,
                                      Math.max(room, bar.minCurrentWidth))
        }
        return entries
    }

    function sameCrumbs(left: var, right: var): bool {
        if (left.length !== right.length)
            return false
        for (let index = 0; index < left.length; index += 1) {
            const a = left[index]
            const b = right[index]
            if (a.ellipsis !== b.ellipsis)
                return false
            if (a.path !== b.path || a.current !== b.current)
                return false
            if (Math.round(a.width) !== Math.round(b.width))
                return false
        }
        return true
    }

    property bool rebuildQueued: false

    function scheduleRebuild(): void {
        if (!bar.breadcrumb || bar.width <= 0 || trail.width <= 0)
            return
        if (bar.rebuildQueued)
            return
        bar.rebuildQueued = true
        Qt.callLater(bar.rebuild)
    }

    function rebuild(): void {
        bar.rebuildQueued = false
        if (!bar.breadcrumb || bar.width <= 0 || trail.width <= 0)
            return
        const count = Math.min(bar.names.length, bar.paths.length)
        const all = []
        for (let index = 0; index < count; index += 1) {
            all.push({
                "name": bar.names[index],
                "path": bar.paths[index],
                "current": index === count - 1
            })
        }

        const fitted = bar.fit(all)
        const placed = bar.place(fitted.visible)
        if (bar.sameCrumbs(bar.crumbs, placed))
            return

        bar.hiddenNames = fitted.hidden.map(function (crumb) {
            return crumb.name
        })
        bar.hiddenPaths = fitted.hidden.map(function (crumb) {
            return crumb.path
        })
        bar.crumbs = placed
    }

    onNamesChanged: bar.scheduleRebuild()
    onPathsChanged: bar.scheduleRebuild()
    onWidthChanged: bar.scheduleRebuild()
    onInteractiveChanged: bar.scheduleRebuild()
    onCompactTrailChanged: bar.scheduleRebuild()
    onTrailingReserveChanged: bar.scheduleRebuild()
    onBreadcrumbChanged: if (breadcrumb) bar.scheduleRebuild()
    Component.onCompleted: bar.scheduleRebuild()

    Item {
        id: trail
        x: bar.leadingOffset
        y: 0
        width: Math.max(0, bar.width - bar.leadingOffset - bar.trailingReserve)
        height: bar.height
        visible: bar.breadcrumb
        clip: true
        onWidthChanged: bar.scheduleRebuild()

        MouseArea {
            Accessible.ignored: true
            anchors.fill: parent
            acceptedButtons: bar.interactive
                ? (Qt.LeftButton | Qt.RightButton) : Qt.RightButton
            cursorShape: bar.interactive ? Qt.IBeamCursor : Qt.ArrowCursor

            onClicked: function (mouse) {
                if (mouse.button === Qt.RightButton) {
                    const point = mapToItem(null, mouse.x, mouse.y)
                    bar.contextMenuRequested(point.x, point.y)
                    return
                }
                if (bar.interactive)
                    bar.addressRequested()
            }
        }

        Repeater {
            model: bar.crumbs

            Item {
                id: slot
                required property int index
                required property var modelData

                x: slot.modelData.x
                width: slot.modelData.width
                height: bar.plateHeight
                anchors.verticalCenter: parent.verticalCenter
                Accessible.role: Accessible.Link
                Accessible.name: slot.modelData.ellipsis === true
                    ? qsTr("显示完整路径") : slot.modelData.name

                property bool dropActive: false
                readonly property bool expanded: bar.interactive
                    && slot.modelData.ellipsis !== true
                    && bar.expandedPath !== ""
                    && bar.expandedPath === slot.modelData.path

                DropArea {
                    anchors.fill: parent
                    keys: ["text/uri-list"]
                    enabled: slot.modelData.ellipsis !== true

                    onEntered: function (drag) {
                        slot.dropActive = true
                        drag.accept(Qt.CopyAction)
                    }
                    onPositionChanged: function (drag) {
                        slot.dropActive = true
                        drag.accept(Qt.CopyAction)
                    }
                    onExited: slot.dropActive = false
                    onDropped: function (drop) {
                        slot.dropActive = false
                        const urls = []
                        for (let index = 0; index < drop.urls.length; index += 1)
                            urls.push(String(drop.urls[index]))
                        // qmllint disable missing-property
                        const paths = Workspace.localDropPaths(urls)
                        if (paths.length === 0) {
                            drop.accepted = false
                            return
                        }
                        // qmllint enable missing-property
                        drop.accept(Qt.CopyAction)
                        bar.filesDropped(paths, slot.modelData.path)
                    }
                }

                Rectangle {
                    anchors.fill: parent
                    visible: slot.dropActive
                    radius: height / 2
                    color: Theme.accentSoft
                    border.width: 2
                    border.color: Theme.accent
                    z: 5
                    Accessible.ignored: true
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    x: -bar.crumbGap - width
                    visible: slot.index > 0 && (!bar.interactive
                        || (slot.index <= bar.crumbs.length
                            && bar.crumbs[slot.index - 1] !== undefined
                            && bar.crumbs[slot.index - 1].ellipsis === true))
                    text: "\u203A"
                    color: Theme.inkTertiary
                    font.pixelSize: bar.fontSize
                    Accessible.ignored: true
                }

                Rectangle {
                    id: plate
                    anchors.fill: parent
                    radius: (plateMouse.pressed && slot.modelData.current !== true)
                        ? Theme.radiusButtonPress : height / 2
                    color: slot.modelData.current === true
                        ? Theme.selection
                        : ((plateMouse.containsMouse || chevronMouse.containsMouse || slot.expanded)
                            ? Theme.hover : "transparent")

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
                        id: plateRipple
                        radius: plate.radius
                    }

                    MouseArea {
                        id: plateMouse
                        anchors.fill: parent
                        acceptedButtons: Qt.LeftButton | Qt.RightButton
                        hoverEnabled: true
                        cursorShape: slot.modelData.current === true
                            ? Qt.ArrowCursor : Qt.PointingHandCursor

                        onPressed: function (mouse) {
                            if (mouse.button === Qt.LeftButton && slot.modelData.current !== true)
                                plateRipple.burst(mouse.x, mouse.y)
                        }
                        onReleased: plateRipple.release()
                        onCanceled: plateRipple.release()
                        onClicked: function (mouse) {
                            if (mouse.button === Qt.RightButton) {
                                const point = plateMouse.mapToItem(null,
                                                                   mouse.x, mouse.y)
                                bar.contextMenuRequested(point.x, point.y)
                                return
                            }
                            if (slot.modelData.ellipsis === true) {
                                const anchor = plate.mapToItem(null, 0,
                                                               plate.height + 4)
                                bar.ancestorsRequested(anchor.x, anchor.y,
                                                       bar.hiddenNames,
                                                       bar.hiddenPaths)
                            } else if (slot.modelData.current !== true) {
                                bar.crumbActivated(slot.modelData.path)
                            }
                        }
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: slot.modelData.ellipsis === true ? 4 : bar.crumbPad
                        anchors.right: slot.modelData.ellipsis === true ? parent.right : chevronButton.left
                        anchors.rightMargin: slot.modelData.ellipsis === true ? 4 : 2
                        anchors.verticalCenter: parent.verticalCenter
                        horizontalAlignment: slot.modelData.ellipsis === true
                            ? Text.AlignHCenter : Text.AlignLeft
                        text: slot.modelData.ellipsis === true
                            ? "\u2026" : slot.modelData.name
                        color: slot.modelData.current === true
                            ? Theme.selectionInk
                            : ((plateMouse.containsMouse || chevronMouse.containsMouse || slot.expanded)
                                ? bar.textColor : bar.mutedColor)
                        font.pixelSize: bar.fontSize
                        font.weight: slot.modelData.current === true
                            ? Theme.weightEmphasis : Font.Normal
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                    }

                    Item {
                        id: chevronButton

                        z: 2
                        anchors.right: parent.right
                        anchors.rightMargin: 2
                        anchors.verticalCenter: parent.verticalCenter
                        width: bar.chevronWidth
                        height: parent.height
                        visible: bar.interactive && slot.modelData.ellipsis !== true

                        Rectangle {
                            anchors.fill: parent
                            anchors.topMargin: 2
                            anchors.bottomMargin: 2
                            radius: height / 2
                            color: slot.expanded || chevronMouse.containsMouse
                                ? Theme.hover : "transparent"

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                            }
                        }

                        Glyph {
                            anchors.centerIn: parent
                            width: 10
                            height: 10
                            kind: "chevronRight"
                            rotation: slot.expanded ? 90 : 0
                            tint: (chevronMouse.containsMouse || slot.expanded)
                                ? bar.textColor
                                : (slot.modelData.current === true
                                    ? Theme.selectionInk : Theme.inkTertiary)

                            Behavior on rotation {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.5
                                }
                            }
                        }

                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("打开子目录")
                        Accessible.onPressAction: {
                            const anchor = chevronButton.mapToItem(null, 0,
                                                                   chevronButton.height + 4)
                            bar.childrenRequested(anchor.x, anchor.y,
                                                  slot.modelData.path)
                        }

                        MouseArea {
                            id: chevronMouse
                            anchors.fill: parent
                            acceptedButtons: Qt.LeftButton
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                const anchor = chevronButton.mapToItem(null, 0,
                                                                       chevronButton.height + 4)
                                bar.childrenRequested(anchor.x, anchor.y,
                                                      slot.modelData.path)
                            }
                        }
                    }
                }
            }
        }
    }

    // Trailing inline Chrome Omnibox actions: Copy Path & Bookmark Star.
    Row {
        id: trailingActions
        visible: bar.showTrailingActions
        anchors.right: parent.right
        anchors.rightMargin: 6
        anchors.verticalCenter: parent.verticalCenter
        spacing: 2

        Item {
            width: 24
            height: 24

            Rectangle {
                anchors.fill: parent
                radius: width / 2
                color: copyPathMouse.containsMouse ? Theme.hover : "transparent"

                InkRipple { id: copyPathRipple; radius: parent.height / 2 }
            }

            Glyph {
                anchors.centerIn: parent
                width: 13
                height: 13
                kind: "copy"
                tint: copyPathMouse.containsMouse ? bar.textColor : Theme.inkTertiary
            }

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("复制路径")
            Accessible.onPressAction: bar.copyPathRequested()

            MouseArea {
                id: copyPathMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { copyPathRipple.burst(mouse.x, mouse.y) }
                onReleased: copyPathRipple.release()
                onCanceled: copyPathRipple.release()
                onClicked: bar.copyPathRequested()
            }

            ToolTip { text: qsTr("复制路径") }
        }

        Item {
            visible: !bar.isRemote
            width: 24
            height: 24

            Rectangle {
                anchors.fill: parent
                radius: width / 2
                color: bar.isFavorite
                    ? Theme.accentSoft
                    : (starMouse.containsMouse ? Theme.hover : "transparent")

                Behavior on color {
                    enabled: Theme.motion
                    ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                }

                InkRipple { id: starRipple; radius: parent.height / 2 }
            }

            Glyph {
                anchors.centerIn: parent
                width: 14
                height: 14
                kind: "star"
                wash: bar.isFavorite ? 0.9 : 0.25
                tint: bar.isFavorite
                    ? bar.accent
                    : (starMouse.containsMouse ? bar.textColor : Theme.inkTertiary)
            }

            Accessible.role: Accessible.Button
            Accessible.name: bar.isFavorite ? qsTr("取消固定") : qsTr("固定到侧边栏")
            Accessible.onPressAction: bar.favoriteToggled()

            MouseArea {
                id: starMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onPressed: function (mouse) { starRipple.burst(mouse.x, mouse.y) }
                onReleased: starRipple.release()
                onCanceled: starRipple.release()
                onClicked: bar.favoriteToggled()
            }

            ToolTip {
                text: bar.isFavorite ? qsTr("取消固定") : qsTr("固定到侧边栏")
            }
        }
    }

    // ── Address ─────────────────────────────────────────────────────────────
    TextInput {
        id: addressInput
        Accessible.role: Accessible.EditableText
        Accessible.name: qsTr("路径")

        anchors.left: parent.left
        anchors.leftMargin: bar.leadingOffset
        anchors.right: parent.right
        anchors.rightMargin: 14
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        visible: bar.editing
        enabled: bar.interactive
        verticalAlignment: TextInput.AlignVCenter
        text: ""
        color: bar.textColor
        selectionColor: bar.accent
        selectedTextColor: Theme.inkOnAccent
        font.family: Theme.monoFamily
        font.pixelSize: Theme.typeCaption
        selectByMouse: true
        clip: true

        onActiveFocusChanged: {
            if (!activeFocus && bar.editing)
                bar.addressCanceled()
            if (!activeFocus)
                bar.closeCompletions()
        }

        onTextEdited: bar.updateCompletions()

        Keys.onEscapePressed: {
            if (bar.completions.length > 0) {
                bar.closeCompletions()
                return
            }
            focus = false
        }
        Keys.onDownPressed: function (event) {
            event.accepted = bar.completions.length > 0
            if (event.accepted)
                bar.moveCompletion(1)
        }
        Keys.onUpPressed: function (event) {
            event.accepted = bar.completions.length > 0
            if (event.accepted)
                bar.moveCompletion(-1)
        }
        Keys.onTabPressed: function (event) {
            event.accepted = bar.acceptCompletion(true)
        }

        onAccepted: {
            // Only substitute a suggestion when the user explicitly highlighted
            // one; otherwise honour the exact path typed into the omnibox.
            if (bar.completionIndex >= 0 && bar.acceptCompletion(false))
                return
            let target = text.trim()
            if (target.length >= 2
                    && target.charAt(0) === '"'
                    && target.charAt(target.length - 1) === '"')
                target = target.substring(1, target.length - 1)
            const expanded = String(Workspace.expandTypedPath(target))
            focus = false
            if (expanded.length > 0)
                bar.addressAccepted(expanded)
        }
    }

    /// ── Address completion ─────────────────────────────────────────────────
    property list<string> completions: []
    property int completionIndex: -1
    property string completionDir: ""
    property list<string> completionNames: []
    property list<string> recentPaths: []

    function splitTypedPath(text: string): var {
        let cut = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        if (cut < 0)
            return { "parent": "", "prefix": "" }
        return {
            "parent": text.substring(0, cut + 1),
            "prefix": text.substring(cut + 1)
        }
    }

    function closeCompletions(): void {
        bar.completions = []
        bar.completionIndex = -1
    }

    function updateCompletions(): void {
        if (!bar.editing || !bar.interactive) {
            bar.closeCompletions()
            return
        }
        const split = bar.splitTypedPath(addressInput.text)
        if (split.parent === "") {
            const prefix = split.prefix.toLowerCase()
            const matches = []
            const names = bar.recentPaths
            for (let index = 0; index < names.length && matches.length < 8; index += 1) {
                const path = String(names[index])
                if (prefix === "" || path.toLowerCase().indexOf(prefix) === 0)
                    matches.push(path)
            }
            bar.completions = matches
            bar.completionIndex = matches.length > 0 ? 0 : -1
            return
        }
        if (split.parent !== bar.completionDir) {
            bar.completionDir = split.parent
            bar.completionNames = Workspace.subdirectories(split.parent)
        }
        const prefix = split.prefix.toLowerCase()
        const matches = []
        const names = bar.completionNames
        for (let index = 0; index < names.length && matches.length < 8; index += 1) {
            const name = String(names[index])
            if (prefix === "" || name.toLowerCase().indexOf(prefix) === 0)
                matches.push(split.parent + name)
        }
        bar.completions = matches
        bar.completionIndex = matches.length > 0 ? 0 : -1
    }

    function moveCompletion(step: int): void {
        if (bar.completions.length === 0)
            return
        const count = bar.completions.length
        bar.completionIndex = (bar.completionIndex + step + count) % count
    }

    function acceptCompletion(continueEditing: bool): bool {
        if (bar.completions.length === 0 || bar.completionIndex < 0)
            return false
        const target = bar.completions[bar.completionIndex]
        bar.closeCompletions()
        if (continueEditing) {
            const separator = target.indexOf("\\") >= 0 ? "\\" : "/"
            addressInput.text = /[\\/]$/.test(target) ? target : target + separator
            addressInput.cursorPosition = addressInput.text.length
            bar.updateCompletions()
            return true
        }
        addressInput.focus = false
        bar.addressAccepted(target)
        return true
    }

    readonly property bool completionsOpen: bar.visible && bar.editing && bar.completions.length > 0
    readonly property bool useWindowCompletion: Shell.supportsPositionedOverlays()
    // qmllint disable incompatible-type
    readonly property Window hostWindow: bar.Window.window
    // qmllint enable incompatible-type
    property var completionBounds: ({
        "gx": 0,
        "gy": 0,
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    function updateCompletionBounds(): void {
        if (!bar.useWindowCompletion || !bar.completionsOpen || bar.hostWindow === null)
            return
        const winPt = bar.mapToItem(null, 0, bar.height + 6)
        bar.completionBounds = completionWindow.anchorBounds(winPt.x, winPt.y)
    }

    onCompletionsOpenChanged: {
        if (completionsOpen)
            bar.updateCompletionBounds()
    }

    Connections {
        target: bar
        function onXChanged(): void { bar.updateCompletionBounds() }
        function onYChanged(): void { bar.updateCompletionBounds() }
        function onWidthChanged(): void { bar.updateCompletionBounds() }
        function onHeightChanged(): void { bar.updateCompletionBounds() }
    }

    Connections {
        target: bar.hostWindow
        function onXChanged(): void { bar.updateCompletionBounds() }
        function onYChanged(): void { bar.updateCompletionBounds() }
        function onWidthChanged(): void { bar.updateCompletionBounds() }
        function onHeightChanged(): void { bar.updateCompletionBounds() }
    }

    Component {
        id: completionListComponent

        Column {
            id: completionColumn
            width: parent !== null ? parent.width : Math.max(0, bar.width - 10)
            spacing: 1

            Repeater {
                model: bar.completions

                Rectangle {
                    id: completionRow

                    required property int index
                    required property string modelData

                    readonly property bool chosen: bar.completionIndex === completionRow.index

                    width: completionColumn.width
                    height: 32
                    radius: Theme.radiusMd
                    color: chosen ? Theme.selection
                        : (itemMouse.containsMouse ? Theme.hover : "transparent")

                    InkRipple {
                        id: completionRipple
                        radius: Theme.radiusMd
                    }

                    Accessible.role: Accessible.ListItem
                    Accessible.name: completionRow.modelData
                    Accessible.selectable: true
                    Accessible.selected: completionRow.chosen
                    Accessible.onPressAction: {
                        bar.completionIndex = completionRow.index
                        bar.acceptCompletion(false)
                    }

                    Glyph {
                        x: 10
                        anchors.verticalCenter: parent.verticalCenter
                        width: 14
                        height: 14
                        kind: bar.splitTypedPath(addressInput.text).parent === ""
                            ? "clock" : "folder"
                        tint: completionRow.chosen ? Theme.selectionInk : Theme.inkTertiary
                    }

                    Text {
                        anchors.left: parent.left
                        anchors.leftMargin: 32
                        anchors.right: parent.right
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        text: completionRow.modelData
                        color: completionRow.chosen
                            ? Theme.selectionInk : bar.textColor
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.typeCaption
                        font.weight: completionRow.chosen
                            ? Theme.weightEmphasis : Font.Normal
                        textFormat: Text.PlainText
                        elide: Text.ElideMiddle
                    }

                    MouseArea {
                        id: itemMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onPressed: function (mouse) { completionRipple.burst(mouse.x, mouse.y) }
                        onReleased: completionRipple.release()
                        onCanceled: completionRipple.release()
                        onClicked: {
                            bar.completionIndex = completionRow.index
                            bar.acceptCompletion(false)
                        }
                    }
                }
            }
        }
    }

    BackdropWindow {
        id: completionWindow

        hostWindow: bar.hostWindow
        darkTheme: bar.dark
        cornerRadius: Theme.radiusLg
        nonActivating: true
        dismissOnHostInput: false

        visible: bar.useWindowCompletion && bar.completionsOpen
            && (bar.hostWindow === null || bar.hostWindow.visible)
        width: Math.max(80, Math.round(bar.width))
        height: Math.max(32, Math.round(bar.completions.length * 33 + 9))
        x: Math.round(Math.max(bar.completionBounds.sx + 8,
                               Math.min(bar.completionBounds.gx,
                                        bar.completionBounds.sx + bar.completionBounds.sw - width - 8)))
        y: Math.round(Math.max(bar.completionBounds.sy + 8,
                               Math.min(bar.completionBounds.gy,
                                        bar.completionBounds.sy + bar.completionBounds.sh - height - 8)))

        onVisibleChanged: {
            if (visible)
                bar.updateCompletionBounds()
        }

        Rectangle {
            anchors.fill: parent
            radius: completionWindow.plateRadius
            color: completionWindow.plateColor
            border.width: completionWindow.plateBorderWidth
            border.color: completionWindow.plateBorderColor

            Loader {
                x: 5
                y: 5
                width: Math.max(0, parent.width - 10)
                active: completionWindow.visible
                sourceComponent: completionListComponent
            }
        }
    }

    // Inline fallback when positioned non-grab windows are unavailable (Wayland).
    Rectangle {
        id: completionPopup

        visible: !bar.useWindowCompletion && bar.completionsOpen
        x: 0
        y: bar.height + 6
        width: bar.width
        height: Math.max(32, bar.completions.length * 33 + 9)
        radius: Theme.radiusLg
        color: Theme.raised
        border.width: 1
        border.color: Theme.overlayLine
        z: 60

        Accessible.role: Accessible.List

        Loader {
            x: 5
            y: 5
            width: Math.max(0, parent.width - 10)
            active: completionPopup.visible
            sourceComponent: completionListComponent
        }
    }

    // ── Search ──────────────────────────────────────────────────────────────
    Text {
        anchors.left: parent.left
        anchors.leftMargin: bar.leadingOffset
        anchors.right: searchModeChip.left
        anchors.rightMargin: 4
        anchors.verticalCenter: parent.verticalCenter
        visible: bar.searching && searchInput.text.length === 0
        text: bar.searchMode === "content" ? qsTr("搜索文件内容") : qsTr("搜索名称")
        color: Theme.inkTertiary
        font.pixelSize: Theme.typeBody
        textFormat: Text.PlainText
        elide: Text.ElideRight
    }

    TextInput {
        id: searchInput
        anchors.left: parent.left
        anchors.leftMargin: bar.leadingOffset
        anchors.right: searchModeChip.left
        anchors.rightMargin: 4
        anchors.verticalCenter: parent.verticalCenter
        visible: bar.searching
        enabled: bar.interactive
        color: bar.textColor
        selectionColor: bar.accent
        selectedTextColor: Theme.inkOnAccent
        font.pixelSize: Theme.typeBody
        selectByMouse: true
        clip: true
        activeFocusOnTab: true

        Accessible.role: Accessible.EditableText
        Accessible.name: qsTr("搜索")
        Accessible.description: bar.searchMode === "content"
            ? qsTr("搜索文件内容") : qsTr("搜索名称")

        onTextEdited: bar.searchEdited(text)
        onAccepted: bar.searchEdited(text)

        Keys.onEscapePressed: {
            if (text.length > 0) {
                text = ""
                bar.searchEdited("")
                return
            }
            focus = false
            bar.searchDismissed()
        }
    }

    /// §A3: the mode switch sits at the field's trailing end, so "who is
    /// answering" is read where the query is typed. It names the mode that is
    /// live; pressing it asks for the other one.
    M3Chip {
        id: searchModeChip

        anchors.right: searchTrailing.left
        anchors.rightMargin: 2
        anchors.verticalCenter: parent.verticalCenter
        height: 24
        visible: bar.searching
        label: bar.searchMode === "content" ? qsTr("内容") : qsTr("文件名")
        tip: bar.isRemote
            ? qsTr("远程/压缩包仅支持按名搜索")
            : (bar.searchMode === "content"
                ? qsTr("切换到文件名搜索") : qsTr("切换到内容搜索"))
        opacity: bar.isRemote ? 0.6 : 1
        onClicked: {
            if (!bar.isRemote)
                bar.modeRequested(bar.searchMode === "content" ? "name" : "content")
        }
    }

    Item {
        id: searchTrailing
        anchors.right: parent.right
        anchors.rightMargin: 6
        anchors.verticalCenter: parent.verticalCenter
        width: 24
        height: 24
        visible: bar.searching

        enabled: !bar.searchBusy && searchInput.text.length > 0
        Accessible.role: Accessible.Button
        Accessible.name: qsTr("清除搜索")
        Accessible.onPressAction: {
            searchInput.text = ""
            bar.searchCleared()
        }

        ChromeSpinner {
            anchors.centerIn: searchTrailing
            visible: bar.searchBusy
            width: 14
            height: 14
            running: bar.searchBusy
            color: bar.accent
            strokeWidth: 1.8
            reduceMotion: !Theme.motion
        }

        Rectangle {
            anchors.fill: parent
            radius: width / 2
            visible: !bar.searchBusy && searchInput.text.length > 0
            color: clearSearchMouse.containsMouse ? Theme.hover : "transparent"
            InkRipple { id: clearSearchRipple; radius: parent.height / 2 }
        }

        Glyph {
            anchors.centerIn: searchTrailing
            visible: !bar.searchBusy && searchInput.text.length > 0
            width: 10
            height: 10
            kind: "close"
            tint: clearSearchMouse.containsMouse ? bar.textColor : bar.mutedColor
        }

        MouseArea {
            id: clearSearchMouse
            anchors.fill: searchTrailing
            hoverEnabled: true
            enabled: !bar.searchBusy && searchInput.text.length > 0
            cursorShape: Qt.PointingHandCursor
            onPressed: function (mouse) { clearSearchRipple.burst(mouse.x, mouse.y) }
            onReleased: clearSearchRipple.release()
            onCanceled: clearSearchRipple.release()
            onClicked: {
                searchInput.text = ""
                bar.searchCleared()
            }
        }
    }
}
