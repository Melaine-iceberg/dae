import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Renders the same arc fixture with both Shape renderers and saves a BMP for
// `check.mjs`. The window is 640 x 360 dp; the captured size follows the
// running display's DPR, so the checker scales its geometry instead of
// assuming 100%.
Window {
    id: win
    width: 640
    height: 360
    visible: true
    color: "#ffffff"
    title: "PathSvg arc probe"

    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property var passes: [
        { renderer: Shape.CurveRenderer, name: "curve" },
        { renderer: Shape.GeometryRenderer, name: "geometry" }
    ]

    property int renderer: Shape.CurveRenderer
    property int passIndex: 0

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    Component.onCompleted: Qt.callLater(win.run)

    function run() {
        passIndex = 0
        renderer = passes[0].renderer
        settleTimer.restart()
    }

    function shoot() {
        content.grabToImage(function (result) {
            const pass = win.passes[win.passIndex]
            if (!result.saveToFile(win.outDir + "/" + pass.name + ".bmp"))
                console.log("pathsvg-arc: could not save " + pass.name)
            win.next()
        })
    }

    function next() {
        passIndex += 1
        if (passIndex >= passes.length) {
            Qt.quit()
            return
        }
        renderer = passes[passIndex].renderer
        settleTimer.restart()
    }

    Timer {
        id: settleTimer
        interval: 450
        repeat: false
        onTriggered: win.shoot()
    }

    Item {
        id: content
        width: win.width
        height: win.height

        Rectangle {
            anchors.fill: parent
            color: "#ffffff"
        }

        // 1. Absolute `A` semicircles: a full circle centred at (70, 70), r 40.
        Shape {
            width: content.width
            height: content.height
            preferredRendererType: win.renderer
            ShapePath {
                fillColor: "#0000ff"
                strokeColor: "transparent"
                PathSvg { path: "M 30 70 A 40 40 0 1 1 110 70 A 40 40 0 1 1 30 70 Z" }
            }
        }

        // 2. Relative `a` commands: the same circle centred at (190, 70).
        Shape {
            width: content.width
            height: content.height
            preferredRendererType: win.renderer
            ShapePath {
                fillColor: "#ff0000"
                strokeColor: "transparent"
                PathSvg { path: "M 150 70 a 40 40 0 1 0 80 0 a 40 40 0 1 0 -80 0 Z" }
            }
        }

        // 3. Four rounded corners with `A`: a 120 x 80 rectangle, r 20.
        Shape {
            width: content.width
            height: content.height
            preferredRendererType: win.renderer
            ShapePath {
                fillColor: "#00a000"
                strokeColor: "transparent"
                PathSvg {
                    path: "M 290 30 H 370 A 20 20 0 0 1 390 50 V 90 A 20 20 0 0 1 370 110 H 290 A 20 20 0 0 1 270 90 V 50 A 20 20 0 0 1 290 30 Z"
                }
            }
        }

        // 4. Unequal radii: rx 50, ry 25 around (470, 70).
        Shape {
            width: content.width
            height: content.height
            preferredRendererType: win.renderer
            ShapePath {
                fillColor: "#ff8000"
                strokeColor: "transparent"
                PathSvg {
                    path: "M 420 70 A 50 25 0 1 1 520 70 A 50 25 0 1 1 420 70 Z"
                }
            }
        }

        // 5. Solar linear/user on its 24-unit grid, scaled 4x. The shoulder is
        // the real @solar-icons/static@2.5.0 path (MIT); its <circle
        // cx="12" cy="8" r="4"> is written as two `A` arcs.
        Shape {
            x: 40
            y: 200
            width: 24
            height: 24
            preferredRendererType: win.renderer
            transform: Scale { origin.x: 0; origin.y: 0; xScale: 4; yScale: 4 }

            ShapePath {
                fillColor: "transparent"
                strokeColor: "#202020"
                strokeWidth: 1.5
                capStyle: ShapePath.RoundCap
                joinStyle: ShapePath.RoundJoin
                PathSvg { path: "M 16 8 A 4 4 0 1 1 8 8 A 4 4 0 1 1 16 8 Z" }
            }
            ShapePath {
                fillColor: "transparent"
                strokeColor: "#202020"
                strokeWidth: 1.5
                capStyle: ShapePath.RoundCap
                joinStyle: ShapePath.RoundJoin
                PathSvg {
                    path: "M20 17.5C20 19.9853 20 22 12 22C4 22 4 19.9853 4 17.5C4 15.0147 7.58172 13 12 13C16.4183 13 20 15.0147 20 17.5Z"
                }
            }
        }

        // 6. Non-arc control: proves the renderer itself painted at all.
        Rectangle {
            x: 200
            y: 220
            width: 80
            height: 60
            color: "#800080"
        }
    }
}
