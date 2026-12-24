pragma ComponentBehavior: Bound
import QtQuick

// The one dialog plate in the shell.
//
// The desktop dialog: a `surfaceContainerHigh` plate on the 32 % scrim, a
// 12 dp large corner, no stroke (tone and elevation separate it), a 17 px
// emphasized heading and a right-aligned button row at the bottom. It is
// centred in the window, the way a desktop app's modal sits, rather than
// pinned near the top. Dialogs used to lay this out by hand with drift in
// radius and foot height; this file owns the one definition, and a dialog
// supplies a body and a footer.
//
//     Dialog {
//         heading: qsTr("新建文件夹")
//         bodyHeight: 28
//         TextInput { width: parent.width; height: 28 }
//         footer: Component { Row { ... } }
//     }
//
// `content` lands in a body band inset 16 dp from the sides, 12 dp under the
// head and 12 dp above the footer; the caller sets `bodyHeight` because only
// it knows how tall its content is, and a measured height here would chase
// the panel it is measuring.
FocusScope {
    id: root

    property bool dark: true
    property string heading: ""
    property string subtitle: ""
    /// Height of whatever the caller puts in `content`.
    property int bodyHeight: 0
    /// §7.5: 440 for a simple dialog. A prompt narrows it, a properties sheet
    /// widens it.
    property int panelWidth: 440
    /// A destructive question does not dismiss on a stray click: "empty the
    /// bin" has to be answered, not clicked away.
    property bool closeOnScrim: true
    property bool customTabHandler: false
    property Component footer: null

    default property alias content: bodyArea.data

    signal cancelRequested()
    signal tabRequested(bool forward)
    signal returnPressed()

    visible: false
    z: 1002
    Accessible.ignored: true

    readonly property int footerHeight: footerLoader.implicitHeight

    /// Deliberately not named `open`/`close`: a dialog that extends this file
    /// declares its own `open(...)` with its own arguments, and `root.open()`
    /// would then call that override instead of this one.
    function show() {
        root.visible = true
        modalFrame.activateModal()
    }

    function dismiss() {
        root.visible = false
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.heading
        panelWidth: Math.min(root.panelWidth, root.width - 32)
        panelHeight: Math.min(
            head.height + 12 + root.bodyHeight + 12
                + (root.footerHeight > 0 ? root.footerHeight + 16 : 0),
            Math.max(160, root.height - 32))
        radius: Theme.radiusXl
        closeOnScrim: root.closeOnScrim
        animateIn: true
        customTabHandler: root.customTabHandler

        onScrimCanceled: root.cancelRequested()
        onEscapePressed: root.cancelRequested()
        onTabPressed: function (forward) { root.tabRequested(forward) }
        onReturnPressed: root.returnPressed()

        DialogHeader {
            id: head
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            title: root.heading
            subtitle: root.subtitle
            inset: 16
            onCloseRequested: root.cancelRequested()
        }

        Flickable {
            id: bodyFlick
            x: 16
            y: head.height + 12
            width: parent.width - 32
            height: Math.max(0, parent.height - head.height - 24
                - (root.footerHeight > 0 ? root.footerHeight + 16 : 0))
            contentWidth: width
            contentHeight: root.bodyHeight
            boundsBehavior: Flickable.StopAtBounds
            clip: true
            interactive: contentHeight > height

            Item {
                id: bodyArea
                width: bodyFlick.width
                height: root.bodyHeight
            }
        }

        ScrollBar {
            target: bodyFlick
            anchors.right: parent.right
            anchors.rightMargin: 4
            y: bodyFlick.y
        }

        Loader {
            id: footerLoader
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 16
            sourceComponent: root.footer
        }
    }
}
