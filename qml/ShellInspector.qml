pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Lazy right-hand inspector host extracted from `ShellWindow.qml`.
Item {
    id: inspector

    property bool wanted: false
    property real maxWidth: 400
    property bool dark: true
    property color accent: Theme.accent
    property bool inTrash: false
    property bool occluded: false
    property DirectoryListModel listing: null
    property int trashCount: 0

    signal closeRequested()
    signal openRequested(string path, bool isDir)
    signal propertiesRequested(string path)

    readonly property int targetWidth: Math.min(ExplorerPrefs.previewWidth,
        Math.max(260, inspector.maxWidth))
    /// §B2: like the sidebar, the pane's show and hide travel its
    /// own width; the drag handle never touches this factor.
    property real reveal: inspector.wanted ? 1 : 0
    /// Space reserved in the main row. Only claimed once the slide-in finishes
    /// (and released immediately on close) so the file grid keeps one steady
    /// width across every animation frame instead of reflowing every tick.
    readonly property int reservedWidth: (inspector.wanted && inspector.reveal >= 1)
        ? inspector.targetWidth : 0
    width: Math.round(inspector.targetWidth * inspector.reveal)
    height: parent.height
    visible: width > 0
    clip: width < inspector.targetWidth

    Behavior on reveal {
        enabled: Theme.motion
        NumberAnimation {
            duration: Theme.motionFor(inspector.targetWidth,
                                      inspector.targetWidth)
            easing.type: Easing.OutCubic
        }
    }

    property bool onceShown: false
    property list<string> pendingPaths: []
    property string pendingBreakdown: ""
    property list<string> pendingNeighbors: []
    property var pendingTrash: null
    /// What the shell reads to ask what the pane is showing.
    readonly property list<string> paths: pendingPaths

    onVisibleChanged: if (visible)
        onceShown = true
    Component.onCompleted: if (visible)
        onceShown = true

    function samePathList(left: var, right: var): bool {
        if (left.length !== right.length)
            return false
        for (let index = 0; index < left.length; index += 1) {
            if (String(left[index]) !== String(right[index]))
                return false
        }
        return true
    }

    function showPaths(next, breakdownJson, neighborPaths) {
        const nextPaths = next || []
        const nextBreakdown = breakdownJson !== undefined ? breakdownJson : ""
        const nextNeighbors = neighborPaths || []
        if (inspector.pendingTrash === null
                && samePathList(inspector.pendingPaths, nextPaths)
                && inspector.pendingBreakdown === nextBreakdown
                && samePathList(inspector.pendingNeighbors, nextNeighbors))
            return
        inspector.pendingPaths = nextPaths.slice()
        inspector.pendingBreakdown = nextBreakdown
        inspector.pendingNeighbors = nextNeighbors.slice()
        inspector.pendingTrash = null
        if (loader.item !== null) {
            // qmllint disable missing-property
            loader.item.showPaths(inspector.pendingPaths,
                                  inspector.pendingBreakdown,
                                  inspector.pendingNeighbors)
            // qmllint enable missing-property
        }
    }

    function showTrash(item: var): void {
        inspector.pendingPaths = []
        inspector.pendingBreakdown = ""
        inspector.pendingNeighbors = []
        inspector.pendingTrash =
            item && item.name !== undefined && item.name !== "" ? item : null
        if (loader.item !== null) {
            // qmllint disable missing-property
            loader.item.showTrash(inspector.pendingTrash)
            // qmllint enable missing-property
        }
    }

    function takeFocus(): void {
        if (loader.item !== null) {
            // qmllint disable missing-property
            loader.item.takeFocus()
            // qmllint enable missing-property
        }
    }

    Loader {
        id: loader

        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.left: parent.left
        width: inspector.targetWidth
        active: inspector.onceShown
        sourceComponent: Component {
            Inspector {
                anchors.fill: parent
                dark: inspector.dark
                accent: inspector.accent
                inTrash: inspector.inTrash
                occluded: inspector.occluded
                listing: inspector.listing
                trashCount: inspector.trashCount

                onCloseRequested: inspector.closeRequested()
                onOpenRequested: function (path, isDir) {
                    inspector.openRequested(path, isDir)
                }
                onPropertiesRequested: function (path) {
                    inspector.propertiesRequested(path)
                }
            }
        }

        onLoaded: {
            // qmllint disable missing-property
            if (inspector.pendingTrash !== null)
                item.showTrash(inspector.pendingTrash)
            else
                item.showPaths(inspector.pendingPaths,
                               inspector.pendingBreakdown,
                               inspector.pendingNeighbors)
            // qmllint enable missing-property
        }
    }
}
