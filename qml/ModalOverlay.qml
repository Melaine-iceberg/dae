pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "DialogFocus.js" as DialogFocus

// Hosts a centered (or custom vertical offset) modal panel inside an owned
// OS-level BackdropWindow over a full-window Theme.scrim in the host window,
// replacing shader-based Glass/Shadow with native behind-window blur.
FocusScope {
    id: frame

    property bool active: false
    property bool dark: true
    property real panelWidth: 440
    property real panelHeight: 300
    /// Optional vertical anchor as a fraction of the host window's height
    /// (e.g. CommandPalette uses 0.15). Values < 0 center vertically.
    property real topRatio: -1
    property real radius: Theme.radiusXl
    property bool closeOnScrim: true
    property bool animateIn: true
    property bool customTabHandler: false
    property bool interceptKeys: true
    property string accessibleTitle: ""

    default property alias content: panelBody.data
    readonly property Item focusScope: modalScope
    readonly property Window overlayWindow: modalWindow
    // qmllint disable incompatible-type
    readonly property Window hostWindow: frame.Window.window
    // qmllint enable incompatible-type

    signal scrimCanceled()
    signal escapePressed()
    signal tabPressed(bool forward)
    signal returnPressed()
    signal keyPressed(var event)

    property real modalOpacity: 1
    property var hostBounds: ({
        "gx": 0,
        "gy": 0,
        "sx": 0,
        "sy": 0,
        "sw": 1920,
        "sh": 1080
    })

    NumberAnimation {
        id: fadeInAnim
        target: frame
        property: "modalOpacity"
        from: 0
        to: 1
        /// §B2: a dialog arrives in place, so the duration comes from how
        /// much of the window it covers.
        duration: Theme.motionFor(0, Math.max(frame.panelWidth, frame.panelHeight))
        easing.type: Easing.OutCubic
    }

    function updateBounds(): void {
        frame.hostBounds = modalWindow.anchorBounds(0, 0)
        if (modalWindow.useNativePopup && frame.active && modalWindow.waylandPlaced)
            frame.updatePlacement()
    }

    function updatePlacement(): void {
        if (!modalWindow.useNativePopup || frame.hostWindow === null)
            return
        const hostW = Math.max(1, frame.hostWindow.width)
        const hostH = Math.max(1, frame.hostWindow.height)
        const topAnchored = frame.topRatio >= 0
        const edge = topAnchored ? modalWindow.edgeBottom : modalWindow.edgeNone
        modalWindow.placeAnchor(
            modalWindow.roleDefault,
            edge,
            edge,
            modalWindow.constraintSlideXY,
            0,
            topAnchored ? Math.max(0, hostH * frame.topRatio) : 0,
            hostW,
            topAnchored ? 1 : hostH,
            0,
            0,
            modalWindow.targetWidth,
            modalWindow.targetHeight,
            0)
    }

    function syncSizeAndPlacement(): void {
        if (modalWindow.useNativePopup) {
            frame.updatePlacement()
        } else {
            modalWindow.width = modalWindow.targetWidth
            modalWindow.height = modalWindow.targetHeight
        }
    }

    function activateModal(): void {
        if (!frame.active)
            return
        modalWindow.raise()
        modalWindow.requestActivate()
        if (!DialogFocus.isInside(modalScope, modalWindow.activeFocusItem))
            modalScope.forceActiveFocus()
    }

    onActiveChanged: {
        if (active) {
            frame.updateBounds()
            if (frame.animateIn && Theme.motion) {
                frame.modalOpacity = 0
                fadeInAnim.restart()
            } else {
                fadeInAnim.stop()
                frame.modalOpacity = 1
            }
            modalWindow.ensureAttached()
            modalWindow.syncBackdrop()
            frame.syncSizeAndPlacement()
            Qt.callLater(frame.activateModal)
        } else {
            modalWindow.resetPlacement()
            fadeInAnim.stop()
            frame.modalOpacity = 1
        }
    }

    Connections {
        target: frame.hostWindow
        function onXChanged(): void { if (frame.active) frame.updateBounds() }
        function onYChanged(): void { if (frame.active) frame.updateBounds() }
        function onWidthChanged(): void { if (frame.active) frame.updateBounds() }
        function onHeightChanged(): void { if (frame.active) frame.updateBounds() }
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.scrim
        visible: frame.active
        Accessible.ignored: !visible

        MouseArea {
            Accessible.ignored: true
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onClicked: {
                if (frame.closeOnScrim)
                    frame.scrimCanceled()
                else
                    frame.activateModal()
            }
            onWheel: function (wheel) { wheel.accepted = true }
        }
    }

    BackdropWindow {
        id: modalWindow

        hostWindow: frame.hostWindow
        darkTheme: frame.dark
        cornerRadius: frame.radius
        grabPopupOnWayland: true
        dismissOnHostInput: false
        visible: frame.active
            && (!useNativePopup || modalWindow.waylandPlaced)
            && (frame.hostWindow === null || frame.hostWindow.visible)
        opacity: useNativePopup ? 1 : frame.modalOpacity

        readonly property int targetWidth: Math.max(80, Math.round(frame.panelWidth))
        readonly property int targetHeight: Math.max(48, Math.round(frame.panelHeight))

        width: 440
        height: 300

        onTargetWidthChanged: if (frame.active) Qt.callLater(frame.syncSizeAndPlacement)
        onTargetHeightChanged: if (frame.active) Qt.callLater(frame.syncSizeAndPlacement)

        readonly property real hostSpanW: frame.hostWindow !== null
            ? frame.hostWindow.width : width
        readonly property real hostSpanH: frame.hostWindow !== null
            ? frame.hostWindow.height : height

        x: useNativePopup ? 0 : Math.round(Math.max(frame.hostBounds.sx + 8,
                               Math.min(frame.hostBounds.gx + (hostSpanW - width) / 2,
                                        frame.hostBounds.sx + frame.hostBounds.sw - width - 8)))
        y: useNativePopup ? 0 : Math.round(Math.max(frame.hostBounds.sy + 8,
                               Math.min(frame.topRatio >= 0
                                            ? frame.hostBounds.gy + hostSpanH * frame.topRatio
                                            : frame.hostBounds.gy + (hostSpanH - height) / 2,
                                        frame.hostBounds.sy + frame.hostBounds.sh - height - 8)))

        onVisibleChanged: {
            if (useNativePopup && !visible && frame.active)
                frame.scrimCanceled()
        }

        onClosing: function (close) {
            close.accepted = false
            if (frame.active) {
                if (frame.closeOnScrim)
                    frame.scrimCanceled()
                else
                    frame.activateModal()
            }
        }

        FocusScope {
            id: modalScope
            anchors.fill: parent
            opacity: modalWindow.useNativePopup ? frame.modalOpacity : 1
            focus: true
            Accessible.role: Accessible.Dialog
            Accessible.name: frame.accessibleTitle !== ""
                ? frame.accessibleTitle : frame.Accessible.name
            Accessible.ignored: !frame.active

            Keys.onEscapePressed: function (event) {
                if (!frame.interceptKeys)
                    return
                frame.escapePressed()
                event.accepted = true
            }
            Keys.onTabPressed: function (event) {
                if (!frame.interceptKeys)
                    return
                if (frame.customTabHandler) {
                    frame.tabPressed(true)
                    event.accepted = true
                } else {
                    event.accepted = DialogFocus.cycle(modalScope, true)
                }
            }
            Keys.onBacktabPressed: function (event) {
                if (!frame.interceptKeys)
                    return
                if (frame.customTabHandler) {
                    frame.tabPressed(false)
                    event.accepted = true
                } else {
                    event.accepted = DialogFocus.cycle(modalScope, false)
                }
            }
            Keys.onReturnPressed: function (event) {
                if (!frame.interceptKeys)
                    return
                frame.returnPressed()
            }
            Keys.onEnterPressed: function (event) {
                if (!frame.interceptKeys)
                    return
                frame.returnPressed()
            }
            Keys.onPressed: function (event) {
                if (!frame.interceptKeys)
                    return
                frame.keyPressed(event)
            }

            Rectangle {
                id: panelPlate
                anchors.fill: parent
                radius: modalWindow.plateRadius
                color: modalWindow.plateColor
                border.width: modalWindow.plateBorderWidth
                border.color: modalWindow.plateBorderColor

                Item {
                    id: panelBody
                    anchors.fill: parent
                }
            }
        }
    }
}
