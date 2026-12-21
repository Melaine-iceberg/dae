import QtQuick
import QtQuick.Window

// Drives `GlassProbe` through the four combinations C1 has to clear — light and
// dark, 100% and 150% DPR — and writes one PNG per path per combination.
//
// The two paths are rendered in sequence from the same window, never at once:
// a live `ShaderEffectSource` grabs the whole scene, so having both plates
// visible together would let each one blur the other. `mode` flips, the frame
// settles, then `grabToImage` captures the plate's footprint.
Window {
    id: root

    width: 240
    height: 160
    visible: true
    color: "#000000"
    title: "glass pixel compare"

    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property int settleMs: parseInt(argument("--settle", "400"))

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    // dark → the plate's veil and edge are dark-theme values; the probe itself
    // only renders the masked blur, so the theme shows up through `sceneColor`.
    readonly property var cases: [
        { name: "light-100", dark: false, scale: 1.0 },
        { name: "dark-100",  dark: true,  scale: 1.0 },
        { name: "light-150", dark: false, scale: 1.5 },
        { name: "dark-150",  dark: true,  scale: 1.5 }
    ]

    property int caseIndex: 0
    property int mode: 0
    property string phase: "idle"

    GlassProbe {
        id: probe
        anchors.fill: parent
        mode: root.mode
        sceneColor: root.cases[root.caseIndex].dark ? "#101010" : "#f2f2f2"
    }

    Timer {
        id: ticker
        interval: root.settleMs
        repeat: false
        onTriggered: root.advance()
    }

    function start() {
        root.caseIndex = 0
        root.mode = 0
        root.phase = "settle"
        ticker.restart()
    }

    function advance() {
        if (root.phase === "settle") {
            root.phase = "grab"
            probe.grabToImage(function (result) {
                const name = root.cases[root.caseIndex].name
                const path = root.mode === 0 ? "old" : "new"
                result.saveToFile(`${root.outDir}/${name}-${path}.png`)
                root.next()
            })
            return
        }
    }

    function next() {
        if (root.mode === 0) {
            root.mode = 1
            root.phase = "settle"
            ticker.restart()
            return
        }
        root.mode = 0
        root.caseIndex += 1
        if (root.caseIndex >= root.cases.length) {
            root.phase = "done"
            Qt.quit()
            return
        }
        root.phase = "settle"
        ticker.restart()
    }

    Component.onCompleted: Qt.callLater(root.start)
}
