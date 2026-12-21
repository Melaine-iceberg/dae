pragma ComponentBehavior: Bound
import QtQuick

// One skeleton bar: a rounded plate whose fill is swept by a soft highlight.
// Chrome's loading placeholders are the reference. The sweep is a single
// fragment shader (`shaders/shimmer.frag`, baked to `.qsb` at build time)
// rather than an animated gradient, so a bar is one small quad and the only
// per-frame work is `phase`.
//
// `running: false` — or `Theme.motion` off — parks the sweep off the plate,
// which leaves a plain rounded placeholder.
ShaderEffect {
    id: root

    property color base: Theme.inset
    property color highlight: Theme.hover
    /// Corner radius in dp; the shader is handed device pixels.
    property real radius: Theme.radiusSm
    /// Half-width of the sweep, in plate widths.
    property real sweep: 0.35
    property bool running: true

    property real plateWidth: width * Screen.devicePixelRatio
    property real plateHeight: height * Screen.devicePixelRatio
    property real cornerRadius: radius * Screen.devicePixelRatio
    property real phase: -root.sweep

    fragmentShader: Qt.resolvedUrl("shaders/shimmer.frag.qsb")
    Accessible.ignored: true

    NumberAnimation on phase {
        running: root.running && Theme.motion
        loops: Animation.Infinite
        from: -root.sweep
        to: 1 + root.sweep
        duration: Theme.motionSweep
    }
}
