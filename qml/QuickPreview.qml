pragma ComponentBehavior: Bound
import QtQuick

// Space, without giving up the listing.
//
// The docked inspector is a fourth column: opening it reflows the window.
// This overlay is the other gesture — the one Files trains — a sheet floating
// in a native OS-blurred window over the content that closes on Escape or an
// outside click and leaves the selection exactly where it was. It reuses
// `Inspector` rather than a second reader, so a file that previews in the pane
// previews here with the same limits (text peeks; thumbnails are local-only).
Item {
    id: root

    property var paths: []
    property bool dark: true
    property color accent: Theme.accent

    signal openRequested(string path, bool isDir)

    /// The plate and the Inspector behind it are built on the first open and
    /// kept afterwards: a preview nobody has asked for costs no resident tree.
    property bool plateLoaded: false

    visible: false
    z: 1004
    Accessible.ignored: true

    readonly property bool open: visible

    /// The property `open` is the state; this is the verb.
    function show(next) {
        root.paths = next && next.length > 0 ? next : []
        if (root.paths.length === 0)
            return
        root.plateLoaded = true
        root.visible = true
        modalFrame.activateModal()
        if (plateLoader.item !== null) {
            // qmllint disable missing-property
            plateLoader.item.takeFocus()
            // qmllint enable missing-property
        }
    }

    function close() {
        root.visible = false
        root.paths = []
    }

    onVisibleChanged: if (visible)
        root.plateLoaded = true

    function scrollPreview(distance) {
        if (plateLoader.item !== null) {
            // qmllint disable missing-property
            plateLoader.item.scrollBy(distance)
            // qmllint enable missing-property
        }
    }

    function pagePreview(direction) {
        if (plateLoader.item !== null) {
            // qmllint disable missing-property
            plateLoader.item.pageBy(direction)
            // qmllint enable missing-property
        }
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: qsTr("快速预览")
        panelWidth: Math.min(1120, Math.max(360, root.width - 96))
        panelHeight: Math.min(920, Math.max(320, root.height - 96))
        radius: Theme.radiusXl
        animateIn: true

        onScrimCanceled: root.close()
        onEscapePressed: root.close()
        onKeyPressed: function (event) {
            if (event.key === Qt.Key_Up) {
                root.scrollPreview(-40)
                event.accepted = true
            } else if (event.key === Qt.Key_Down) {
                root.scrollPreview(40)
                event.accepted = true
            } else if (event.key === Qt.Key_Left || event.key === Qt.Key_Right
                       || event.key === Qt.Key_Space) {
                root.close()
                event.accepted = true
            } else if (event.key === Qt.Key_PageUp) {
                root.pagePreview(-1)
                event.accepted = true
            } else if (event.key === Qt.Key_PageDown) {
                root.pagePreview(1)
                event.accepted = true
            }
        }

        Loader {
            id: plateLoader

            anchors.fill: parent
            active: root.plateLoaded
            sourceComponent: Component {
                FocusScope {
                    id: previewContainer
                    anchors.fill: parent
                    focus: true

                    function takeFocus() {
                        previewContainer.forceActiveFocus()
                    }

                    function scrollBy(distance) {
                        panelContent.scrollBy(distance)
                    }

                    function pageBy(direction) {
                        panelContent.scrollBy(direction * panelContent.height * 0.8)
                    }

                    Inspector {
                        id: panelContent
                        anchors.fill: parent
                        anchors.margins: 1
                        paths: root.paths
                        dark: root.dark
                        accent: root.accent
                        plate: true
                        wellHeight: 260
                        onCloseRequested: root.close()
                        onOpenRequested: function (path, isDir) {
                            root.close()
                            root.openRequested(path, isDir)
                        }
                    }
                }
            }
        }
    }
}
