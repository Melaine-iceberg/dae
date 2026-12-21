pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Stroke-compensation probe. One horizontal line per dp (8, 12, 16, 28),
// scaled from the 960 grid into its dp box. The manual strategy keeps the
// 1.2-dp optical width by compensating `ShapePath.strokeWidth` in grid units;
// the cosmetic strategy asks Qt 6.11+'s `cosmeticStroke` for the same width;
// `none` shows the uncompensated collapse.
//
// The checker integrates the black coverage in a vertical slice of each line,
// so it measures the effective stroke width in device pixels independently of
// antialiasing.
Window {
    id: win
    width: 640
    height: 220
    visible: true
    color: "#ffffff"
    title: "Shape stroke compensation probe"

    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property var rows: [
        { dp: 8, center: 30 },
        { dp: 12, center: 80 },
        { dp: 16, center: 130 },
        { dp: 28, center: 180 }
    ]
    readonly property var strategies: ["manual", "cosmetic", "none"]
    readonly property var passes: [
        { renderer: Shape.CurveRenderer, strategy: "manual", name: "curve-manual" },
        { renderer: Shape.CurveRenderer, strategy: "cosmetic", name: "curve-cosmetic" },
        { renderer: Shape.CurveRenderer, strategy: "none", name: "curve-none" },
        { renderer: Shape.GeometryRenderer, strategy: "manual", name: "geometry-manual" },
        { renderer: Shape.GeometryRenderer, strategy: "cosmetic", name: "geometry-cosmetic" },
        { renderer: Shape.GeometryRenderer, strategy: "none", name: "geometry-none" }
    ]

    property int shapeRenderer: Shape.CurveRenderer
    property string strategy: "manual"
    property int passIndex: 0

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    function strokeWidthFor(dp) {
        const boost = Math.max(1, dp / 16)
        const base = 1.2 * boost
        if (win.strategy === "manual")
            return base * 960 / dp
        if (win.strategy === "cosmetic")
            return base
        return 1.2
    }

    function run() {
        win.passIndex = 0
        win.applyPass()
    }

    function applyPass() {
        const pass = win.passes[win.passIndex]
        win.shapeRenderer = pass.renderer
        win.strategy = pass.strategy
        settleTimer.restart()
    }

    function shoot() {
        content.grabToImage(function (result) {
            const pass = win.passes[win.passIndex]
            if (!result.saveToFile(win.outDir + "/stroke-" + pass.name + ".bmp"))
                console.log("stroke-probe: could not save " + pass.name)
            win.next()
        })
    }

    function next() {
        win.passIndex += 1
        if (win.passIndex >= win.passes.length) {
            Qt.quit()
            return
        }
        win.applyPass()
    }

    Timer {
        id: settleTimer
        interval: 300
        repeat: false
        onTriggered: win.shoot()
    }

    Component.onCompleted: Qt.callLater(win.run)

    Item {
        id: content
        width: win.width
        height: win.height

        Rectangle {
            anchors.fill: parent
            color: "#ffffff"
        }

        Repeater {
            model: win.rows

            delegate: Shape {
                required property var modelData
                x: 40
                y: modelData.center - modelData.dp / 2
                width: 560 * 960 / modelData.dp
                height: 960
                scale: modelData.dp / 960
                transformOrigin: Item.TopLeft
                preferredRendererType: win.shapeRenderer

                ShapePath {
                    fillColor: "transparent"
                    strokeColor: "#000000"
                    strokeWidth: win.strokeWidthFor(modelData.dp)
                    cosmeticStroke: win.strategy === "cosmetic"
                    capStyle: ShapePath.FlatCap
                    joinStyle: ShapePath.MiterJoin
                    PathSvg { path: "M0 480H" + (560 * 960 / modelData.dp) }
                }
            }
        }
    }
}
