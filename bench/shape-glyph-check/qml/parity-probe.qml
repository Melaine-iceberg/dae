pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Renders every Material mark in `qml/material-marks.json` at 8 / 12 / 16 / 28
// dp with the same 1.2-dp stroke rule as `renderMaterialMark`, for 1:1
// comparison against the product's raster references. Every icon lands on
// integer device pixels; `check-parity.mjs` knows the layout and compares the
// sub-images.
Window {
    id: win
    width: contentWidth
    height: contentHeight
    visible: true
    color: "#ffffff"
    title: "Shape glyph parity probe"

    readonly property var args: Qt.application.arguments
    readonly property string outDir: argument("--out", "out")
    readonly property string marksPath: argument(
        "--marks", Qt.resolvedUrl("../../../qml/material-marks.json"))
    readonly property string ink: "#202020"
    readonly property real wash: 0.30
    readonly property var sizes: [8, 12, 16, 28]
    readonly property int cellLogical: 56
    readonly property int columns: 16
    property var markList: []
    readonly property int rows: Math.max(1, Math.ceil((markList.length * sizes.length) / columns))
    readonly property int contentWidth: columns * cellLogical
    readonly property int contentHeight: rows * cellLogical

    property var marks: ({})
    property var cells: []
    property bool loaded: false
    property int shapeRenderer: Shape.CurveRenderer
    property int passIndex: 0

    readonly property var passes: [
        { renderer: Shape.CurveRenderer, name: "curve" },
        { renderer: Shape.GeometryRenderer, name: "geometry" }
    ]

    function argument(name, fallback) {
        for (let index = 0; index + 1 < args.length; index += 1) {
            if (args[index] === name)
                return args[index + 1]
        }
        return fallback
    }

    function isLegacy(kind) {
        const legacy = win.marks._legacy24 || []
        return legacy.indexOf(kind) >= 0
    }

    function buildCells() {
        const dpr = Screen.devicePixelRatio
        const cellDevice = Math.round(win.cellLogical * dpr)
        const list = []
        for (let index = 0; index < win.markList.length; index += 1) {
            const kind = win.markList[index]
            const parts = win.marks[kind]
            if (!parts || parts.length === 0)
                continue
            const legacy = win.isLegacy(kind)
            const grid = legacy ? 24 : 960
            for (let sizeIndex = 0; sizeIndex < win.sizes.length; sizeIndex += 1) {
                const dp = win.sizes[sizeIndex]
                const cellIndex = index * win.sizes.length + sizeIndex
                const column = cellIndex % win.columns
                const row = Math.floor(cellIndex / win.columns)
                const edge = Math.max(8, Math.round(dp * dpr))
                const originX = column * cellDevice + Math.floor((cellDevice - edge) / 2)
                const originY = row * cellDevice + Math.floor((cellDevice - edge) / 2)
                const boost = Math.max(1, dp / 16)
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
                        strokeWidth: stroked ? baseStroke * grid / dp : -1
                    })
                }
                list.push({
                    kind: kind,
                    dp: dp,
                    edge: edge,
                    x: originX / dpr,
                    y: originY / dpr,
                    yOffset: legacy ? 0 : dp,
                    grid: grid,
                    scale: dp / grid,
                    paths: paths
                })
            }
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
                    console.log("parity-probe: marks JSON failed: " + error)
                }
            } else {
                console.log("parity-probe: marks request status " + request.status)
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
        win.shapeRenderer = win.passes[win.passIndex].renderer
        settleTimer.restart()
    }

    function shoot() {
        content.grabToImage(function (result) {
            const pass = win.passes[win.passIndex]
            if (!result.saveToFile(win.outDir + "/parity-" + pass.name + ".bmp"))
                console.log("parity-probe: could not save " + pass.name)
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
        interval: 800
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
                width: modelData.dp
                height: modelData.dp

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
                            fillRule: ShapePath.WindingFill
                            PathSvg { path: modelData.path }
                        }
                        ShapePath {
                            fillColor: "transparent"
                            strokeColor: modelData.strokeColor
                            strokeWidth: modelData.strokeWidth
                            capStyle: ShapePath.RoundCap
                            joinStyle: ShapePath.RoundJoin
                            fillRule: ShapePath.WindingFill
                            PathSvg { path: modelData.path }
                        }
                    }
                }
            }
        }
    }
}
