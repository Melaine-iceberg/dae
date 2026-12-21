pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Effects

// The frosted backdrop under a floating plate (dialogs, menus, tooltips,
// toasts, the palette and the side sheets), in the manner of macOS vibrancy.
//
// Qt Quick has no window-server blur behind an item, so the material is
// composed here on the RHI, in two passes: a `ShaderEffectSource` grabs the
// window's scene in the plate's footprint, one `MultiEffect` blurs it hard and
// lifts its saturation (the vibrancy "thickness"), and a second `MultiEffect`
// clips that result to the plate's corner. The clip is a separate pass on
// purpose: masking inside the blur pass would let the blur bleed back out past
// the rounded edge and read as a square patch behind a round outline. A
// translucent veil sits on top so text keeps its contrast, with a hairline edge
// and a one-pixel top highlight the way a macOS material catches the light.
//
// The component is declared as the plate's first child, so it inherits the
// plate's position, scale and opacity — the frost arrives and leaves with the
// plate rather than lagging behind it.
//
// The scene is the `daeGlassScene` item ShellWindow wraps its content in; it is
// found through the window so a plate declared in any file (a tooltip deep in a
// toolbar, a dialog built by a Loader) resolves the same source. A plate that
// lives *inside* the scene (the path bar's completion list) cannot grab its own
// ancestor, so it falls back to the solid `raised` plate it had before — no
// recursion, no regression.
//
// The final mask has two implementations behind `Theme.glassShader`: the
// original `maskGrab` texture plus a second `MultiEffect`, and one
// `ShaderEffect` (`shaders/glass.frag`) that derives the same coverage from a
// rounded-rectangle SDF and adds the edge light and dither. The SDF path was
// compared in `bench/glass-pixel-compare` and is now the default; the old path
// stays intact behind the flag as the rollback.
Item {
    id: root

    /// The plate this frost sits behind. Defaults to the parent it is declared
    /// in; its geometry is read live so a menu that repositions on every open
    /// needs no extra wiring.
    property Item plate: parent
    /// The plate's corner radius. Passed by the caller so the mask and the veil
    /// match the plate exactly.
    property real radius: Theme.radiusMd
    /// The blur kernel ceiling in device pixels. macOS materials blur hard
    /// enough that the backdrop reads as colour, not content; 64 is that.
    property int blurMax: 64
    /// The translucent veil over the frost. Defaults to the `raised` glass tint;
    /// an inverse-surface snackbar passes its own so it keeps its polarity.
    property color veil: Theme.glassTint
    /// The plate's original solid paint, used when the frost cannot run.
    property color solidVeil: Theme.raised

    anchors.fill: parent
    clip: true
    visible: plate !== null && plate.visible

    readonly property real dpr: Screen.devicePixelRatio
    readonly property real margin: Math.ceil(blurMax / Math.max(1, dpr)) + 2

    /// The window's scene content, found by object name among the window's
    /// top-level items. Re-resolved when the window or its children change.
    readonly property Item scene: {
        const window = root.Window.window
        if (window === null || window.contentItem === null)
            return null
        const kids = window.contentItem.children
        for (let index = 0; index < kids.length; index += 1) {
            if (kids[index].objectName === "daeGlassScene")
                return kids[index]
        }
        return null
    }

    /// True when the scene is an ancestor of this plate: grabbing it would be
    /// recursive, so the frost stands down and the veil stays solid.
    readonly property bool recursive: {
        if (scene === null)
            return false
        let ancestor = root.parent
        while (ancestor !== null) {
            if (ancestor === scene)
                return true
            ancestor = ancestor.parent
        }
        return false
    }

    readonly property bool blurActive: Theme.glassEnabled && scene !== null && !recursive
        && root.visible && (plate === null || plate.visible)

    /// The plate's footprint in scene coordinates, expanded by the blur margin.
    /// Mapped from the plate's parent so the plate's own arrival scale does not
    /// churn the grab region every frame of the spring.
    readonly property rect sceneRect: {
        if (!root.blurActive || plate === null || plate.parent === null || scene === null)
            return Qt.rect(0, 0, 0, 0)
        const point = plate.parent.mapToItem(scene, plate.x, plate.y)
        return Qt.rect(point.x - margin, point.y - margin,
                       plate.width + margin * 2, plate.height + margin * 2)
    }

    // Offscreen grab/blur/mask FBOs load only while blur is actually active, so
    // closed kept-alive overlays and recursive plates (e.g. Locator) allocate
    // zero ShaderEffectSource/MultiEffect nodes.
    Loader {
        id: glassLoader

        anchors.fill: parent
        active: root.blurActive
        visible: active

        sourceComponent: Item {
            id: glassLayer

            // The mask texture is `live: false`, so it is rendered once and has
            // to be asked again whenever the plate's geometry changes. The ask
            // goes through `maskLoader.item` only while the old path is loaded;
            // under the SDF path there is no mask to refresh.
            function refreshMask() {
                if (!Theme.glassShader && root.width > 0 && root.height > 0
                        && maskLoader.item !== null) {
                    // qmllint disable missing-property
                    maskLoader.item.refreshMask()
                    // qmllint enable missing-property
                }
            }

            Component.onCompleted: refreshMask()

            Connections {
                target: root
                function onWidthChanged() { glassLayer.refreshMask() }
                function onHeightChanged() { glassLayer.refreshMask() }
                function onRadiusChanged() { glassLayer.refreshMask() }
                function onDprChanged() { glassLayer.refreshMask() }
                function onBlurMaxChanged() { glassLayer.refreshMask() }
            }

            // Every intermediate texture lives offscreen: a `ShaderEffectSource`
            // or `MultiEffect` paints its own output wherever it sits, so
            // leaving them in the plate would leak a square patch of
            // grab/blur/mask past the rounded edge. Only the final masked pass
            // below is allowed to paint in place.
            Item {
                id: offscreen

                x: -100000
                y: -100000
                width: root.width + root.margin * 2
                height: root.height + root.margin * 2

                ShaderEffectSource {
                    id: grab

                    anchors.fill: parent
                    sourceItem: root.scene
                    sourceRect: root.sceneRect
                    textureSize: Qt.size(Math.max(1, Math.ceil(root.sceneRect.width * root.dpr)),
                                         Math.max(1, Math.ceil(root.sceneRect.height * root.dpr)))
                    live: true
                    smooth: true
                    Accessible.ignored: true
                }

                // Pass one: the vibrancy blur. A modest saturation lift keeps
                // colourful backdrops glowing like a macOS material; a strong
                // boost would amplify the shell's own near-neutral surfaces
                // into a colour cast.
                MultiEffect {
                    id: blurred

                    source: grab
                    anchors.fill: parent
                    blurEnabled: true
                    blur: 1.0
                    blurMax: root.blurMax
                    saturation: 1.3
                    autoPaddingEnabled: false
                    Accessible.ignored: true
                }

                /// A `ShaderEffect` samples a texture provider, not a
                /// `MultiEffect` node directly: binding `blurred` itself
                /// compiles but reads transparent everywhere. The wrapper
                /// grabs the blurred output at device resolution for the SDF
                /// pass. It is loaded only for that path, so the mask path
                /// does not pay for an extra offscreen texture.
                Loader {
                    id: blurredTextureLoader

                    anchors.fill: parent
                    active: Theme.glassShader

                    sourceComponent: ShaderEffectSource {
                        anchors.fill: parent
                        sourceItem: blurred
                        live: true
                        smooth: true
                        textureSize: Qt.size(
                            Math.max(1, Math.ceil(offscreen.width * root.dpr)),
                            Math.max(1, Math.ceil(offscreen.height * root.dpr)))
                        Accessible.ignored: true
                    }
                }
            }

            Item {
                id: backdrop

                x: -root.margin
                y: -root.margin
                width: root.width + root.margin * 2
                height: root.height + root.margin * 2

                // The old path: a mask texture plus a second `MultiEffect` that
                // clips the blur to the plate's corner. Keeping the mask in its
                // own pass is what guarantees it lands after the blur, so the
                // frost ends exactly at the rounded edge.
                //
                // Both nodes sit inside one `Loader` rather than merely being
                // hidden: a hidden `ShaderEffectSource` still allocates its FBO,
                // and dropping that allocation is the whole point of the SDF
                // pass. They are together because the `MultiEffect` reads the
                // mask texture, and an id inside a `sourceComponent` is not
                // reachable from another one.
                Loader {
                    id: maskLoader

                    anchors.fill: parent
                    active: !Theme.glassShader
                    visible: active

                    sourceComponent: Item {
                        id: maskLayer

                        function refreshMask() {
                            if (root.width > 0 && root.height > 0)
                                maskGrab.scheduleUpdate()
                        }

                        Component.onCompleted: refreshMask()

                        Item {
                            id: maskOffscreen

                            x: -100000
                            y: -100000
                            width: backdrop.width
                            height: backdrop.height

                            ShaderEffectSource {
                                id: maskGrab

                                anchors.fill: parent
                                sourceItem: maskShape
                                textureSize: Qt.size(Math.max(1, Math.ceil(offscreen.width * root.dpr)),
                                                     Math.max(1, Math.ceil(offscreen.height * root.dpr)))
                                live: false
                                smooth: true
                                Accessible.ignored: true
                            }

                            /// The mask shape: a white rounded rectangle the size
                            /// of the plate, centred in the expanded backdrop so
                            /// its texture aligns with the blur's. Only ever
                            /// sampled as a texture, never painted.
                            Item {
                                id: maskShape

                                width: offscreen.width
                                height: offscreen.height

                                Rectangle {
                                    x: root.margin
                                    y: root.margin
                                    width: root.width
                                    height: root.height
                                    radius: root.radius
                                    color: "#ffffff"
                                }
                            }
                        }

                        MultiEffect {
                            source: blurred
                            anchors.fill: parent
                            maskEnabled: true
                            maskSource: maskGrab
                            maskThresholdMin: 0.5
                            maskSpreadAtMin: 0.02
                            autoPaddingEnabled: false
                            Accessible.ignored: true
                        }
                    }
                }

                // The same clip, done in one `ShaderEffect` (`shaders/glass.frag`):
                // the rounded-rectangle SDF replaces the mask texture and this
                // second `MultiEffect` alike, and the edge light and dither ride
                // along. Gated on `Theme.glassShader` so the two paths can be
                // compared before one of them is retired.
                ShaderEffect {
                    id: frost

                    anchors.fill: parent
                    visible: Theme.glassShader

                    // `ShaderEffect` has no built-in `source`; declaring it is
                    // what binds the texture to the shader's sampler. It has
                    // to be the texture provider above, not the `MultiEffect`.
                    property variant source: blurredTextureLoader.item

                    /// The expanded backdrop in device pixels. The shader works
                    /// in those, so the SDF's one-pixel transition is one device
                    /// pixel at any DPR.
                    readonly property real texWidth: backdrop.width * root.dpr
                    readonly property real texHeight: backdrop.height * root.dpr
                    /// Where the plate starts inside that texture: the blur
                    /// margin on each side.
                    readonly property real originX: root.margin * root.dpr
                    readonly property real originY: root.margin * root.dpr
                    readonly property real plateWidth: root.width * root.dpr
                    readonly property real plateHeight: root.height * root.dpr
                    readonly property real cornerRadius: root.radius * root.dpr

                    property color edgeColor: Theme.glassHighlight
                    /// The edge light fades from the top edge down to the bottom,
                    /// the way a material lit from above catches its rim.
                    property real edgeTop: 0.14
                    property real edgeBottom: 0.04
                    /// ±0.5 LSB, which is what a wide blur needs to stop
                    /// banding on a smooth gradient.
                    property real dither: 0.5

                    fragmentShader: Qt.resolvedUrl("shaders/glass.frag.qsb")
                    Accessible.ignored: true
                }
            }
        }
    }

    /// The veil. Translucent over the frost so the blur reads through; solid
    /// `raised` when the frost cannot run, which is the plate's original look.
    Rectangle {
        anchors.fill: parent
        radius: root.radius
        color: root.blurActive ? root.veil : root.solidVeil
        border.width: root.blurActive ? 1 : 0
        border.color: Theme.glassEdge
        Accessible.ignored: true

        // The top highlight: one pixel of caught light inside the corner, the
        // way a macOS material's upper edge reads slightly brighter. The
        // shader draws its own edge light along the whole rounded rim, so this
        // only stands in while the old path paints — otherwise the top edge
        // would carry two highlights.
        Rectangle {
            visible: root.blurActive && !Theme.glassShader
            anchors.top: parent.top
            anchors.topMargin: 1
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: root.radius
            anchors.rightMargin: root.radius
            height: 1
            color: Theme.glassHighlight
            Accessible.ignored: true
        }
    }
}