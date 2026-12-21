pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window

// Exercises `ScrollField`'s inputs and renders the results as text, so the
// behaviour is read back from a screenshot without a console.
//
// The fallback (linear strip) is the default so the same assertions run on a
// machine with no GPU. Pass `--shader` where `ShaderEffect` renders to exercise
// the cylinder projection; the top-right status line shows whether it loaded.
Window {
    id: win

    width: 520
    height: 400
    visible: true
    color: "#101010"

    readonly property var args: Qt.application.arguments
    readonly property string shot: argument("--out", "out/field.png")
    readonly property bool useShader: args.indexOf("--shader") >= 0

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    readonly property var lines: []

    ScrollField {
        id: field
        x: 20
        y: 16
        width: 220
        from: 24
        to: 96
        stepSize: 1
        value: 40
        shaderEnabled: win.useShader
        onMoved: function (value) { win.note("moved", value) }
    }

    Text {
        x: 300
        y: 20
        color: "#8fd18f"
        font.pixelSize: 13
        font.family: "Consolas"
        text: "shaderActive=" + field.shaderActive
    }

    function note(what, value) {
        lines.push(`${what} = ${value}`)
    }

    Component.onCompleted: Qt.callLater(run)

    function run() {
        note("count", field.count)
        note("initial", field.value)

        // Wheel: one notch, one value. Qt reports 120 per notch.
        field.step(-1)
        note("wheel -1", field.value)
        field.step(1)
        field.step(1)
        note("wheel +2", field.value)

        // Keyboard left/right reach the same step.
        field.step(-1)
        note("key left", field.value)

        // Click on an inactive value jumps to it.
        field.jumpTo(field.index + 2)
        note("click jump +2", field.value)

        // Clamping at both ends.
        field.jumpTo(9999)
        note("clamp high", field.value)
        field.jumpTo(-9999)
        note("clamp low", field.value)

        // Drag snapping: a fractional offset settles on the nearest step, and
        // the value has to follow it.
        field.jumpTo(16)
        field.offset = 18.4
        field.settle()
        note("drag snap", field.value)

        // Input mode round-trips through the editor.
        field.jumpTo(17)
        field.editing = true
        note("editing", field.editing)
        field.editing = false
        note("edited", field.value)

        report.model = lines
        Qt.callLater(shoot)
    }

    function shoot() {
        win.contentItem.grabToImage(function (result) {
            result.saveToFile(win.shot)
            Qt.quit()
        })
    }

    Column {
        id: report
        anchors.left: parent.left
        anchors.top: parent.top
        anchors.leftMargin: 20
        anchors.topMargin: 60
        spacing: 1

        property var model: []

        Repeater {
            model: report.model

            Text {
                required property string modelData
                text: modelData
                color: "#e0e0e0"
                font.pixelSize: 13
                font.family: "Consolas"
            }
        }
    }
}
