pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Effects

// Renders one glass plate through either the old `maskGrab` + second
// `MultiEffect` path or the new `glass.frag` pass, so the two can be compared
// pixel by pixel before `Glass.qml` is switched over.
//
// The geometry, the blur pass and the grab are copied from `Glass.qml` as it
// stands today; only the final mask differs. `mode` picks which one paints.
// Everything else (veil, border, top highlight) is out of scope here: the
// shader only replaces the masked blur, so comparing that layer alone is what
// decides the switch.
Item {
    id: root

    property int mode: 0           // 0 = old maskGrab path, 1 = new glass.frag
    property real radius: 12
    property int blurMax: 64
    property color sceneColor: "#101010"

    width: 240
    height: 160

    readonly property real dpr: Screen.devicePixelRatio
    readonly property real margin: Math.ceil(blurMax / Math.max(1, dpr)) + 2

    // A deterministic backdrop: hard edges and a gradient, so a mask that
    // shifts by even a pixel shows up in the diff.
    Item {
        id: scene

        anchors.fill: parent

        Rectangle {
            anchors.fill: parent
            gradient: Gradient {
                GradientStop { position: 0.0; color: "#ff3b30" }
                GradientStop { position: 0.5; color: "#34c759" }
                GradientStop { position: 1.0; color: "#0a84ff" }
            }
        }

        Rectangle {
            x: 40
            y: 30
            width: 60
            height: 50
            color: "#ffffff"
        }

        Rectangle {
            x: 150
            y: 90
            width: 30
            height: 30
            color: "#000000"
        }

        Text {
            x: 60
            y: 110
            text: "dae"
            color: "#ffffff"
            font.pixelSize: 20
        }
    }

    // The plate, laid over the scene exactly as a caller would.
    Item {
        id: plate

        x: 40
        y: 30
        width: 160
        height: 100

        Item {
            id: glass

            anchors.fill: parent
            clip: true

            readonly property rect sceneRect: Qt.rect(plate.x - root.margin, plate.y - root.margin,
                                                      plate.width + root.margin * 2,
                                                      plate.height + root.margin * 2)

            Loader {
                anchors.fill: parent
                active: true
                visible: active

                sourceComponent: Item {
                    id: glassLayer

                    Component.onCompleted: maskGrab.scheduleUpdate()

                    Item {
                        id: offscreen

                        x: -100000
                        y: -100000
                        width: glass.width + root.margin * 2
                        height: glass.height + root.margin * 2

                        ShaderEffectSource {
                            id: grab

                            anchors.fill: parent
                            sourceItem: scene
                            sourceRect: glass.sceneRect
                            textureSize: Qt.size(Math.max(1, Math.ceil(glass.sceneRect.width * root.dpr)),
                                                 Math.max(1, Math.ceil(glass.sceneRect.height * root.dpr)))
                            live: true
                            smooth: true
                        }

                        MultiEffect {
                            id: blurred

                            source: grab
                            anchors.fill: parent
                            blurEnabled: true
                            blur: 1.0
                            blurMax: root.blurMax
                            saturation: 1.3
                            autoPaddingEnabled: false
                        }

                        /// A `ShaderEffect` can only sample a texture provider
                        /// (`ShaderEffectSource`, `Image`, a layered item), not
                        /// a `MultiEffect` node directly: binding `blurred`
                        /// itself compiles but reads transparent everywhere.
                        /// The wrapper grabs the blurred result at device
                        /// resolution for the SDF pass, like `grab` does for
                        /// the scene.
                        ShaderEffectSource {
                            id: blurredTexture

                            anchors.fill: parent
                            sourceItem: blurred
                            textureSize: Qt.size(Math.max(1, Math.ceil(offscreen.width * root.dpr)),
                                                 Math.max(1, Math.ceil(offscreen.height * root.dpr)))
                            live: true
                            smooth: true
                        }

                        ShaderEffectSource {
                            id: maskGrab

                            anchors.fill: parent
                            sourceItem: maskShape
                            textureSize: Qt.size(Math.max(1, Math.ceil(offscreen.width * root.dpr)),
                                                 Math.max(1, Math.ceil(offscreen.height * root.dpr)))
                            live: false
                            smooth: true
                        }

                        Item {
                            id: maskShape

                            width: offscreen.width
                            height: offscreen.height

                            Rectangle {
                                x: root.margin
                                y: root.margin
                                width: glass.width
                                height: glass.height
                                radius: root.radius
                                color: "#ffffff"
                            }
                        }
                    }

                    Item {
                        id: backdrop

                        x: -root.margin
                        y: -root.margin
                        width: glass.width + root.margin * 2
                        height: glass.height + root.margin * 2

                        // The old path: a second MultiEffect masks the blur.
                        MultiEffect {
                            source: blurred
                            anchors.fill: parent
                            maskEnabled: true
                            maskSource: maskGrab
                            maskThresholdMin: 0.5
                            maskSpreadAtMin: 0.02
                            autoPaddingEnabled: false
                            visible: root.mode === 0
                        }

                        // The new path: one ShaderEffect does the mask, the
                        // edge light and the dither. `edgeTop`/`edgeBottom` and
                        // `dither` are 0 here so this compares the mask alone —
                        // the additions are checked on top once the mask matches.
                        ShaderEffect {
                            id: glassEffect
                            anchors.fill: parent
                            visible: root.mode === 1

                            // Declared, not inherited: `ShaderEffect` has no
                            // built-in `source`, and an undeclared name would
                            // silently fail to reach the sampler.
                            property variant source: blurredTexture
                            fragmentShader: Qt.resolvedUrl("../../../qml/shaders/glass.frag.qsb")

                            property real texWidth: backdrop.width * root.dpr
                            property real texHeight: backdrop.height * root.dpr
                            property real originX: root.margin * root.dpr
                            property real originY: root.margin * root.dpr
                            property real plateWidth: glass.width * root.dpr
                            property real plateHeight: glass.height * root.dpr
                            property real cornerRadius: root.radius * root.dpr
                            property color edgeColor: "#ffffff"
                            property real edgeTop: 0
                            property real edgeBottom: 0
                            property real dither: 0
                        }
                    }
                }
            }
        }
    }
}
