pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Drag-out and drop-in state, timers, and hit-testing extracted from `FileList.qml`.
Item {
    id: dragCtrl

    width: 0
    height: 0
    visible: false

    property FileList fileList: null
    property ListView listView: null

    property bool dragArmed: false
    property bool dragStarted: false
    property real dragStartX: 0
    property real dragStartY: 0
    property list<string> dragPaths: []
    property bool suppressClick: false

    property list<string> dropSourcePaths: []
    property string dropTargetPath: ""
    property string dropAction: ""
    property string springPath: ""

    property string dropBlockedReason: ""
    property int dropBlockedRow: -1
    property string dropBlockedPath: ""
    property real dropPointerX: 0
    property real dropPointerY: 0
    property bool dropBounce: false
    property real dropBouncePhase: 0
    readonly property real dropBounceOffset: dropBounce
        ? Math.sin(dropBouncePhase * Math.PI * 3) * 6 * (1 - dropBouncePhase) : 0

    Timer {
        id: springTimer
        interval: 600
        repeat: false
        onTriggered: {
            const path = dragCtrl.springPath
            dragCtrl.springPath = ""
            if (path !== "" && dragCtrl.fileList !== null)
                dragCtrl.fileList.requestNavigate(path)
        }
    }

    Timer {
        id: dropBounceTimer
        interval: 900
        repeat: false
        onTriggered: {
            dragCtrl.dropBounce = false
            dragCtrl.dropBlockedReason = ""
            dragCtrl.dropBlockedRow = -1
            dragCtrl.dropBlockedPath = ""
        }
    }

    NumberAnimation {
        id: dropBounceAnimation
        target: dragCtrl
        property: "dropBouncePhase"
        from: 0
        to: 1
        duration: Theme.motionPanel
        easing.type: Theme.motionEaseEffects
        running: false
    }

    function prepareDrag(index: int, selected: bool, mouse: var): void {
        dragCtrl.suppressClick = false
        dragCtrl.dragArmed = false
        dragCtrl.dragStarted = false
        dragCtrl.dragPaths = []

        if (dragCtrl.fileList === null || dragCtrl.fileList.model === null
                || dragCtrl.fileList.searchModel !== null || index < 0)
            return

        const path = dragCtrl.fileList.pathAtIndex(index)
        if (path === "")
            return

        if (!selected && (mouse.modifiers & (Qt.ControlModifier | Qt.ShiftModifier)) === 0)
            dragCtrl.fileList.handleClick(index, false, false)

        dragCtrl.dragPaths = selected ? dragCtrl.fileList.selectedPathList() : [path]
        dragCtrl.dragStartX = mouse.x
        dragCtrl.dragStartY = mouse.y
        dragCtrl.dragArmed = true
    }

    function continueDrag(mouse: var): void {
        if (!dragCtrl.dragArmed || dragCtrl.dragStarted)
            return
        if ((mouse.buttons & Qt.LeftButton) === 0) {
            dragCtrl.dragArmed = false
            return
        }
        const dx = mouse.x - dragCtrl.dragStartX
        const dy = mouse.y - dragCtrl.dragStartY
        if (Math.sqrt(dx * dx + dy * dy) < 6)
            return

        dragCtrl.dragArmed = false
        dragCtrl.dragStarted = true
        dragCtrl.suppressClick = true
        const paths = dragCtrl.dragPaths.slice(0)
        dragCtrl.dragPaths = []
        if (paths.length > 0)
            dragCtrl.startDrag(paths, dragCtrl.dragOutMode(mouse.modifiers))
    }

    function dragVerdictText(mode: string, count: int): string {
        const verb = mode === "copy" ? qsTranslate("FileList", "复制")
            : mode === "link" ? qsTranslate("FileList", "创建快捷方式") : qsTranslate("FileList", "移动")
        return qsTranslate("FileList", "%1 %2 项").arg(verb).arg(count)
    }

    function startDrag(paths: list<string>, mode: string): void {
        if (paths.length === 0 || dragCtrl.fileList === null)
            return
        if (dragCtrl.fileList.remote && mode === "any")
            mode = "copy"
        Workspace.startDragOut(paths, mode, String(Theme.accent), paths.length,
                              dragCtrl.dragVerdictText(mode, paths.length),
                              String(Theme.ink), String(Theme.canvas))
    }

    function dragOutMode(modifiers: int): string {
        const ctrl = (modifiers & Qt.ControlModifier) !== 0
        const shift = (modifiers & Qt.ShiftModifier) !== 0
        if ((modifiers & Qt.AltModifier) !== 0 || (ctrl && shift))
            return "link"
        if (ctrl)
            return "copy"
        if (shift)
            return "move"
        return "any"
    }

    function dropUrls(drag: var): list<string> {
        const urls = []
        for (let index = 0; index < drag.urls.length; index += 1)
            urls.push(String(drag.urls[index]))
        return urls
    }

    function dropActionName(action: int): string {
        if (action & Qt.LinkAction)
            return "link"
        if (action & Qt.MoveAction)
            return "move"
        if (action & Qt.CopyAction)
            return "copy"
        return "copy"
    }

    function qtAction(name: string): int {
        return name === "move" ? Qt.MoveAction
            : name === "link" ? Qt.LinkAction : Qt.CopyAction
    }

    function parentPath(path: string): string {
        const text = String(path).replace(/[\\/]+$/, "")
        const index = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"))
        if (index < 0)
            return ""
        let parent = text.substring(0, index)
        if (/^[a-zA-Z]:$/.test(parent))
            parent += text.charAt(index)
        return parent
    }

    function dropPathKey(path: string): string {
        let text = String(path)
        if (text === "")
            return ""
        if (Qt.platform.os === "windows") {
            text = text.replace(/\\/g, "/").toLowerCase()
            if (text.startsWith("//?/"))
                text = text.substring(4)
        }
        text = text.replace(/\/+$/, "")
        return text === "" ? "/" : text
    }

    function isInside(path: string, ancestor: string): bool {
        const childKey = dragCtrl.dropPathKey(path)
        const parentKey = dragCtrl.dropPathKey(ancestor)
        if (childKey === "" || parentKey === "" || childKey === parentKey)
            return false
        return parentKey === "/" ? childKey.startsWith("/")
            : childKey.startsWith(parentKey + "/")
    }

    function canDrop(paths: list<string>, destination: string, action: string): bool {
        if (paths.length === 0 || destination === "")
            return false
        const destinationKey = dragCtrl.dropPathKey(destination)
        let allHere = true
        for (let index = 0; index < paths.length; index += 1) {
            if (dragCtrl.dropPathKey(paths[index]) === destinationKey
                    || dragCtrl.isInside(destination, paths[index]))
                return false
            if (dragCtrl.dropPathKey(dragCtrl.parentPath(paths[index])) !== destinationKey)
                allHere = false
        }
        return action === "link" || !allHere
    }

    function dropTargetAt(x: real, y: real): string {
        if (dragCtrl.fileList === null || dragCtrl.fileList.model === null || dragCtrl.fileList.model.path === "")
            return ""
        if (dragCtrl.fileList.viewMode === "grid")
            return dragCtrl.fileList.gridView !== null
                ? dragCtrl.fileList.gridView.dropDirectoryAt(x, y) : dragCtrl.fileList.model.path
        if (dragCtrl.fileList.viewMode === "column")
            return dragCtrl.fileList.columnView !== null
                ? dragCtrl.fileList.columnView.dropDirectoryAt(x, y)
                : dragCtrl.fileList.model.path
        if (dragCtrl.listView === null)
            return dragCtrl.fileList.model.path
        const index = dragCtrl.listView.indexAt(x, dragCtrl.listView.contentY + y)
        if (index >= 0 && dragCtrl.fileList.model.isDirectoryAt(index))
            return dragCtrl.fileList.model.pathAt(index)
        return dragCtrl.fileList.model.path
    }

    function dropRowAt(x: real, y: real): int {
        if (dragCtrl.fileList === null || dragCtrl.fileList.model === null)
            return -1
        if (dragCtrl.fileList.viewMode === "grid")
            return dragCtrl.fileList.gridView !== null
                ? dragCtrl.fileList.gridView.indexAtPoint(x, y) : -1
        if (dragCtrl.fileList.viewMode === "column")
            return -1
        return dragCtrl.listView !== null
            ? dragCtrl.listView.indexAt(x, dragCtrl.listView.contentY + y) : -1
    }

    function dropBlockedText(target: string, action: string): string {
        if (dragCtrl.fileList !== null && dragCtrl.fileList.searchModel !== null)
            return qsTranslate("FileList", "搜索结果不支持拖放")
        if (dragCtrl.dropSourcePaths.length === 0)
            return qsTranslate("FileList", "无法识别拖入的项目")
        if (target === "")
            return qsTranslate("FileList", "这里没有可放置的文件夹")
        const targetKey = dragCtrl.dropPathKey(target)
        for (let index = 0; index < dragCtrl.dropSourcePaths.length; index += 1) {
            if (dragCtrl.dropPathKey(dragCtrl.dropSourcePaths[index]) === targetKey)
                return qsTranslate("FileList", "不能放到自身")
            if (dragCtrl.isInside(target, dragCtrl.dropSourcePaths[index]))
                return qsTranslate("FileList", "不能放到子文件夹中")
        }
        if (action !== "link") {
            let allHere = true
            for (let index = 0; index < dragCtrl.dropSourcePaths.length; index += 1) {
                if (dragCtrl.dropPathKey(dragCtrl.parentPath(dragCtrl.dropSourcePaths[index])) !== targetKey)
                    allHere = false
            }
            if (allHere)
                return qsTranslate("FileList", "已在该文件夹中")
        }
        return qsTranslate("FileList", "不能放在这里")
    }

    function updateDropTarget(drag: var): bool {
        dragCtrl.dropPointerX = drag.x
        dragCtrl.dropPointerY = drag.y
        if (dragCtrl.fileList !== null && dragCtrl.fileList.searchModel !== null) {
            dragCtrl.dropTargetPath = ""
            dragCtrl.dropAction = ""
            dragCtrl.dropBlockedReason = dragCtrl.dropBlockedText("", "")
            dragCtrl.dropBlockedRow = -1
            dragCtrl.dropBlockedPath = ""
            return false
        }
        const target = dragCtrl.dropTargetAt(drag.x, drag.y)
        const action = dragCtrl.dropActionName(drag.proposedAction)
        if (!dragCtrl.canDrop(dragCtrl.dropSourcePaths, target, action)) {
            dragCtrl.dropTargetPath = ""
            dragCtrl.dropAction = ""
            dragCtrl.springPath = ""
            springTimer.stop()
            dragCtrl.dropBlockedReason = dragCtrl.dropBlockedText(target, action)
            dragCtrl.dropBlockedRow = dragCtrl.dropRowAt(drag.x, drag.y)
            dragCtrl.dropBlockedPath = (dragCtrl.fileList.viewMode === "column"
                && dragCtrl.fileList.columnView !== null)
                ? dragCtrl.fileList.columnView.dropPathAt(drag.x, drag.y) : ""
            return false
        }
        dragCtrl.dropBlockedReason = ""
        dragCtrl.dropBlockedRow = -1
        dragCtrl.dropBlockedPath = ""
        dragCtrl.dropTargetPath = target
        dragCtrl.dropAction = action
        dragCtrl.armSpring(target)
        return true
    }

    function armSpring(target: string): void {
        if (dragCtrl.fileList === null || dragCtrl.fileList.model === null
                || dragCtrl.fileList.searchModel !== null
                || target === "" || target === dragCtrl.fileList.model.path) {
            dragCtrl.springPath = ""
            springTimer.stop()
            return
        }
        if (target !== dragCtrl.springPath) {
            dragCtrl.springPath = target
            springTimer.restart()
        }
    }

    function stopSpring(): void {
        springTimer.stop()
        dragCtrl.springPath = ""
    }

    function clearDrop(): void {
        springTimer.stop()
        dragCtrl.springPath = ""
        dragCtrl.dropSourcePaths = []
        dragCtrl.dropTargetPath = ""
        dragCtrl.dropAction = ""
        if (dragCtrl.dropBounce)
            return
        dragCtrl.dropBlockedReason = ""
        dragCtrl.dropBlockedRow = -1
        dragCtrl.dropBlockedPath = ""
    }

    function bounceDrop(): void {
        dragCtrl.dropBounce = true
        dragCtrl.dropBouncePhase = 0
        if (Theme.motion)
            dropBounceAnimation.restart()
        else
            dragCtrl.dropBouncePhase = 1
        dropBounceTimer.restart()
    }
}
