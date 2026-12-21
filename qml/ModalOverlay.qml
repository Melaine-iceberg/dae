pragma ComponentBehavior: Bound
import QtQuick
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
    property bool animateIn: false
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
            Qt.callLater(frame.activateModal)
        } else {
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
            && (frame.hostWindow === null || frame.hostWindow.visible)
        opacity: frame.modalOpacity

        width: Math.max(80, Math.round(frame.panelWidth))
        height: Math.max(48, Math.round(frame.panelHeight))

        readonly property real hostSpanW: frame.hostWindow !== null
            ? frame.hostWindow.width : width
        readonly property real hostSpanH: frame.hostWindow !== null
            ? frame.hostWindow.height : height

        x: Math.round(Math.max(frame.hostBounds.sx + 8,
                               Math.min(frame.hostBounds.gx + (hostSpanW - width) / 2,
                                        frame.hostBounds.sx + frame.hostBounds.sw - width - 8)))
        y: Math.round(Math.max(frame.hostBounds.sy + 8,
                               Math.min(frame.topRatio >= 0
                                            ? frame.hostBounds.gy + hostSpanH * frame.topRatio
                                            : frame.hostBounds.gy + (hostSpanH - height) / 2,
                                        frame.hostBounds.sy + frame.hostBounds.sh - height - 8)))

        onVisibleChanged: {
            if (useNativePopup && !visible && frame.active)
                frame.scrimCanceled()
        }

        onClosing: function (close) {
            if (!useNativePopup && frame.active) {
                close.accepted = false
                if (frame.closeOnScrim)
                    frame.scrimCanceled()
                else
                    frame.activateModal()
            }
        }

        FocusScope {
            id: modalScope
            anchors.fill: parent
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
