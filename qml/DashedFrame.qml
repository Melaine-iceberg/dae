pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes

// A rounded frame drawn with a dash.
//
// §6.2's "a drag cannot land here" mark. A row a drag refuses wears this
// instead of the solid accent frame a valid target gets, so the difference is
// the shape of the edge and not only its colour. `Rectangle` has no dashed
// border and `Shape` is the only item that can stroke a rounded rectangle with
// a dash pattern.
//
// Callers mount it only where it is actually shown — a listing recycles its
// rows, and a Shape on every row would be paid for on every reuse.
Shape {
    id: frame

    property color stroke: Theme.inkTertiary
    property int strokeWidth: 2
    property int radius: Theme.radiusMd
    property int dash: 4
    property int gap: 3

    preferredRendererType: Shape.CurveRenderer
    Accessible.ignored: true

    ShapePath {
        id: path

        /// The stroke is centred on the path, so the geometry is inset by half
        /// a stroke to keep the dash inside the frame's own box.
        readonly property real inset: frame.strokeWidth / 2
        readonly property real left: inset
        readonly property real top: inset
        readonly property real right: frame.width - inset
        readonly property real bottom: frame.height - inset
        readonly property real r: Math.max(0, Math.min(frame.radius,
                                                      (right - left) / 2,
                                                      (bottom - top) / 2))

        strokeColor: frame.stroke
        strokeWidth: frame.strokeWidth
        strokeStyle: ShapePath.DashLine
        dashPattern: [frame.dash, frame.gap]
        capStyle: ShapePath.FlatCap
        fillColor: "transparent"

        startX: path.left + path.r
        startY: path.top
        PathLine { x: path.right - path.r; y: path.top }
        PathAngleArc {
            centerX: path.right - path.r
            centerY: path.top + path.r
            radiusX: path.r
            radiusY: path.r
            startAngle: -90
            sweepAngle: 90
        }
        PathLine { x: path.right; y: path.bottom - path.r }
        PathAngleArc {
            centerX: path.right - path.r
            centerY: path.bottom - path.r
            radiusX: path.r
            radiusY: path.r
            startAngle: 0
            sweepAngle: 90
        }
        PathLine { x: path.left + path.r; y: path.bottom }
        PathAngleArc {
            centerX: path.left + path.r
            centerY: path.bottom - path.r
            radiusX: path.r
            radiusY: path.r
            startAngle: 90
            sweepAngle: 90
        }
        PathLine { x: path.left; y: path.top + path.r }
        PathAngleArc {
            centerX: path.left + path.r
            centerY: path.top + path.r
            radiusX: path.r
            radiusY: path.r
            startAngle: 180
            sweepAngle: 90
        }
        PathLine { x: path.left + path.r; y: path.top }
    }
}
