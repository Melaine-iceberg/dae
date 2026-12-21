pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import QtQuick.Shapes

// Cost probe: 120,000-row ListView or GridView whose delegates draw either the
// shared `image://glyph` raster texture or a `Shape` parsed from the same
// mark path. `cost_probe.cpp` supplies the provider, times the scroll frames
// and records process CPU / memory. The view scrolls a fixed step every
// presented frame; nothing else animates.
Window {
    id: win
    width: 960
    height: 720
    visible: true
    color: "#ffffff"
    title: "Shape cost probe"

    readonly property string mode: probeMode
    readonly property string view: probeView
    readonly property string markName: probeMark
    readonly property int shapeRenderer: probeRenderer === "curve"
                                       ? Shape.CurveRenderer : Shape.GeometryRenderer
    readonly property real seconds: probeSeconds
    readonly property real settleMs: probeSettleMs
    readonly property int cacheBuffer: probeCacheBuffer
    readonly property real dpr: Screen.devicePixelRatio
    readonly property int iconDp: view === "list" ? 18 : 36
    readonly property int iconEdge: Math.max(8, Math.round(iconDp * dpr))
    readonly property int rowHeight: 32
    readonly property int gridCell: 96
    readonly property int scrollStep: view === "list" ? rowHeight * 3 : gridCell
    readonly property string ink: "#202020"
    readonly property real wash: 0.30

    readonly property var marks: JSON.parse(probeMarks)
    readonly property var part: marks[markName] ? marks[markName][0] : ({})
    readonly property bool legacy: (marks._legacy24 || []).indexOf(markName) >= 0
    readonly property int grid: legacy ? 24 : 960
    readonly property string markPath: part.d || ""
    readonly property bool filled: part.f === true
    readonly property real strokeWidth:
        (part.w !== undefined ? part.w : 1.2)
        * Math.max(1, iconDp / 16) * grid / iconDp

    property string phase: "warmup"
    property int created: 0
    property int scrollTicks: 0
    property var frameSamples: []
    property var report: ({})
    property real warmupStart: 0
    property real scrollStart: 0
    property real startY: 0

    function iconComponentFor() {
        if (win.mode === "image")
            return imageIcon
        return win.filled ? shapeFillIcon : shapeStrokeIcon
    }

    function tick() {
        const now = Date.now()
        if (win.phase === "warmup") {
            if (now - win.warmupStart >= win.settleMs) {
                win.phase = "scroll"
                win.scrollStart = now
                win.scrollTicks = 0
                win.startY = viewLoader.item ? viewLoader.item.contentY : 0
                win.frameSamples = []
            }
            return
        }
        if (win.phase !== "scroll")
            return
        win.scrollTicks += 1
        if (win.scrollTicks > 5)
            win.frameSamples.push(ticker.frameTime * 1000)
        if (now - win.scrollStart >= win.seconds * 1000) {
            win.finish()
            return
        }
        const flickable = viewLoader.item
        if (flickable)
            flickable.contentY = Math.min(
                flickable.contentY + win.scrollStep,
                flickable.contentHeight - flickable.height)
    }

    function percentile(sorted, fraction) {
        if (sorted.length === 0)
            return 0
        const index = Math.min(sorted.length - 1, Math.floor(fraction * sorted.length))
        return sorted[index]
    }

    function finish() {
        const sorted = [...win.frameSamples].sort((a, b) => a - b)
        win.report = {
            mode: win.mode,
            view: win.view,
            mark: win.markName,
            dpr: win.dpr,
            created: win.created,
            frames: sorted.length,
            frameP50Ms: percentile(sorted, 0.50),
            frameP95Ms: percentile(sorted, 0.95),
            frameP99Ms: percentile(sorted, 0.99),
            frameMaxMs: sorted.length > 0 ? sorted[sorted.length - 1] : 0,
            startY: win.startY,
            endY: viewLoader.item ? viewLoader.item.contentY : -1
        }
        win.phase = "done"
        doneTimer.restart()
    }

    Component.onCompleted: {
        win.warmupStart = Date.now()
        win.phase = "warmup"
    }

    Timer {
        id: doneTimer
        interval: 250
        repeat: false
        onTriggered: Qt.quit()
    }

    FrameAnimation {
        id: ticker
        running: true
        onTriggered: win.tick()
    }

    Loader {
        id: viewLoader
        anchors.fill: parent
        sourceComponent: win.view === "list" ? listComponent : gridComponent
    }

    Component {
        id: imageIcon
        Image {
            width: win.iconDp
            height: win.iconDp
            source: "image://glyph/" + win.markName
                    + "?size=" + win.iconEdge
                    + "&dp=" + win.iconDp
                    + "&ink=202020&wash=0.30"
            sourceSize.width: win.iconEdge
            sourceSize.height: win.iconEdge
            fillMode: Image.Stretch
            smooth: true
            cache: true
            asynchronous: false
        }
    }

    Component {
        id: shapeFillIcon
        Item {
            width: win.iconDp
            height: win.iconDp
            Shape {
                x: 0
                y: win.legacy ? 0 : win.iconDp
                width: win.grid
                height: win.grid
                scale: win.iconDp / win.grid
                transformOrigin: Item.TopLeft
                preferredRendererType: win.shapeRenderer
                ShapePath {
                    fillColor: win.ink
                    strokeColor: "transparent"
                    strokeWidth: -1
                    fillRule: ShapePath.WindingFill
                    PathSvg { path: win.markPath }
                }
            }
        }
    }

    Component {
        id: shapeStrokeIcon
        Item {
            width: win.iconDp
            height: win.iconDp
            Shape {
                x: 0
                y: win.legacy ? 0 : win.iconDp
                width: win.grid
                height: win.grid
                scale: win.iconDp / win.grid
                transformOrigin: Item.TopLeft
                preferredRendererType: win.shapeRenderer
                ShapePath {
                    fillColor: win.part.s === true
                               ? Qt.rgba(32 / 255, 32 / 255, 32 / 255, win.wash)
                               : "transparent"
                    strokeColor: "transparent"
                    strokeWidth: -1
                    fillRule: ShapePath.WindingFill
                    PathSvg { path: win.markPath }
                }
                ShapePath {
                    fillColor: "transparent"
                    strokeColor: win.ink
                    strokeWidth: win.strokeWidth
                    capStyle: ShapePath.RoundCap
                    joinStyle: ShapePath.RoundJoin
                    fillRule: ShapePath.WindingFill
                    PathSvg { path: win.markPath }
                }
            }
        }
    }

    Component {
        id: listDelegate
        Item {
            required property int index
            width: win.width
            height: win.rowHeight
            Component.onCompleted: win.created += 1

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                spacing: 8

                Loader {
                    width: win.iconDp
                    height: win.iconDp
                    sourceComponent: win.iconComponentFor()
                }
                Text {
                    text: "file-" + index + ".txt"
                    font.pixelSize: 13
                    color: "#202020"
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
        }
    }

    Component {
        id: gridDelegate
        Item {
            required property int index
            width: win.gridCell
            height: win.gridCell
            Component.onCompleted: win.created += 1

            Column {
                anchors.centerIn: parent
                spacing: 4

                Loader {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: win.iconDp
                    height: win.iconDp
                    sourceComponent: win.iconComponentFor()
                }
                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: "item-" + index
                    font.pixelSize: 11
                    color: "#202020"
                }
            }
        }
    }

    Component {
        id: listComponent
        ListView {
            id: listView
            anchors.fill: parent
            model: 120000
            reuseItems: true
            cacheBuffer: win.cacheBuffer
            boundsBehavior: Flickable.StopAtBounds
            delegate: listDelegate
        }
    }

    Component {
        id: gridComponent
        GridView {
            id: gridView
            anchors.fill: parent
            model: 120000
            reuseItems: true
            cacheBuffer: win.cacheBuffer
            cellWidth: win.gridCell
            cellHeight: win.gridCell
            boundsBehavior: Flickable.StopAtBounds
            delegate: gridDelegate
        }
    }
}
