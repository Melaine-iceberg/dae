pragma ComponentBehavior: Bound
import QtQuick

// A scroll field: a horizontal strip of values with the selection in the
// centre, drawn on a cylinder so the values to the side recede and fade.
//
// `DisplayMenu.qml` uses it for the icon size, where a slider had to stand in
// for a discrete choice. Five modes of input, all reaching the same `moved`:
// the wheel steps one value per notch, a drag scrolls the strip and snaps to
// the nearest step when released, a click on an inactive value jumps to it, the
// left/right keys step, and a click on the selected value turns it into an
// editable field.
//
// Two renderings share one strip. With the shader (`shaders/scrollfield.frag`)
// the strip is grabbed live and bent round a cylinder; without it — the
// fallback — the same strip is shown flat, with the fade done per value from
// its distance from the centre. The second is not a placeholder: the values,
// the selection and every interaction are identical, only the projection is
// missing.
Item {
    id: root

    /// The first and last value, and the step between them.
    property int from: 0
    property int to: 100
    property int stepSize: 1
    /// The selected value. Bound two-way by the caller, or left to `moved`.
    property int value: from
    /// Fired on every change, including each step of a drag.
    signal moved(int value)

    /// Row height: 28, 32 or 40. Desktop defaults to 32.
    property int rowHeight: Theme.controlLg
    /// Distance between neighbouring values, in dp. Wide enough that two
    /// values never read as one at the faded rim.
    property real pitch: 34
    /// Accessible name for the whole field. Not `name`: that is reserved on
    /// `Item` and declaring it stops the component from loading at all.
    property string label: qsTr("数值")
    /// Optional measurement unit rendered beside the drum (e.g. "px", "MB/s").
    property string unit: ""
    /// Whether the shader path may be used. Off forces the linear fallback.
    property bool shaderEnabled: true

    implicitHeight: rowHeight
    implicitWidth: 200

    Accessible.role: Accessible.Slider
    Accessible.name: root.unit !== "" ? root.label + " (" + root.unit + ")" : root.label
    Accessible.description: qsTr("左右方向键调整，点选中值可输入")
    Accessible.onPressAction: root.step(1)

    activeFocusOnTab: true

    readonly property int count: Math.max(1, Math.floor((to - from) / stepSize) + 1)
    readonly property int index: Math.max(0, Math.min(count - 1,
                                                       Math.round((value - from) / stepSize)))

    readonly property real dpr: Screen.devicePixelRatio
    /// Whether the selected value is being typed. Read-only from outside:
    /// entering and leaving input mode is the field's own business, driven by
    /// a click on the centre value, Enter or Escape.
    property bool editing: false

    /// The strip's scroll position in steps. Fractional while dragging, so the
    /// values glide; an integer at rest.
    property real offset: index
    /// True while the pointer is dragging the strip. The offset follows the
    /// finger then; otherwise it follows `index`.
    property bool dragging: false

    /// True while the cylinder shader is actually drawing. `ShaderEffect.status`
    /// reports `Error` when the `.qsb` is missing or the driver rejects it, and
    /// that is the only honest way to know — the fallback must not depend on a
    /// preference being set.
    readonly property bool shaderActive: root.shaderEnabled && cylinder.status === ShaderEffect.Compiled

    onIndexChanged: if (!root.dragging) root.offset = index

    function clampIndex(raw: int): int {
        return Math.max(0, Math.min(count - 1, raw))
    }

    /// Moves by whole steps and reports the result.
    function step(delta: int): void {
        const next = clampIndex(index + delta)
        if (next === index)
            return
        root.value = from + next * stepSize
        root.moved(root.value)
    }

    /// Jumps to an absolute index, used by a click on an inactive value.
    function jumpTo(raw: int): void {
        const next = clampIndex(raw)
        root.value = from + next * stepSize
        root.moved(root.value)
    }

    /// Ends a drag: the strip settles on the nearest step and the value follows
    /// it. Both are set here rather than only the offset, so the two can never
    /// rest on different values.
    function settle(): void {
        const nearest = clampIndex(Math.round(root.offset))
        root.dragging = false
        root.offset = nearest
        if (nearest !== root.index)
            root.jumpTo(nearest)
    }

    Behavior on offset {
        enabled: Theme.motion && !root.editing
        SpringAnimation {
            spring: Theme.springSpatialFast
            damping: Theme.dampSpatialFast
            epsilon: 0.01
        }
    }

    // The strip: every value in range, positioned by the scroll offset. It is
    // rendered offscreen and grabbed, because the shader has to bend it.
    Item {
        id: strip

        x: -100000
        y: -100000
        width: Math.max(stripViewport.width, root.pitch * 3)
        height: root.height

        Repeater {
            model: root.count

            Text {
                id: cell

                required property int index

                readonly property real delta: index - root.offset
                readonly property real distance: Math.abs(delta)

                // Where this value sits in the strip: `offset` slides the whole
                // row so the selected value is centred.
                x: strip.width / 2 - width / 2 + delta * root.pitch
                y: (strip.height - height) / 2

                text: root.from + index * root.stepSize
                color: cell.distance < 0.5 ? Theme.ink : Theme.inkSecondary
                font.pixelSize: cell.distance < 0.5 ? Theme.typeBody : Theme.typeMicro
                font.features: { "tnum": 1 }
                horizontalAlignment: Text.AlignHCenter
                width: Math.max(implicitWidth, root.pitch - 4)

                // The linear fallback's fade. Under the shader this is undone
                // by the cylinder's own falloff, so it is only applied when the
                // shader is not drawing.
                opacity: root.shaderActive
                    ? 1
                    : Math.max(0.15, 1 - cell.distance / 3)
            }
        }
    }

    Text {
        id: unitLabel

        visible: root.unit !== ""
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        text: root.unit
        color: Theme.inkSecondary
        font.pixelSize: Theme.typeMicro
        textFormat: Text.PlainText
        Accessible.ignored: true
    }

    Item {
        id: stripViewport

        anchors.left: parent.left
        anchors.right: unitLabel.visible ? unitLabel.left : parent.right
        anchors.rightMargin: unitLabel.visible ? 4 : 0
        anchors.top: parent.top
        anchors.bottom: parent.bottom

    // The cylinder pass. It paints in place: the field's own footprint is what
    // the user sees, and the rounded fade keeps it inside the plate.
    ShaderEffect {
        id: cylinder

        anchors.fill: parent
        visible: root.shaderActive

        property Item source: stripGrab
        /// Screen and source footprints are separate: the strip wakes up to
        /// three pitches wide so it can hold values beyond a narrow field,
        /// while the cylinder is sized in the field's own device pixels.
        property real texWidth: stripViewport.width * root.dpr
        property real texHeight: root.height * root.dpr
        property real sourceWidth: strip.width * root.dpr
        property real sourceHeight: strip.height * root.dpr
        /// Wide enough that the strip's visible span stays on the cylinder's
        /// front face: beyond `radius` the `asin` has nothing to return.
        property real radius: stripViewport.width * root.dpr * 0.62
        property real edgeFade: 0.45
        property real frameWidth: root.pitch * root.dpr
        property real frameHeight: (root.rowHeight - 6) * root.dpr
        property real frameRadius: Theme.radiusSm * root.dpr
        property color frameColor: Theme.accent
        property real highlight: root.activeFocus || root.editing ? 1 : 0.45

        fragmentShader: Qt.resolvedUrl("shaders/scrollfield.frag.qsb")
        Accessible.ignored: true
    }

    ShaderEffectSource {
        id: stripGrab

        x: -100000
        y: -100000
        width: strip.width
        height: strip.height
        sourceItem: strip
        textureSize: Qt.size(Math.max(1, Math.ceil(strip.width * root.dpr)),
                             Math.max(1, Math.ceil(strip.height * root.dpr)))
        live: true
        smooth: true
        Accessible.ignored: true
    }

    // The linear fallback: the same strip, shown flat, with the centre value
    // marked by a frame instead of a cylinder's selection ring.
    Item {
        anchors.fill: parent
        visible: !root.shaderActive

        Rectangle {
            anchors.centerIn: parent
            width: root.pitch
            height: root.rowHeight - 6
            radius: Theme.radiusSm
            color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.12)
            border.width: 1
            border.color: Theme.accent
            opacity: root.activeFocus || root.editing ? 1 : 0.45
        }

        Item {
            anchors.fill: parent
            clip: true

            Row {
                id: flatRow

                x: parent.width / 2 - root.pitch / 2 - root.offset * root.pitch
                y: (parent.height - height) / 2
                spacing: root.pitch - cellWidth

                property real cellWidth: root.pitch - 4

                Repeater {
                    model: root.count

                    Text {
                        required property int index

                        readonly property real distance: Math.abs(index - root.offset)

                        width: flatRow.cellWidth
                        text: root.from + index * root.stepSize
                        color: distance < 0.5 ? Theme.ink : Theme.inkSecondary
                        font.pixelSize: distance < 0.5 ? Theme.typeBody : Theme.typeMicro
                        font.features: { "tnum": 1 }
                        horizontalAlignment: Text.AlignHCenter
                        opacity: Math.max(0.15, 1 - distance / 3)
                    }
                }
            }
        }
    }

    // Input mode: the selected value becomes editable in place.
    Loader {
        id: editor

        anchors.centerIn: parent
        active: root.editing
        visible: active

        sourceComponent: Rectangle {
            width: Math.max(root.pitch + 8, 40)
            height: root.rowHeight - 4
            radius: Theme.radiusSm
            color: Theme.field
            border.width: 2
            border.color: Theme.accent

            TextInput {
                id: input

                anchors.fill: parent
                anchors.leftMargin: 4
                anchors.rightMargin: 4
                verticalAlignment: TextInput.AlignVCenter
                horizontalAlignment: TextInput.AlignHCenter
                color: Theme.ink
                font.pixelSize: Theme.typeBody
                font.features: { "tnum": 1 }
                selectByMouse: true
                inputMethodHints: Qt.ImhDigitsOnly
                validator: IntValidator { bottom: root.from; top: root.to }

                Accessible.role: Accessible.EditableText
                Accessible.name: root.label
                Accessible.editable: true

                Component.onCompleted: {
                    input.text = String(root.value)
                    input.forceActiveFocus()
                    input.selectAll()
                }

                function commit(): void {
                    const parsed = parseInt(input.text)
                    root.editing = false
                    if (isNaN(parsed))
                        return
                    const snapped = root.from
                        + Math.round((parsed - root.from) / root.stepSize) * root.stepSize
                    root.jumpTo(Math.round((snapped - root.from) / root.stepSize))
                }

                Keys.onReturnPressed: input.commit()
                Keys.onEnterPressed: input.commit()
                Keys.onEscapePressed: root.editing = false
                onActiveFocusChanged: {
                    if (!activeFocus && root.editing)
                        input.commit()
                }
            }
        }
    }

    // Pointer and wheel. A press that does not travel is a click, so the drag
    // threshold is what separates scrolling from jumping.
    MouseArea {
        id: pointer

        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor

        property real pressX: 0
        property real pressOffset: 0
        property bool travelled: false

        onPressed: function (mouse) {
            pressX = mouse.x
            pressOffset = root.offset
            travelled = false
            root.forceActiveFocus()
        }

        onPositionChanged: function (mouse) {
            if (!pressed)
                return
            const dx = mouse.x - pressX
            if (!travelled && Math.abs(dx) < 4)
                return
            root.dragging = true
            travelled = true
            // Dragging the strip right moves the values right, so the offset
            // goes down.
            root.offset = Math.max(0, Math.min(root.count - 1, pressOffset - dx / root.pitch))
            const nearest = Math.round(root.offset)
            if (nearest !== root.index)
                root.jumpTo(nearest)
        }

        onReleased: function (mouse) {
            if (travelled) {
                // Snap to the nearest step; the spring on `offset` finishes the
                // motion, and `settle` keeps the value on the same step.
                root.settle()
                return
            }
            // A click. The value under the pointer is `offset` plus however
            // many pitches away it landed.
            const delta = Math.round((mouse.x - width / 2) / root.pitch)
            if (delta === 0) {
                root.editing = true
                return
            }
            root.jumpTo(root.index + delta)
        }

        onWheel: function (wheel) {
            // One notch, one value; `angleDelta` is 120 per notch on a standard
            // wheel while trackpads emit small fractions that must accumulate.
            const delta = wheel.angleDelta.y
            if (delta === 0)
                return
            if ((delta > 0 && root.wheelAccum < 0) || (delta < 0 && root.wheelAccum > 0))
                root.wheelAccum = 0
            root.wheelAccum += delta
            const steps = Math.trunc(root.wheelAccum / 120)
            if (steps !== 0) {
                root.wheelAccum -= steps * 120
                root.step(-steps)
            }
            wheel.accepted = true
        }
    }

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: "transparent"
        border.width: root.activeFocus && !root.editing ? 2 : 0
        border.color: Theme.accent
        Accessible.ignored: true
    }
    }

    /// Accumulates high-resolution trackpad wheel deltas until a full notch
    /// (±120) is reached so slight swipes do not jump multiple steps.
    property real wheelAccum: 0

    Keys.onLeftPressed: function (event) {
        if (root.editing)
            return
        root.step(-1)
        event.accepted = true
    }
    Keys.onRightPressed: function (event) {
        if (root.editing)
            return
        root.step(1)
        event.accepted = true
    }
    // `Keys` has no Home/End signal, so they are read off the key itself.
    Keys.onPressed: function (event) {
        if (root.editing)
            return
        if (event.key === Qt.Key_Home) {
            root.jumpTo(0)
            event.accepted = true
        } else if (event.key === Qt.Key_End) {
            root.jumpTo(root.count - 1)
            event.accepted = true
        }
    }
}
