pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Scans every mark in `material-marks.json` on a 64 dp cell for Winding vs
// OddEven with both Shape renderers. `check-fill-scan.mjs` compares the four
// captures cell by cell; this is the whole-table extension of fill-probe.qml's
// synthetic self-overlap cases and four large marks.
Window {
    id: win
    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property string marksPath: argument(
        "--marks", Qt.resolvedUrl("../../../qml/material-marks.json"))
    readonly property string ink: "#202020"
    readonly property real wash: 0.30
    readonly property int iconDp: 64
    readonly property int cellLogical: 72
    readonly property int columns: 12
    property var markList: []
    readonly property int rows: Math.max(1, Math.ceil(markList.length / columns))
    width: columns * cellLogical
    height: rows * cellLogical
    visible: true
    color: "#ffffff"
    title: "Shape all-mark fill-rule scan"

    property var marks: ({})
    property var cells: []
    property bool loaded: false
    property int shapeRenderer: Shape.CurveRenderer
    property int fillRule: ShapePath.WindingFill
    property int passIndex: 0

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

    function isLegacy(kind) {
        return (win.marks._legacy24 || []).indexOf(kind) >= 0
    }

    function buildCells() {
        const dpr = Screen.devicePixelRatio
        const cellDevice = Math.round(win.cellLogical * dpr)
        const edge = Math.round(win.iconDp * dpr)
        const boost = Math.max(1, win.iconDp / 16)
        const list = []
        for (let index = 0; index < win.markList.length; index += 1) {
            const kind = win.markList[index]
            const parts = win.marks[kind]
            if (!parts || parts.length === 0)
                continue
            const legacy = win.isLegacy(kind)
            const grid = legacy ? 24 : 960
            const column = index % win.columns
            const row = Math.floor(index / win.columns)
            const originX = column * cellDevice + Math.floor((cellDevice - edge) / 2)
            const originY = row * cellDevice + Math.floor((cellDevice - edge) / 2)
            const paths = []
            for (let partIndex = 0; partIndex < parts.length; partIndex += 1) {
                const part = parts[partIndex]
                const baseStroke = (part.w !== undefined ? part.w : 1.2) * boost
                const filled = part.f === true || part.s === true
                const stroked = part.f !== true
                let fillColor = "transparent"
                if (part.f === true)
                    fillColor = win.ink
                else if (part.s === true)
                    fillColor = Qt.rgba(32 / 255, 32 / 255, 32 / 255, win.wash)
                paths.push({
                    path: part.d || "",
                    fillColor: filled ? fillColor : "transparent",
                    strokeColor: stroked ? win.ink : "transparent",
                    strokeWidth: stroked ? baseStroke * grid / win.iconDp : -1
                })
            }
            list.push({
                kind: kind,
                x: originX / dpr,
                y: originY / dpr,
                yOffset: legacy ? 0 : win.iconDp,
                grid: grid,
                scale: win.iconDp / grid,
                paths: paths
            })
        }
        win.cells = list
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
                    win.markList = Object.keys(win.marks)
                        .filter(function (key) { return key.charAt(0) !== "_" })
                        .sort()
                    win.buildCells()
                    win.loaded = true
                    win.run()
                } catch (error) {
                    console.log("fill-scan-probe: marks JSON failed: " + error)
                }
            }
        }
        request.send()
    }

    function run() {
        if (!win.loaded)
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
            if (!result.saveToFile(win.outDir + "/fillscan-" + pass.name + ".bmp"))
                console.log("fill-scan-probe: could not save " + pass.name)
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
        interval: 600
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

        Repeater {
            model: win.cells

            delegate: Item {
                id: cellItem
                required property var modelData
                x: modelData.x
                y: modelData.y
                width: win.iconDp
                height: win.iconDp

                Repeater {
                    model: cellItem.modelData.paths

                    delegate: Shape {
                        required property var modelData
                        x: 0
                        y: cellItem.modelData.yOffset
                        width: cellItem.modelData.grid
                        height: cellItem.modelData.grid
                        scale: cellItem.modelData.scale
                        transformOrigin: Item.TopLeft
                        preferredRendererType: win.shapeRenderer

                        ShapePath {
                            fillColor: modelData.fillColor
                            strokeColor: "transparent"
                            strokeWidth: -1
                            fillRule: win.fillRule
                            PathSvg { path: modelData.path }
                        }
                        ShapePath {
                            fillColor: "transparent"
                            strokeColor: modelData.strokeColor
                            strokeWidth: modelData.strokeWidth
                            capStyle: ShapePath.RoundCap
                            joinStyle: ShapePath.RoundJoin
                            fillRule: win.fillRule
                            PathSvg { path: modelData.path }
                        }
                    }
                }
            }
        }
    }
}
