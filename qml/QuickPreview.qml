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
    property list<string> neighbors: []
    property int itemIndex: -1
    property int itemCount: 0
    property bool dark: true
    property color accent: Theme.accent

    signal openRequested(string path, bool isDir)
    signal stepRequested(int delta)

    /// The plate and the Inspector behind it are built on the first open and
    /// kept afterwards: a preview nobody has asked for costs no resident tree.
    property bool plateLoaded: false

    visible: false
    z: 1004
    Accessible.ignored: true

    readonly property bool open: visible
    readonly property bool canStepPrev: root.itemCount > 1 && root.itemIndex > 0
    readonly property bool canStepNext: root.itemCount > 1 && root.itemIndex < root.itemCount - 1

    /// The property `open` is the state; this is the verb.
    function show(next, index, count, neighborPaths) {
        root.paths = next && next.length > 0 ? next : []
        if (root.paths.length === 0)
            return
        root.itemIndex = index !== undefined ? index : -1
        root.itemCount = count !== undefined ? count : 0
        root.neighbors = neighborPaths !== undefined && neighborPaths !== null
            ? neighborPaths : []
        root.plateLoaded = true
        root.visible = true
        modalFrame.activateModal()
        if (plateLoader.item !== null) {
            // qmllint disable missing-property
            plateLoader.item.takeFocus()
            // qmllint enable missing-property
        }
    }

    function close(): void {
        root.visible = false
        root.paths = []
        root.neighbors = []
        root.itemIndex = -1
        root.itemCount = 0
    }

    function step(delta: int): void {
        if (root.itemCount <= 1)
            return
        if (delta < 0 && !root.canStepPrev)
            return
        if (delta > 0 && !root.canStepNext)
            return
        root.stepRequested(delta)
    }

    onVisibleChanged: if (visible)
        root.plateLoaded = true

    function scrollPreview(distance: real): void {
        if (plateLoader.item !== null) {
            // qmllint disable missing-property
            plateLoader.item.scrollBy(distance)
            // qmllint enable missing-property
        }
    }

    function pagePreview(direction: int): void {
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
        panelWidth: Math.min(1360, Math.max(420, root.width - 72))
        panelHeight: Math.min(980, Math.max(360, root.height - 64))
        radius: Theme.radiusXl
        animateIn: true

        onScrimCanceled: root.close()
        onEscapePressed: {
            // qmllint disable missing-property
            if (plateLoader.item !== null && plateLoader.item.editingText) {
                plateLoader.item.cancelEditing()
                return
            }
            // qmllint enable missing-property
            root.close()
        }
        onKeyPressed: function (event) {
            // qmllint disable missing-property
            if (plateLoader.item !== null && plateLoader.item.editingText)
                return
            // qmllint enable missing-property
            if (event.key === Qt.Key_Up) {
                root.scrollPreview(-40)
                event.accepted = true
            } else if (event.key === Qt.Key_Down) {
                root.scrollPreview(40)
                event.accepted = true
            } else if (event.key === Qt.Key_Left) {
                root.step(-1)
                event.accepted = true
            } else if (event.key === Qt.Key_Right) {
                root.step(1)
                event.accepted = true
            } else if (event.key === Qt.Key_Space) {
                root.close()
                event.accepted = true
            } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
                if (root.paths.length === 1) {
                    const target = String(root.paths[0])
                    root.close()
                    root.openRequested(target, false)
                }
                event.accepted = true
            } else if (event.key === Qt.Key_Home) {
                root.scrollPreview(-1000000)
                event.accepted = true
            } else if (event.key === Qt.Key_End) {
                root.scrollPreview(1000000)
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

                    readonly property bool editingText: panelContent.editingText
                    function cancelEditing(): void {
                        panelContent.cancelEdit()
                    }
                    function takeFocus(): void {
                        previewContainer.forceActiveFocus()
                    }

                    function scrollBy(distance: real): void {
                        panelContent.scrollBy(distance)
                    }

                    function pageBy(direction: int): void {
                        panelContent.pageBy(direction)
                    }

                    Inspector {
                        id: panelContent
                        anchors.fill: parent
                        anchors.margins: 1
                        anchors.bottomMargin: root.itemCount > 1 ? 56 : 1
                        paths: root.paths
                        neighbors: root.neighbors
                        dark: root.dark
                        accent: root.accent
                        plate: true
                        occluded: !root.visible
                        wellHeight: 260
                        onCloseRequested: root.close()
                        onEscapePressed: root.close()
                        onSpacePressed: root.close()
                        onOpenRequested: function (path, isDir) {
                            root.close()
                            root.openRequested(path, isDir)
                        }
                    }

                    // Floating sibling stepper pill (‹  3 / 24  ›  ·  打开)
                    Rectangle {
                        id: stepperPill
                        visible: root.itemCount > 1
                        anchors.horizontalCenter: parent.horizontalCenter
                        anchors.bottom: parent.bottom
                        anchors.bottomMargin: 12
                        height: 40
                        width: stepperRow.implicitWidth + 12
                        radius: height / 2
                        color: Theme.surfaceContainerHigh
                        border.width: Theme.edgeWidth
                        border.color: Theme.glassEdge

                        Row {
                            id: stepperRow
                            anchors.centerIn: parent
                            spacing: 6

                            M3Button {
                                variant: "icon"
                                size: "md"
                                glyph: "chevronLeft"
                                tip: qsTr("上一项 (←)")
                                enabled: root.canStepPrev
                                onClicked: root.step(-1)
                            }

                            Text {
                                anchors.verticalCenter: parent.verticalCenter
                                text: root.itemIndex >= 0
                                    ? qsTr("%1 / %2").arg(root.itemIndex + 1).arg(root.itemCount)
                                    : ""
                                color: Theme.inkSecondary
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeCaption
                                font.features: { "tnum": 1 }
                                horizontalAlignment: Text.AlignHCenter
                                width: Math.max(52, implicitWidth + 8)
                            }

                            M3Button {
                                variant: "icon"
                                size: "md"
                                glyph: "chevronRight"
                                tip: qsTr("下一项 (→)")
                                enabled: root.canStepNext
                                onClicked: root.step(1)
                            }

                            Rectangle {
                                anchors.verticalCenter: parent.verticalCenter
                                width: Theme.ruleWidth(Screen.devicePixelRatio)
                                height: 16
                                color: Theme.hairline
                            }

                            M3Button {
                                variant: "tonal"
                                size: "md"
                                label: qsTr("打开")
                                onClicked: {
                                    if (root.paths.length === 1) {
                                        const target = String(root.paths[0])
                                        root.close()
                                        root.openRequested(target, false)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
