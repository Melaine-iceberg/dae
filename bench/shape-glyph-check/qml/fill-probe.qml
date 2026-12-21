pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Fill-rule probe for Material's outlined paths. It runs both Shape
// renderers with `WindingFill` and `OddEvenFill` over the same states:
// opposite-wound hole, same-wound hole, overlapping same-wound contours,
// a double-wound loop, and real Material marks on the 960 grid.
//
// `QML_XHR_ALLOW_FILE_READ=1` is needed for the JSON lookup.
Window {
    id: win
    width: 1040
    height: 540
    visible: true
    color: "#ffffff"
    title: "Shape fill rule probe"

    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property string marksPath: argument(
        "--marks", Qt.resolvedUrl("../../../qml/material-marks.json"))
    property var marks: ({})
    property bool marksLoaded: false
    property int shapeRenderer: Shape.CurveRenderer
    property int fillRule: ShapePath.WindingFill
    property int passIndex: 0

    readonly property var materialCases: [
        { kind: "gear", x: 40 },
        { kind: "info", x: 280 },
        { kind: "file", x: 520 },
        { kind: "search", x: 760 }
    ]
    readonly property var passes: [
        { renderer: Shape.CurveRenderer, rule: ShapePath.WindingFill, name: "curve-winding" },
        { renderer: Shape.CurveRenderer, rule: ShapePath.OddEvenFill, name: "curve-oddeven" },
        { renderer: Shape.GeometryRenderer, rule: ShapePath.WindingFill, name: "geometry-winding" },
        { renderer: Shape.GeometryRenderer, rule: ShapePath.OddEvenFill, name: "geometry-oddeven" }
    ]

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    function loadMarks() {
        const request = new XMLHttpRequest()
        request.open("GET", win.marksPath)
        request.onreadystatechange = function () {
            if (request.readyState !== 4)
                return
            if (request.status === 0 || request.status === 200) {
                try {
                    win.marks = JSON.parse(request.responseText)
                    win.marksLoaded = true
                } catch (error) {
                    console.log("fill-probe: marks JSON failed: " + error)
                }
            } else {
                console.log("fill-probe: marks request status " + request.status)
            }
            win.run()
        }
        request.send()
    }

    function markPath(kind) {
        const entry = win.marks[kind]
        return entry && entry.length > 0 ? entry[0].d : ""
    }

    function run() {
        if (!win.marksLoaded)
            return
        win.passIndex = 0
        win.applyPass()
    }

    function applyPass() {
        const pass = win.passes[win.passIndex]
        win.shapeRenderer = pass.renderer
        win.fillRule = pass.rule
        settleTimer.restart()
    }

    function shoot() {
        content.grabToImage(function (result) {
            const pass = win.passes[win.passIndex]
            if (!result.saveToFile(win.outDir + "/fill-" + pass.name + ".bmp"))
                console.log("fill-probe: could not save " + pass.name)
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
        interval: 400
        repeat: false
        onTriggered: win.shoot()
    }

    Component.onCompleted: Qt.callLater(win.loadMarks)

    Item {
        id: content
        width: win.width
        height: win.height

        Rectangle {
            anchors.fill: parent
            color: "#ffffff"
        }

        // A. Opposite-wound hole: both rules leave the same 80 x 80 hole.
        Shape {
            width: 200; height: 200
            x: 40; y: 40
            preferredRendererType: win.shapeRenderer
            ShapePath {
                fillColor: "#0000ff"
                strokeColor: "transparent"
                fillRule: win.fillRule
                PathSvg { path: "M0 0H200V200H0ZM60 60V140H140V60Z" }
            }
        }

        // B. Same-wound hole: Winding fills 200 x 200; OddEven leaves the hole.
        Shape {
            width: 200; height: 200
            x: 280; y: 40
            preferredRendererType: win.shapeRenderer
            ShapePath {
                fillColor: "#ff0000"
                strokeColor: "transparent"
                fillRule: win.fillRule
                PathSvg { path: "M0 0H200V200H0ZM60 60H140V140H60Z" }
            }
        }

        // C. Overlapping same-wound squares: Winding unions, OddEven xors.
        Shape {
            width: 260; height: 220
            x: 520; y: 40
            preferredRendererType: win.shapeRenderer
            ShapePath {
                fillColor: "#00a000"
                strokeColor: "transparent"
                fillRule: win.fillRule
                PathSvg { path: "M0 0H160V160H0ZM100 60H260V220H100Z" }
            }
        }

        // D. The same square drawn twice in one subpath pair: Winding fills,
        // OddEven cancels to nothing.
        Shape {
            width: 160; height: 160
            x: 820; y: 40
            preferredRendererType: win.shapeRenderer
            ShapePath {
                fillColor: "#ff8000"
                strokeColor: "transparent"
                fillRule: win.fillRule
                PathSvg { path: "M0 0H160V160H0ZM0 0H160V160H0Z" }
            }
        }

        // E. Real Material marks at 200 dp, 960 grid shifted into its box.
        Repeater {
            model: win.materialCases

            delegate: Item {
                required property var modelData
                width: 200; height: 200
                x: modelData.x
                y: 300
                visible: win.marksLoaded

                Shape {
                    y: 200
                    width: 960; height: 960
                    scale: 200 / 960
                    transformOrigin: Item.TopLeft
                    preferredRendererType: win.shapeRenderer

                    ShapePath {
                        fillColor: "#202020"
                        strokeColor: "transparent"
                        fillRule: win.fillRule
                        PathSvg { path: win.markPath(modelData.kind) }
                    }
                }
            }
        }
    }
}
