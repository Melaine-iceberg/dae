pragma Singleton
pragma ComponentBehavior: Bound
import QtQuick
// The Rust singletons (`Appearance`, `Workspace`) live in module `dae`, which
// the shell's own files reach through the qrc path's implicit import. A
// singleton has no such implicit import, so it is named here.
import dae

// The shell's single source of colour, shape, type and motion.
//
// The design language is Material 3 Expressive (m3.material.io): colour roles
// rather than raw greys, the tonal surface ladder, the ten-step corner scale,
// the emphasized type styles, and spring-like motion. It is applied at desktop
// density — rows stay 32 dp, controls 28–32 dp — because this is a file
// manager, not a phone. Everything below is still one token layer:
//
//   1. Colour follows M3 roles. `primary`/`inkOnPrimary`/`primaryContainer` and
//      the `surfaceContainer*` ladder replace the old "four greys plus an
//      accent" idea. A selected row is `secondaryContainer`, a floating
//      surface is `surfaceContainerHigh`, and the model keeps the seed colour
//      (system accent or brand teal) flowing into every derived role.
//   2. Shape follows the desktop corner scale: 3 / 6 / 8 / 12 (plus 16 for
//      prominent wrapped cards and pills where appropriate). Buttons, tabs,
//      rows and fields take the 6–8 dp corners; menus, dialogs and the palette
//      take the 12 dp large one. Only genuinely circular things (icon buttons,
//      switches, dots) and pill controls are round.
//   3. Type uses the M3 scale translated to the app's density: label 11/12,
//      body 14, title 17, headline 22. Emphasized weights (500/600) mark the
//      selected and primary thing, matching the "emphasized" type styles.
//   4. Motion is the M3 Expressive spring system, used where a desktop app
//      wants it: switches and sliders settle on a spatial spring, while
//      colour and opacity ride effects curves. Surfaces do not pop or squish
//      into place; a menu or dialog appears where it belongs.
//
// Colour values remain literals (or contrast-guarded derivations) so the
// acceptance gate in `docs/ui-redesign/check-contrast.mjs` can still measure
// every pair. The legacy Graphite names are retained as aliases so no call
// site breaks; new work should use the M3 role names.
QtObject {
    id: theme

    // ── Source ──────────────────────────────────────────────────────────────
    /// Mirrors `ShellWindow.dark` exactly. Every component already receives
    /// `dark` as a property; this exists so a surface that is constructed
    /// outside the shell tree (a dialog, a tear-off window, a toast) still
    /// resolves the right palette without being handed the flag.
    final readonly property bool dark: Appearance.theme === "dark"
        || (Appearance.theme === "system" && Workspace.systemDark)

    // ── Seed & interaction ──────────────────────────────────────────────────
    /// The app's own seed colour — Chrome GM3 Blue (tone 40 light / tone 80 dark).
    final readonly property color brandAccent: dark ? "#a8c7fa" : "#0b57d0"
    /// `primary` in M3 role terms. The preference decides its source: "system"
    /// follows the desktop's accent reading, "brand" stays on dae's GM3 blue,
    /// and "custom" uses the seed the user picked in the settings palette.
    final readonly property color accent: Appearance.accent === "custom"
        && Appearance.customAccent !== "" ? Appearance.customAccent
        : (Appearance.accent === "system" && Workspace.accent !== ""
            ? Workspace.accent : brandAccent)
    /// M3 primary. The alias exists so new components can speak roles while
    /// old ones keep saying `accent`.
    final readonly property color primary: accent
    /// Primary under the pointer. M3 raises a filled control with an 8–10 %
    /// on-primary state layer, which lightens a dark seed and lifts a light one.
    final readonly property color accentHover: mix(accent, inkOnAccent, 0.10)
    /// Ink on a fill that is saturated in both themes and belongs to someone
    /// else: a provider tile, the Windows close button, an error toast.
    final readonly property color inkOnSolid: "#ffffff"
    /// WCAG relative luminance of the resolved accent, used only to pick the
    /// ink that sits on top of it.
    final readonly property real accentLuminance: luminance(accent)
    final readonly property real accentHue: rgbToHsl(accent).h

    // ── M3 colour roles ─────────────────────────────────────────────────────
    /// Primary container: a pale seed wash in light, a deep seed in dark.
    /// Derived from the resolved seed so a desktop accent moves the whole
    /// family, with the container ink contrast-guarded.
    final readonly property color primaryContainer: dark
        ? mix(accent, window, 0.34) : mix(accent, white, 0.16)
    /// Secondary in M3 is the seed hue at low chroma: it carries selection
    /// without shouting.
    final readonly property color secondary: dark
        ? withLightness(desaturate(accent, 0.20), 0.76)
        : withLightness(desaturate(accent, 0.20), 0.34)
    /// Selection is the most frequent colour in the shell: tabs, sidebar
    /// destinations, list rows and grid tiles all wear it at once. It keeps
    /// more chroma than a strict M3 secondary would, because a desktop window
    /// shows a dozen selected things side by side and a grey pill reads as
    /// "disabled" rather than "chosen".
    final readonly property color secondaryContainer: dark
        ? hslColor(accentHue, 0.36, 0.25, 1)
        : hslColor(accentHue, 0.72, 0.90, 1)
    /// Tertiary is the seed rotated 60°: the expressive counterweight used for
    /// badges, pinned marks and one-off emphasis.
    final readonly property color tertiary: dark
        ? hslColor(accentHue + 60, 0.42, 0.78, 1)
        : hslColor(accentHue + 60, 0.38, 0.36, 1)
    final readonly property color tertiaryContainer: dark
        ? hslColor(accentHue + 60, 0.38, 0.27, 1)
        : hslColor(accentHue + 60, 0.52, 0.90, 1)

    /// Error roles. The filled error colour stays the shell's existing red;
    /// the containers are the M3 pairing.
    final readonly property color error: dark ? "#f47b74" : "#ba2b2e"
    final readonly property color errorContainer: dark ? "#8c1d18" : "#ffdad6"

    // ── Ink on role colours ─────────────────────────────────────────────────
    // Qt reserves the `on…` prefix for signal handlers: a property named
    // `on<Role>` whose `<Role>` is also a property of this object loses its
    // binding at runtime and silently reads the default #000000 (`onSurface`
    // next to `surface`, `onAccent` next to `accent`). The ink roles are
    // therefore spelled `inkOn<Role>`; the comment above each still names the
    // M3 role it answers.
    /// The printer's poles as colours, not hex strings: the helpers read
    /// `.r/.g/.b`, and a string argument would hand them NaN.
    final readonly property color white: "#ffffff"
    final readonly property color black: "#000000"
    /// The preferred ink over the filled error role and the error container,
    /// before `readableInk` verifies the pair clears 4.5:1.
    final readonly property color errorSolidInk: dark ? "#3a0b0a" : white
    final readonly property color errorContainerInk: dark ? "#ffdad6" : "#410e0b"
    /// Ink on `primary`.
    final readonly property color inkOnAccent: accentLuminance > 0.45
        ? (dark ? "#0b0f0e" : "#101413") : "#ffffff"
    final readonly property color inkOnPrimary: inkOnAccent
    final readonly property color inkOnPrimaryContainer: readableInk(primaryContainer,
        dark ? mix(accent, white, 0.82) : mix(accent, black, 0.72))
    final readonly property color inkOnSecondary: readableInk(secondary, "transparent")
    final readonly property color inkOnSecondaryContainer: readableInk(secondaryContainer,
        dark ? hslColor(accentHue, 0.55, 0.93, 1)
             : hslColor(accentHue, 0.55, 0.13, 1))
    final readonly property color inkOnTertiary: readableInk(tertiary, "transparent")
    final readonly property color inkOnTertiaryContainer: readableInk(tertiaryContainer,
        dark ? hslColor(accentHue + 60, 0.65, 0.90, 1)
             : hslColor(accentHue + 60, 0.60, 0.14, 1))
    final readonly property color inkOnError: readableInk(error, errorSolidInk)
    final readonly property color inkOnErrorContainer: readableInk(errorContainer,
        errorContainerInk)
    /// `kColorSysOnSurface` / `kColorSysOnSurfaceVariant` in Chromium's
    /// default dark: #E3E3E3 and #C7C7C7 (the toolbar button icon).
    final readonly property color inkOnSurface: dark ? "#e3e3e3" : "#1f1f1f"
    final readonly property color inkOnSurfaceVariant: dark ? "#c7c7c7" : "#444746"
    final readonly property color inkOnDanger: inkOnError

    // ── M3 surfaces (Chrome Desktop GM3 tonal ladder) ───────────────────────
    /// The tonal surface ladder tuned to Chrome Desktop: iconic periwinkle-blue
    /// tab strip (`tabStrip` #d3e3fd in light / #1f2020 in dark), pure white /
    /// `#3c3c3c` toolbar + active tab (`toolbar`), soft cool sidebar
    /// (`chrome`), and `#edf2fa` / `#282828` Omnibox well (`field`).
    ///
    /// Dark uses a monotonic warm-neutral ladder anchored on `#1f2020` canvas
    /// so the tab strip recedes (`#191919`, `#131314` when unfocused), the
    /// toolbar lifts gently (`#2c2c2c`) instead of forming a harsh bright band
    /// over the listing, and `surfaceContainer*` rises cleanly without
    /// inversion (`#1a1a1a` → `#242424` → `#282828` → `#303030` → `#353535`).
    final readonly property color surface: dark ? "#1f2020" : "#ffffff"
    final readonly property color surfaceDim: dark ? "#171717" : "#e6ebf4"
    final readonly property color surfaceBright: dark ? "#2c2c2c" : "#ffffff"
    final readonly property color surfaceContainerLowest: dark ? "#1a1a1a" : "#ffffff"
    final readonly property color surfaceContainerLow: dark ? "#242424" : "#f3f6fc"
    final readonly property color surfaceContainer: dark ? "#282828" : "#edf2fa"
    final readonly property color surfaceContainerHigh: dark ? "#303030" : "#ffffff"
    final readonly property color surfaceContainerHighest: dark ? "#353535" : "#e4ebf6"

    final readonly property color outline: dark ? "#8e8e8e" : "#747775"
    final readonly property color outlineVariant: dark ? "#3a3a3a" : "#e1e3e1"
    final readonly property color inverseSurface: dark ? "#e3e3e3" : "#303134"
    final readonly property color inverseOnSurface: dark ? "#1f2020" : "#f8f9fa"
    final readonly property color inversePrimary: dark
        ? withLightness(accent, 0.34) : withLightness(accent, 0.76)
    final readonly property color inverseError: dark ? "#ba2b2e" : "#f47b74"
    final readonly property color inverseSuccess: dark ? "#227849" : "#7bc495"
    final readonly property color inverseHover: Qt.rgba(inverseOnSurface.r, inverseOnSurface.g,
                                                        inverseOnSurface.b, dark ? 0.08 : 0.12)
    final readonly property color inverseRipple: Qt.rgba(inverseOnSurface.r, inverseOnSurface.g,
                                                         inverseOnSurface.b, dark ? 0.14 : 0.20)

    // ── Legacy & Chrome surface aliases ─────────────────────────────────────
    /// The window's bottom layer, visible only in the gutters.
    final readonly property color window: surfaceDim
    /// The frame: sidebar, status bar, inspector.
    final readonly property color chrome: surfaceContainerLow
    /// The tab row's own band: Chrome Refresh 2023 `#d3e3fd` in default light
    /// mode (and dynamically seed-tinted when custom accent is chosen). In
    /// dark mode the unfocused strip recedes darker instead of brightening.
    final readonly property color tabStrip: dark
        ? (Appearance.accent === "brand" ? "#19191a" : mix(accent, "#19191a", 0.08))
        : (Appearance.accent === "brand" ? "#d3e3fd" : mix(accent, "#e9effa", 0.18))
    final readonly property color tabStripInactive: dark
        ? "#141415"
        : "#e8eef7"
    /// Leading tab-search button well inside the tab strip.
    final readonly property color tabSearchFill: dark ? "#282828" : "#edf2fa"
    final readonly property color tabSearchHover: dark ? "#363636" : "#dde7fb"
    /// The toolbar and active tab share this exact surface so the active tab
    /// connects seamlessly into the toolbar below it without a seam.
    final readonly property color toolbar: dark ? "#2c2c2c" : "#ffffff"
    final readonly property color tabActive: toolbar
    /// Inactive tab hover pill and vertical divider between tabs and before `+`.
    final readonly property color tabHover: dark
        ? Qt.rgba(1, 1, 1, 0.10) : Qt.rgba(0.043, 0.341, 0.816, 0.10)
    /// `kColorSysOnHeaderDivider`: the 2×16 separator between inactive tabs.
    final readonly property color tabDivider: dark
        ? "#4a4a4a" : "#a8c7fa"
    /// Content: the listing, the grid, the preview body.
    final readonly property color canvas: surface
    /// A surface that floats above everything: menus, dialogs, the palette.
    final readonly property color raised: surfaceContainerHigh
    /// Whether floating surfaces frost the scene behind them.
    final readonly property bool glassEnabled: Appearance.frostedGlass
    /// The frosted-glass veil painted over the blurred scene behind a floating
    /// plate.
    final readonly property color glassTint: dark ? Qt.rgba(0.125, 0.125, 0.125, 0.82)
                                            : Qt.rgba(1.0, 1.0, 1.0, 0.86)
    /// The hairline edge of a floating or glass plate.
    final readonly property color glassEdge: dark ? Qt.rgba(1, 1, 1, 0.14)
                                            : Qt.rgba(0, 0, 0, 0.10)
    /// Retained for the standby `Glass.qml` SDF shader path (`bench/glass-pixel-compare`).
    final readonly property bool glassShader: true
    final readonly property color glassHighlight: dark ? Qt.rgba(1, 1, 1, 0.08)
                                                 : Qt.rgba(1, 1, 1, 0.75)
    /// An input well: Omnibox resting, search, path editing (M3 2026
    /// `surfaceContainer`, recessed slightly inside the dark toolbar).
    final readonly property color field: dark ? "#212122" : surfaceContainer
    final readonly property color fieldHover: dark ? "#262628" : "#e3eaf6"
    /// A surface *inside* a surface: preview wells, tag pills, cards.
    final readonly property color inset: surfaceContainerLow

    /// Whether a background image is set. The listing surfaces below switch
    /// from the solid canvas to a translucent one so the image shows through;
    /// chrome stays solid, which keeps the frame readable.
    final readonly property bool hasBackground: ExplorerPrefs.backgroundImage !== ""
    /// How much canvas stays over the image: 1 is solid, 0.1 is the floor.
    final readonly property real contentAlpha: hasBackground
        ? Math.max(0.1, 1 - ExplorerPrefs.backgroundDim / 100) : 1
    /// The listing canvas. Identical to `canvas` without a background image.
    final readonly property color content: Qt.rgba(canvas.r, canvas.g, canvas.b,
                                             contentAlpha)

    // ── Material tint ───────────────────────────────────────────────────────
    /// The veil painted over a native backdrop. Only the chrome bar (`panel`
    /// false) stays translucent so the backdrop reads through it; every panel
    /// surface is solid, which confines the material to the tab bar alone.
    function backdropTint(material: string, isDark: bool, panel: bool): color {
        if (material === "none" || panel)
            return isDark ? theme.window : theme.chrome
        const blur = material === "blur"
        const alpha = blur
            ? (isDark ? 0.78 : 0.86)
            : (isDark ? 0.38 : 0.46)
        return isDark
            ? Qt.rgba(0.031, 0.047, 0.043, alpha)
            : Qt.rgba(0.945, 0.961, 0.953, alpha)
    }

    // ── Ink ─────────────────────────────────────────────────────────────────
    final readonly property color ink: inkOnSurface
    final readonly property color inkSecondary: inkOnSurfaceVariant
    /// Tertiary text is lifted slightly in dark mode so 11 px labels still
    /// clear 4.5:1 on `canvas`, `toolbar`, and `selection` alike.
    final readonly property color inkTertiary: dark ? "#ababab" : "#5f6368"

    // ── Lines ───────────────────────────────────────────────────────────────
    /// Region boundaries. `outlineVariant` is the M3 divider role.
    final readonly property color hairline: outlineVariant
    /// A control's edge.
    final readonly property color line: outline
    /// The edge of something that has to be seen: a drop target, a focus ring.
    final readonly property color lineStrong: inkOnSurfaceVariant
    /// Floating surfaces keep a crisp 1px hairline in Chrome Desktop.
    final readonly property color overlayLine: dark ? Qt.rgba(1, 1, 1, 0.10) : Qt.rgba(0, 0, 0, 0.08)

    // ── State ───────────────────────────────────────────────────────────────
    /// Chrome Desktop's state layers: `kColorSysStateHoverOnSubtle` is
    /// #FDFCFB @ 10 % in dark / #1F1F1F @ 6 % in light, and the neutral ripple
    /// `kColorSysStateRippleNeutralOnSubtle` @ 16 % / @ 8 %.
    final readonly property color hover: Qt.rgba(inkOnSurface.r, inkOnSurface.g,
                                          inkOnSurface.b, dark ? 0.10 : 0.06)
    final readonly property color ripple: Qt.rgba(inkOnSurface.r, inkOnSurface.g,
                                           inkOnSurface.b, dark ? 0.16 : 0.08)
    final readonly property color accentRipple: Qt.rgba(inkOnAccent.r, inkOnAccent.g,
                                                 inkOnAccent.b, 0.20)
    /// Behind a modal. M3 scrim is 32 % black.
    final readonly property color scrim: "#52000000"
    /// The selected row / tile / menu item. In M3 that is the secondary
    /// container, not a wash of the accent.
    final readonly property color selection: secondaryContainer
    final readonly property color selectionInk: inkOnSecondaryContainer

    // ── Accent-derived washes ───────────────────────────────────────────────
    /// Hover, focus and drop washes that are not a full selected container.
    final readonly property color accentFaint: Qt.rgba(accent.r, accent.g, accent.b,
                                                 dark ? 0.10 : 0.06)
    final readonly property color accentSoft: Qt.rgba(accent.r, accent.g, accent.b,
                                                dark ? 0.24 : 0.12)
    final readonly property color accentSoftStrong: Qt.rgba(accent.r, accent.g,
                                                      accent.b,
                                                      dark ? 0.40 : 0.22)

    // ── Meaning (legacy names) ──────────────────────────────────────────────
    final readonly property color danger: error
    final readonly property color dangerSolid: error
    final readonly property color dangerSolidHover: mix(error, inkOnError, 0.10)
    final readonly property color success: dark ? "#7bc495" : "#227849"
    final readonly property color warning: dark ? "#e6b55d" : "#8d5a00"

    // ── File families ───────────────────────────────────────────────────────
    /// Fourteen families at constant lightness and chroma, hue only. The two
    /// tables are literals so the contrast script can read them; `fileColor()`
    /// is the only accessor, and an unknown family falls back to `other`.
    final readonly property var fileFamiliesLight: ({
            "folder": "#7c5d2f",
            "document": "#57608e",
            "spreadsheet": "#476f48",
            "presentation": "#89524d",
            "pdf": "#87515d",
            "image": "#79547b",
            "video": "#6a5988",
            "audio": "#815a33",
            "archive": "#87553e",
            "code": "#336a88",
            "text": "#3f678c",
            "font": "#645b8b",
            "executable": "#6a6630",
            "other": "#4d638e"
        })
    final readonly property var fileFamiliesDark: ({
            "folder": "#d2b690",
            "document": "#afb8e2",
            "spreadsheet": "#a3c5a3",
            "presentation": "#dfaca7",
            "pdf": "#ddabb5",
            "image": "#cfaed0",
            "video": "#c0b2dc",
            "audio": "#d6b393",
            "archive": "#dcaf9b",
            "code": "#95c1dc",
            "text": "#9dbfe0",
            "font": "#bbb4df",
            "executable": "#c0bd91",
            "other": "#a7bbe2"
        })

    /// The mark colour for a file family. `family` is what
    /// `dae-qt::model::category_of()` reports; an unknown value is `other`.
    function fileColor(family: string): color {
        const table = dark ? fileFamiliesDark : fileFamiliesLight
        return table[family] !== undefined ? table[family] : table["other"]
    }

    /// A folder's silhouette. The family colour carries both the outline and
    /// the wash, so the mark is one hue; the neutral ink it used to borrow left
    /// a grey edge around a beige shape, which at 18 dp read as dirt rather
    /// than as a folder.
    final readonly property color folderOutline: dark
        ? fileColor("folder")
        : mix(fileColor("folder"), black, 0.78)

    /// The eight tag colours: fixed options at one lightness, because a free
    /// picker cannot promise that any two tags stay legible on both themes.
    final readonly property list<string> tagPaletteLight: [
        "#a3392f", "#9a5a20", "#7d6a12", "#2f6b34",
        "#1d6560", "#2b5590", "#5b3f92", "#5c6169"
    ]
    final readonly property list<string> tagPaletteDark: [
        "#e08585", "#e0a377", "#ddc274", "#8fc48c",
        "#7fc3bd", "#82a9dd", "#ab93dd", "#a8adb4"
    ]
    final readonly property list<string> tagColors: dark ? tagPaletteDark : tagPaletteLight
    final readonly property var tagLegacyMap: ({
            "#4c8dff": 5,
            "#e0524d": 0,
            "#e5a13a": 1,
            "#3fa66b": 3,
            "#8b6cf0": 6,
            "#d95fa3": 0,
            "#2aa9b8": 4,
            "#8a94a6": 7
        })

    /// The option index a stored colour stands for, or -1 for a hand-edited
    /// value outside the fixed eight.
    function tagColorIndex(value: string): int {
        const key = String(value).toLowerCase()
        let index = tagPaletteLight.indexOf(key)
        if (index < 0)
            index = tagPaletteDark.indexOf(key)
        if (index < 0 && tagLegacyMap[key] !== undefined)
            index = tagLegacyMap[key]
        return index === undefined ? -1 : index
    }

    /// The current theme's paint for one of the eight options.
    function tagColor(index: int): color {
        const clamped = Math.max(0, Math.min(tagColors.length - 1, index))
        return tagColors[clamped]
    }

    /// The colour to paint for a stored tag value. An out-of-palette value is
    /// kept verbatim so a hand-edited file is not silently recoloured.
    function tagColorFor(value: string): color {
        const index = tagColorIndex(value)
        return index < 0 ? String(value) : tagColors[index]
    }

    // ── Terminal ────────────────────────────────────────────────────────────
    // Tracks `crates/dae-core/src/pty.rs::palette` and `terminalBackground`
    // in `terminal_item.cpp` so the panel's padding meets the grid seamlessly.
    final readonly property color terminalCanvas: dark ? "#101216" : "#fdfdfd"
    final readonly property color terminalHeader: chrome
    final readonly property color terminalInk: inkSecondary
    final readonly property color terminalInkStrong: ink

    // ── Motion ──────────────────────────────────────────────────────────────
    /// Qt 6 has no system-wide reduced-motion query, so `explorer.ini` carries
    /// the switch and every `Behavior` asks this before it runs.
    final readonly property bool motion: !ExplorerPrefs.reduceMotion
    /// The product-level motion scheme (m3.material.io/styles/motion). The
    /// expressive scheme overshoots into place; the standard scheme eases in
    /// without bounce, for people who want the calmer feel. Both honour
    /// `reduceMotion`, which collapses everything to an instant switch.
    final readonly property bool expressive: ExplorerPrefs.motionScheme !== "standard"

    /// The remaining springs move the parts a desktop app expects to feel
    /// physical — the switch's thumb, the slider's handle — while colour and
    /// opacity ride fixed effects curves. Qt's `SpringAnimation` integrates a
    /// normalised spring (its `spring`/`damping` are not physical stiffness and
    /// damping ratio — large stiffness values diverge), so the six tokens below
    /// were calibrated against the scheme's published overshoot and settle
    /// targets by sampling the animation headless:
    ///
    ///   spatial fast     ~14 % overshoot, ~170 ms  (switch thumb, slider)
    ///   spatial default  ~8 % overshoot, ~270 ms   (moving panels)
    ///   spatial slow     gentle overshoot, ~350 ms (large surfaces)
    ///   effects fast     no overshoot, ~125 ms
    ///   effects default  no overshoot, ~220 ms
    ///   effects slow     no overshoot, ~310 ms
    ///
    /// The standard scheme raises the spatial damping until the overshoot is
    /// gone and keeps the effects springs, which already do not bounce.
    final readonly property real springSpatialFast: 2.5
    final readonly property real dampSpatialFast: expressive ? 0.20 : 0.40
    final readonly property real springSpatial: 1.0
    final readonly property real dampSpatial: expressive ? 0.15 : 0.30
    final readonly property real springSpatialSlow: 0.7
    final readonly property real dampSpatialSlow: expressive ? 0.16 : 0.30
    final readonly property real springEffectsFast: 3.0
    final readonly property real dampEffectsFast: 0.40
    final readonly property real springEffects: 2.0
    final readonly property real dampEffects: 0.40
    final readonly property real springEffectsSlow: 1.5
    final readonly property real dampEffectsSlow: 0.40

    /// Duration tokens for the render-thread animators that cannot spring
    /// (colour and opacity fades). They mirror the effects springs' settle
    /// times so a fade and a spring land together.
    final readonly property int motionFast: 120
    final readonly property int motionEffects: 180
    final readonly property int motionSelect: 180
    final readonly property int motionPanel: 280
    final readonly property int motionOverlay: 220
    /// Legacy easing aliases. New spatial motion uses the springs above; these
    /// remain for the few `Behavior`s that still ride an animator.
    final readonly property int motionEaseSpatial: Easing.OutBack
    final readonly property int motionEaseEffects: Easing.OutCubic

    /// Periods of the two loops, named so their call sites carry no magic
    /// number: a skeleton bar's sweep and a busy mark's turn. A loop is not a
    /// transition, so neither belongs to the fixed tokens above.
    final readonly property int motionSweep: 1400
    final readonly property int motionSpin: 900

    /// M3 desktop motion scales with what actually moves: a small thing over a
    /// short distance is quick, a panel crossing the window is not. Returns
    /// 90–330 ms for the animators that cannot spring (a width, a slide, a
    /// panel); the springs above stay for whatever should overshoot into
    /// place, and the fixed tokens above for a change in place.
    function motionFor(distance: real, size: real): int {
        const d = Math.max(0, Math.min(1, distance / 480))
        const s = Math.max(0, Math.min(1, size / 480))
        return Math.round(90 + 150 * d + 90 * s)
    }

    // ── Type ────────────────────────────────────────────────────────────────
    /// M3 roles at desktop density. Every value is an integer because Qt's
    /// `font.pixelSize` is an int.
    ///
    ///   labelSmall 11 (counts, badges only)
    ///   labelMedium/labelLarge 12 (column heads, section heads, status)
    ///   bodyMedium 13 (rows: the one rung a dense desktop list needs and the
    ///                 phone scale does not have)
    ///   bodyLarge 14 (prose, paths, single-line controls)
    ///   titleMedium 17
    ///   titleLarge 22 / headlineSmall 24 (hero moments only)
    final readonly property int typeMicro: 11
    final readonly property int typeCaption: 12
    /// The listing's own body rung. A 32 dp row holds 13 px text with 9–10 px
    /// of air above and below; 14 read as a phone list on a desktop window.
    final readonly property int typeRow: 13
    final readonly property int typeBody: 14
    final readonly property int typeHeading: 17
    /// The command palette's query line: one rung above the title.
    final readonly property int typeInput: 18
    /// Expressive hero sizes; use only for empty states and overview headers.
    final readonly property int typeTitleLarge: 22
    final readonly property int typeHeadlineSmall: 24

    /// Retired rung names, kept as aliases so an un-migrated call site cannot
    /// reintroduce a size outside the scale.
    final readonly property int typeSmall: typeCaption
    final readonly property int typeName: typeBody
    final readonly property int typeEmphasis: typeHeading
    final readonly property int typeTitle: typeHeading
    final readonly property int typeDisplay: typeTitleLarge

    /// Emphasized weights, mirroring M3's emphasized type styles.
    final readonly property int weightStrong: Font.Medium
    final readonly property int weightEmphasis: Font.DemiBold

    /// Populated lazily so cold startup skips enumerating the full OS font
    /// database unless custom font validation or the settings font picker asks.
    final property list<string> _installedFamiliesCache: []
    final property bool _installedFamiliesLoaded: false

    function installedFontFamilies(): list<string> {
        if (!theme._installedFamiliesLoaded) {
            theme._installedFamiliesCache = Qt.fontFamilies()
            theme._installedFamiliesLoaded = true
        }
        return theme._installedFamiliesCache
    }

    /// The UI face: bundled Google Sans Flex, one variable file covering every
    /// weight, width and optical size the type scale uses.
    final readonly property string uiFamily: {
        const custom = String(Appearance.appliedUiFont || "").trim()
        if (custom !== "" && theme.installedFontFamilies().indexOf(custom) >= 0)
            return custom
        return "Google Sans Flex"
    }

    /// Fixed-pitch for terminals, diffs, sizes and rates.
    final readonly property string monoFamily: {
        const custom = String(Appearance.monoFontFamily || "").trim()
        if (custom !== "" && theme.installedFontFamilies().indexOf(custom) >= 0)
            return custom
        return "Google Sans Code"
    }

    /// Pre-allocated variable font axis maps for Google Sans Flex. `wght` is
    /// intentionally omitted so Qt continues mapping `font.weight` onto it.
    final readonly property bool usingBundledUiFont: theme.uiFamily === "Google Sans Flex"
    final readonly property var emptyAxes: ({})
    final readonly property var fontAxesHero: theme.usingBundledUiFont
        ? ({ "opsz": 36, "ROND": theme.expressive ? 65 : 0 }) : theme.emptyAxes
    final readonly property var fontAxesTitle: theme.usingBundledUiFont
        ? ({ "opsz": 24, "ROND": theme.expressive ? 40 : 0 }) : theme.emptyAxes
    final readonly property var fontAxesControl: theme.usingBundledUiFont
        ? ({ "opsz": 18, "ROND": 0, "wdth": 100 }) : theme.emptyAxes
    final readonly property var fontAxesControlActive: theme.usingBundledUiFont
        ? ({ "opsz": 18, "ROND": theme.expressive ? 55 : 0, "wdth": theme.expressive ? 102 : 100 })
        : theme.emptyAxes
    final readonly property var fontAxesCaption: theme.usingBundledUiFont
        ? ({ "opsz": 12 }) : theme.emptyAxes

    // ── Leading ─────────────────────────────────────────────────────────────
    final readonly property real leadingTight: 1.3
    final readonly property real leadingBody: 1.45
    final readonly property real leadingProse: 1.6

    // ── Spacing ─────────────────────────────────────────────────────────────
    /// The M3 spacing scale at desktop density: an 8 dp base (`space100`) plus
    /// the half step a dense surface needs. Padding, gaps and margins read
    /// from here. The migration is deliberately gradual — a file that is
    /// edited for another reason swaps its literals, and the rest of the tree
    /// keeps its numbers until it is next touched.
    final readonly property int space050: 4
    final readonly property int space100: 8
    final readonly property int space150: 12
    final readonly property int space200: 16
    final readonly property int space300: 24
    final readonly property int space400: 32

    // ── Shape ───────────────────────────────────────────────────────────────
    /// The desktop corner scale. Components map to roles:
    ///
    ///   xs 3    keycaps, tags, the paper of a file mark, nested wells
    ///   sm 6    rows, tabs, buttons, chips, text fields, breadcrumb plates
    ///   md 8    menu rows, tooltips, floating cards, grid selection, thumbs
    ///   lg 12   menus, dialogs, the command palette, large floating panels
    ///   full    true circles and pill-capable Expressive controls
    final readonly property int radiusXs: 3
    final readonly property int radiusSm: 6
    final readonly property int radiusMd: 8
    final readonly property int radiusLg: 12
    /// Dialog-sized alias. Floating surfaces that own the screen (a dialog,
    /// the palette) name `lg` directly; this keeps the older call sites and
    /// their intent readable without a second, larger value.
    final readonly property int radiusXl: radiusLg
    final readonly property int radiusFull: 999

    /// Material 2026 / M3 Expressive desktop-calibrated shape tokens:
    /// tight joined inner edges inside connected button groups and segmented
    /// lists, generous outer corners, pill-capable controls that morph to
    /// `radiusButtonPress` on pointer press, and the floating selection bar.
    final readonly property int radiusSegInner: 4
    final readonly property int radiusSegOuter: 12
    final readonly property int radiusControl: 16
    final readonly property int radiusButtonPress: 8
    final readonly property int radiusToolbarFloat: radiusFull

    /// Floating contextual selection toolbar height and the scroll clearance
    /// the listing reserves below its last row while the bar is visible.
    final readonly property int floatingBarHeight: 44
    final readonly property int floatingBarClearance: 68

    /// Maximum readable width of the primary Name column in left-aligned
    /// data tables (`FileList`, `TrashView`), matching Explorer-style desktop
    /// proportions so metadata stays grouped beside filenames and row plates
    /// stop at the column track instead of stretching to the window edge.
    final readonly property int listNameMaxWidth: 360

    /// Maximum readable width of centred single-column pages (`OverviewView`,
    /// `SettingsPanel`), matching M3 Desktop's readable-measure guidance.
    final readonly property int readingMaxWidth: 880

    /// The width of a structural rule: one device pixel.
    function ruleWidth(dpr: real): real {
        return 1 / Math.max(1, dpr)
    }

    /// A control's border: one dp.
    final readonly property int edgeWidth: 1

    /// Row heights; the header is always the paired value.
    final readonly property int rowCompact: 28
    final readonly property int rowDefault: 32
    final readonly property int rowSpacious: 40

    /// Control heights — one ladder for everything the pointer can hit.
    final readonly property int controlXs: 20
    final readonly property int controlSm: 24
    final readonly property int controlMd: 28
    final readonly property int controlLg: 32
    final readonly property int controlXl: 36

    /// The chrome bands. The tab row is 40 dp and the native side's
    /// `kTitleBarDp` is the same number. The toolbar is Chromium's derived
    /// height: max(location bar 34, toolbar button 34) + 2 × 6 interior margin.
    final readonly property int shellTitle: 40
    final readonly property int shellNav: 46
    final readonly property int shellStatus: 32

    /// Chrome Desktop's toolbar button: 34 dp, fully round, 20 dp icon
    /// (`kToolbarButtonHeight`, `kToolbarButtonIconSize`).
    final readonly property int toolbarButton: 34
    final readonly property int toolbarIcon: 20
    /// The Omnibox: 34 dp tall, and `GetBorderRadius()` is min(w, h) / 2.
    final readonly property int locationBarHeight: 34
    final readonly property int locationBarRadius: 17

    /// Panel widths. Every one is draggable within its band.
    final readonly property int sidebarWidth: 240
    final readonly property int sidebarMin: 180
    final readonly property int sidebarMax: 300
    final readonly property int inspectorWidth: 300
    final readonly property int inspectorMin: 260
    final readonly property int inspectorMax: 420
    final readonly property int terminalHeight: 240
    final readonly property int terminalMin: 160
    final readonly property int terminalMax: 480

    /// How far the nine-patch shadow reaches outside its plate.
    final readonly property int shadowMargin: 48

    // ── Width classes ───────────────────────────────────────────────────────
    /// The M3 window-size classes (m3.material.io/foundations/desktop/layout):
    /// compact < 600, medium 600–839, expanded 840–1199, large 1200–1599,
    /// extra-large ≥ 1600. `bpExpanded` is the inspector's existing 840 dp
    /// gate, which is exactly the medium → expanded boundary, so the panel
    /// rules and the classes cannot drift apart.
    final readonly property int bpMedium: 600
    final readonly property int bpExpanded: 840
    final readonly property int bpLarge: 1200
    final readonly property int bpExtraLarge: 1600

    /// The class a window width (dp) falls in: "compact", "medium",
    /// "expanded", "large" or "extra-large".
    function widthClass(w: real): string {
        if (w >= theme.bpExtraLarge)
            return "extra-large"
        if (w >= theme.bpLarge)
            return "large"
        if (w >= theme.bpExpanded)
            return "expanded"
        if (w >= theme.bpMedium)
            return "medium"
        return "compact"
    }

    /// The density preference as one multiplier: compact 0.875, comfortable 1,
    /// spacious 1.125. It scales the surfaces that are allowed to breathe —
    /// list rows, menu rows, sidebar rows, grid tile padding — and never a
    /// control height, because a pointer target below 24 dp is not a target.
    final readonly property real densityScale: ExplorerPrefs.density === "compact"
        ? 0.875 : (ExplorerPrefs.density === "spacious" ? 1.125 : 1)

    /// A row height at the current density, rounded to an even pixel so a row
    /// and the header above it can never differ by half a pixel.
    function densityRow(base: int): int {
        return Math.round(base * theme.densityScale / 2) * 2
    }

    // ── Colour helpers ──────────────────────────────────────────────────────
    /// Linear interpolation in sRGB. `t` is the weight of `a`.
    function mix(a: color, b: color, t: real): color {
        return Qt.rgba(a.r * t + b.r * (1 - t),
                       a.g * t + b.g * (1 - t),
                       a.b * t + b.b * (1 - t),
                       a.a * t + b.a * (1 - t))
    }

    function rgbToHsl(c: color): var {
        const r = c.r
        const g = c.g
        const b = c.b
        const max = Math.max(r, g, b)
        const min = Math.min(r, g, b)
        const lightness = (max + min) / 2
        const delta = max - min
        let hue = 0
        let saturation = 0
        if (delta > 0.00001) {
            saturation = lightness > 0.5
                ? delta / (2 - max - min) : delta / (max + min)
            if (max === r)
                hue = ((g - b) / delta + (g < b ? 6 : 0)) * 60
            else if (max === g)
                hue = ((b - r) / delta + 2) * 60
            else
                hue = ((r - g) / delta + 4) * 60
        }
        return { "h": hue, "s": saturation, "l": lightness, "a": c.a }
    }

    function hslColor(hue: real, saturation: real, lightness: real, alpha: real): color {
        const h = (((hue % 360) + 360) % 360) / 360
        const s = Math.max(0, Math.min(1, saturation))
        const l = Math.max(0, Math.min(1, lightness))
        const q = l < 0.5 ? l * (1 + s) : l + s - l * s
        const p = 2 * l - q
        function channel(t: real): real {
            let value = t
            if (value < 0)
                value += 1
            if (value > 1)
                value -= 1
            if (value < 1 / 6)
                return p + (q - p) * 6 * value
            if (value < 1 / 2)
                return q
            if (value < 2 / 3)
                return p + (q - p) * (2 / 3 - value) * 6
            return p
        }
        return Qt.rgba(channel(h + 1 / 3), channel(h), channel(h - 1 / 3), alpha)
    }

    function withLightness(c: color, lightness: real): color {
        const hsl = rgbToHsl(c)
        return hslColor(hsl.h, hsl.s, lightness, hsl.a)
    }

    function desaturate(c: color, factor: real): color {
        const hsl = rgbToHsl(c)
        return hslColor(hsl.h, hsl.s * factor, hsl.l, hsl.a)
    }

    function shiftHue(c: color, degrees: real): color {
        const hsl = rgbToHsl(c)
        return hslColor(hsl.h + degrees, hsl.s, hsl.l, hsl.a)
    }

    function linear(channel: real): real {
        return channel <= 0.03928
            ? channel / 12.92 : Math.pow((channel + 0.055) / 1.055, 2.4)
    }

    function luminance(c: color): real {
        return 0.2126 * linear(c.r) + 0.7152 * linear(c.g)
            + 0.0722 * linear(c.b)
    }

    function contrastRatio(a: color, b: color): real {
        const first = luminance(a)
        const second = luminance(b)
        return (Math.max(first, second) + 0.05)
            / (Math.min(first, second) + 0.05)
    }

    /// Picks an ink for `background` that clears 4.5:1. `preferred` is the
    /// role-correct choice; the fallback is the opposite pole.
    function readableInk(background: color, preferred: color): color {
        const candidate = preferred.a > 0
            ? preferred : (luminance(background) > 0.45 ? ink : "#ffffff")
        if (contrastRatio(background, candidate) >= 4.5)
            return candidate
        return luminance(background) > 0.45 ? "#101413" : "#ffffff"
    }
}
