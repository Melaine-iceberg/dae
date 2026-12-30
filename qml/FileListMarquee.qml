pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Rubber-band selection overlay over the detail list extracted from `FileList.qml`.
MouseArea {
    id: listMarquee

    property FileList fileList: null
    property ListView listView: null

    Accessible.ignored: true
    anchors.fill: parent
    z: 20
    acceptedButtons: Qt.LeftButton
    visible: listMarquee.fileList !== null && listMarquee.fileList.viewMode === "list"
    preventStealing: true
    clip: true

    property bool active: false
    property real startX: 0
    property real startY: 0
    property real startContentY: 0
    property real pointerX: 0
    property real pointerY: 0
    property bool keptBase: false
    property int appliedFirstRow: -2
    property int appliedLastRow: -2
    property bool appliedInBand: false

    Timer {
        interval: 16
        repeat: true
        running: listMarquee.active
        onTriggered: {
            if (listMarquee.listView === null)
                return
            const margin = 28
            if (listMarquee.pointerY < margin)
                listMarquee.listView.contentY = Math.max(0, listMarquee.listView.contentY - 12)
            else if (listMarquee.pointerY > listMarquee.listView.height - margin)
                listMarquee.listView.contentY = Math.max(0, Math.min(
                    listMarquee.listView.contentHeight - listMarquee.listView.height,
                    listMarquee.listView.contentY + 12))
            else
                return
            listMarquee.apply()
        }
    }

    function apply() {
        if (!active || listMarquee.fileList === null || listMarquee.fileList.model === null
                || listMarquee.listView === null)
            return
        const left = Math.min(startX, pointerX)
        const right = Math.max(startX, pointerX)
        const inBand = right > 0 && left < listMarquee.fileList.tableWidth
        let firstRow = -1
        let lastRow = -1
        if (inBand) {
            const currentContent = listMarquee.listView.contentY + pointerY
            const top = Math.min(startContentY, currentContent)
            const bottom = Math.max(startContentY, currentContent)
            firstRow = listMarquee.listView.indexAt(4, top + 2)
            if (firstRow < 0)
                firstRow = listMarquee.listView.indexAt(4, top + listMarquee.fileList.headerHeight + 2)
            lastRow = listMarquee.listView.indexAt(4, bottom - 2)
            if (lastRow < 0)
                lastRow = listMarquee.listView.indexAt(4, bottom - listMarquee.fileList.rowHeight)
            if (firstRow < 0)
                firstRow = 0
            if (lastRow < 0)
                lastRow = listMarquee.fileList.model.loaded - 1
            firstRow = Math.max(0, firstRow)
            lastRow = Math.min(listMarquee.fileList.model.loaded - 1, lastRow)
        }
        if (inBand === appliedInBand && firstRow === appliedFirstRow
                && lastRow === appliedLastRow)
            return
        appliedInBand = inBand
        appliedFirstRow = firstRow
        appliedLastRow = lastRow

        if (inBand && lastRow >= firstRow)
            listMarquee.fileList.model.marqueeCells(firstRow, 0, lastRow, 0, 1)
        else
            listMarquee.fileList.model.marqueeCells(-1, -1, -1, -1, 1)
        listMarquee.fileList.selectionChanged()
    }

    onPressed: function (mouse) {
        if (listMarquee.fileList === null || listMarquee.listView === null
                || listMarquee.fileList.model === null || listMarquee.fileList.searchModel !== null) {
            mouse.accepted = false
            return
        }
        const index = listMarquee.listView.indexAt(mouse.x, listMarquee.listView.contentY + mouse.y)
        if (index >= 0) {
            mouse.accepted = false
            return
        }
        listMarquee.fileList.keyboardCursor = false
        listMarquee.listView.forceActiveFocus()
        keptBase = (mouse.modifiers & Qt.ControlModifier) !== 0
        listMarquee.fileList.model.beginMarquee(keptBase)
        startX = mouse.x
        startY = mouse.y
        startContentY = listMarquee.listView.contentY + mouse.y
        pointerX = mouse.x
        pointerY = mouse.y
        active = true
        appliedInBand = false
        appliedFirstRow = -2
        appliedLastRow = -2
        if (!keptBase)
            listMarquee.fileList.selectionChanged()
        mouse.accepted = true
    }

    onPositionChanged: function (mouse) {
        if (!active)
            return
        pointerX = mouse.x
        pointerY = mouse.y
        apply()
    }

    onReleased: {
        if (!active || listMarquee.fileList === null || listMarquee.listView === null)
            return
        const width = Math.abs(pointerX - startX)
        const height = Math.abs(listMarquee.listView.contentY + pointerY - startContentY)
        active = false
        listMarquee.fileList.model.endMarquee()
        if (width < 4 && height < 4 && !keptBase) {
            listMarquee.fileList.clearSelection()
            listMarquee.fileList.selectionChanged()
        }
    }

    onCanceled: {
        active = false
        if (listMarquee.fileList !== null && listMarquee.fileList.model !== null)
            listMarquee.fileList.model.endMarquee()
    }

    Rectangle {
        visible: listMarquee.active && listMarquee.listView !== null
        x: Math.min(listMarquee.startX, listMarquee.pointerX)
        y: listMarquee.listView !== null
            ? Math.max(0, Math.min(listMarquee.startContentY,
                listMarquee.listView.contentY + listMarquee.pointerY) - listMarquee.listView.contentY)
            : 0
        width: Math.abs(listMarquee.pointerX - listMarquee.startX)
        height: listMarquee.listView !== null
            ? Math.max(0, Math.abs(listMarquee.listView.contentY + listMarquee.pointerY
                - listMarquee.startContentY))
            : 0
        color: Theme.accentSoft
        border.width: 1
        border.color: Theme.accent
        radius: Theme.radiusSm
    }
}
