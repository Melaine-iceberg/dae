pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Reusable OS-level floating window with native behind-window blur (Acrylic
// + DWM rounded corners/shadow/1px border on Windows 11, ext-background-effect
// on Wayland, NSVisualEffectView vibrancy on macOS) and solid fallback when
// glass is disabled or unsupported.
Window {
    id: win

    property Window hostWindow: null
    property string token: Shell.newToken()
    property bool dismissOnHostInput: false
    property bool nonActivating: false
    property bool clickThrough: false
    property bool grabPopupOnWayland: false
    property bool darkTheme: true
    /// 0 = normal raised flyout/dialog tint; 1 = inverse dark surface (Toast).
    property int tone: 0
    property real cornerRadius: Theme.radiusLg
    property bool blurRequested: Theme.glassEnabled

    property bool attached: false
    property string attachedOwner: ""
    property bool attachedDismissFilter: false
    property bool nativeBlur: false
    property int chromeMode: 0
    property int outsideDismissButton: 1
    property bool waylandPlaced: false
    property string lastAnchorKey: ""

    /// `QWaylandWindow::WindowType` values and `Qt::Edges` /
    /// `xdg_positioner::constraint_adjustment` bitmasks shared by every popup
    /// surface (mirrors Chromium's `OwnedWindowAnchor`).
    readonly property int roleDefault: 0
    readonly property int roleToolTip: 1
    readonly property int roleMenu: 3
    readonly property int roleSubMenu: 4
    readonly property int edgeNone: 0
    readonly property int edgeTop: 1
    readonly property int edgeLeft: 2
    readonly property int edgeRight: 4
    readonly property int edgeBottom: 8
    readonly property int constraintSlideXY: 3
    readonly property int constraintSlideFlipAll: 15

    readonly property bool useNativePopup: Shell.popupUsesNativePopup()
    readonly property string hostToken: win.hostWindow !== null
        ? win.hostWindow.objectName : ""
    readonly property real effectiveDpr: (win.screen !== null
        && win.screen.devicePixelRatio > 0)
        ? win.screen.devicePixelRatio : Screen.devicePixelRatio

    readonly property color solidFallback: win.tone === 1
        ? Theme.inverseSurface : Theme.raised
    readonly property color glassVeil: win.tone === 1
        ? Qt.rgba(Theme.inverseSurface.r, Theme.inverseSurface.g,
                  Theme.inverseSurface.b, 0.85)
        : Theme.glassTint
    readonly property real plateRadius: win.chromeMode === 1 ? win.cornerRadius : 0
    /// Blur must follow the rounded plate; a rectangular region would show
    /// through the corner cut-outs.
    readonly property int popupBlurRadius: Math.round(win.plateRadius)
    readonly property int plateBorderWidth: win.chromeMode === 2 ? 0 : 1
    readonly property color plateBorderColor: win.chromeMode === 2
        ? "transparent"
        : (win.tone === 1
            ? (win.darkTheme ? Qt.rgba(0, 0, 0, 0.12) : Qt.rgba(1, 1, 1, 0.12))
            : Theme.overlayLine)
    readonly property color plateColor: win.nativeBlur
        ? (win.chromeMode === 2 ? "transparent" : win.glassVeil)
        : win.solidFallback

    objectName: token
    transientParent: win.hostWindow
    color: (!win.nativeBlur && win.chromeMode === 0) ? win.solidFallback : "transparent"
    flags: {
        if (win.clickThrough) {
            return win.useNativePopup
                ? (Qt.ToolTip | Qt.FramelessWindowHint)
                : (Qt.Tool | Qt.FramelessWindowHint | Qt.NoDropShadowWindowHint
                   | Qt.WindowDoesNotAcceptFocus | Qt.WindowTransparentForInput)
        }
        if (win.useNativePopup && win.grabPopupOnWayland)
            return Qt.Popup | Qt.FramelessWindowHint
        let resolved = Qt.Tool | Qt.FramelessWindowHint | Qt.NoDropShadowWindowHint
        if (win.nonActivating)
            resolved |= Qt.WindowDoesNotAcceptFocus
        return resolved
    }

    function ensureAttached(): void {
        const owner = win.hostToken
        if (win.attached && win.attachedOwner === owner
            && win.attachedDismissFilter === win.dismissOnHostInput) {
            return
        }
        if (Shell.attachOverlay(win.token, owner, win.dismissOnHostInput)) {
            win.attached = true
            win.attachedOwner = owner
            win.attachedDismissFilter = win.dismissOnHostInput
            win.chromeMode = Shell.popupChromeMode(win.token)
        }
    }

    function syncBackdrop(): void {
        if (!win.attached)
            win.ensureAttached()
        if (!win.attached)
            return
        win.nativeBlur = Shell.applyBackdropTone(
            win.token, win.blurRequested, win.darkTheme, win.tone)
        win.chromeMode = Shell.popupChromeMode(win.token)
    }

    function anchorBounds(localX: real, localY: real): var {
        const raw = Shell.popupAnchorBounds(win.hostToken, localX, localY)
        try {
            return JSON.parse(raw)
        } catch (err) {
            return {
                "gx": Math.round(localX),
                "gy": Math.round(localY),
                "sx": 0,
                "sy": 0,
                "sw": 1920,
                "sh": 1080
            }
        }
    }

    function placeAnchor(windowRole: int, anchorEdges: int, gravityEdges: int,
                         constraints: int, anchorX: real, anchorY: real,
                         anchorW: real, anchorH: real,
                         offsetX: real, offsetY: real,
                         fullW: real, fullH: real,
                         shadowMargin: int): bool {
        if (!win.useNativePopup)
            return false
        const key = windowRole + ":" + anchorEdges + ":" + gravityEdges + ":" + constraints
            + ":" + Math.round(anchorX) + ":" + Math.round(anchorY)
            + ":" + Math.round(anchorW) + ":" + Math.round(anchorH)
            + ":" + Math.round(offsetX) + ":" + Math.round(offsetY)
            + ":" + Math.round(fullW) + ":" + Math.round(fullH) + ":" + shadowMargin
        if (win.lastAnchorKey === key && win.waylandPlaced)
            return true
        if (Shell.setPopupAnchor(win.token, windowRole, anchorEdges, gravityEdges,
                                 constraints, anchorX, anchorY, anchorW, anchorH,
                                 offsetX, offsetY, fullW, fullH, shadowMargin)) {
            win.lastAnchorKey = key
            win.waylandPlaced = true
            return true
        }
        return false
    }

    function resetPlacement(): void {
        win.lastAnchorKey = ""
        win.waylandPlaced = false
    }

    onVisibleChanged: {
        if (visible) {
            win.ensureAttached()
            win.syncBackdrop()
        } else {
            win.lastAnchorKey = ""
            win.waylandPlaced = false
        }
    }
    onHostWindowChanged: {
        if (win.visible)
            win.syncBackdrop()
    }
    onBlurRequestedChanged: {
        if (win.visible || win.attached)
            win.syncBackdrop()
    }
    onDarkThemeChanged: {
        if (win.visible || win.attached)
            win.syncBackdrop()
    }
    onToneChanged: {
        if (win.visible || win.attached)
            win.syncBackdrop()
    }
}
