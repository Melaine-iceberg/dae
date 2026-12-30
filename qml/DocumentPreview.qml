pragma ComponentBehavior: Bound
import QtQuick

// High-fidelity page-by-page document viewer shared by Inspector and QuickPreview.
//
// Renders PDFs and converted Office documents (DOCX/DOC, PPTX/PPT, XLSX/XLS,
// ODT/ODP/ODS, RTF) through the async `image://document/` provider at physical
// device pixels so text, vectors, charts, slide backgrounds and images stay crisp
// at every DPI and zoom level.
//
// Two view modes are built in:
// - Slide mode: single-page centered presentation stage with side step arrows,
//   optional thumbnail filmstrip in large modal view, and zoom/pan. Default for
//   presentations in QuickPreview.
// - Continuous mode: virtualized vertical scroll of all pages preserving each
//   page's real aspect ratio. Default for PDF, Word, Excel and the narrow pane.
Item {
    id: root

    property string pdfPath: ""
    property string documentKind: ""
    property int pageCount: 0
    property string pageSizesJson: "[]"
    property string revision: ""
    property bool dark: true
    property bool plate: false
    property color accent: Theme.accent
    property bool hasTextFallback: false
    property bool docLoading: false

    /// 1.0 fits the available width (or stage box in slide mode).
    property real zoom: 1.0
    property int currentPage: 0
    property bool slideMode: false

    signal requestTextMode()

    readonly property real dpr: Math.max(1, Screen.devicePixelRatio)
    readonly property color stageColor: Theme.surfaceDim
    readonly property color pageBorderColor: Theme.outlineVariant
    readonly property color pillColor: Theme.glassTint
    readonly property color inkColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color faintColor: Theme.inkTertiary
    readonly property bool isPresentation: root.documentKind === "slides"
    readonly property bool showFilmstrip: root.slideMode && root.plate && root.pageCount > 1 && root.height >= 400
    readonly property int filmstripHeight: root.showFilmstrip ? 68 : 0
    readonly property int bottomReserve: (root.pageCount > 0 ? 48 : 0) + root.filmstripHeight

    readonly property var pageSizes: {
        if (!root.pageSizesJson)
            return []
        try {
            const parsed = JSON.parse(root.pageSizesJson)
            return Array.isArray(parsed) ? parsed : []
        } catch (error) {
            return []
        }
    }

    /// Quantise requested pixel widths to 128 px steps so resizing never storms
    /// the renderer while keeping every page at or above physical screen pixels.
    function requestWidth(displayWidth: real): int {
        const physical = Math.ceil(Math.max(1, displayWidth) * root.dpr)
        const stepped = Math.ceil(physical / 128) * 128
        return Math.max(256, Math.min(4096, stepped))
    }

    function pageUrl(pageIndex: int, pixelWidth: int): string {
        if (root.pdfPath === "" || pageIndex < 0 || pageIndex >= root.pageCount)
            return ""
        return "image://document/" + encodeURIComponent(root.pdfPath)
            + "?page=" + pageIndex
            + "&w=" + pixelWidth
            + "&v=" + encodeURIComponent(root.revision)
    }

    function aspectOf(pageIndex: int): real {
        const list = root.pageSizes
        if (pageIndex >= 0 && pageIndex < list.length) {
            const entry = list[pageIndex]
            if (entry && entry.w > 0 && entry.h > 0)
                return entry.h / entry.w
        }
        return root.isPresentation ? (9.0 / 16.0) : (842.0 / 595.0)
    }

    function syncDefaultMode(): void {
        root.slideMode = root.plate && root.isPresentation
    }

    function resetForDocument(): void {
        root.currentPage = 0
        root.zoom = 1.0
        root.syncDefaultMode()
        if (pageList !== null) {
            pageList.contentX = 0
            pageList.contentY = 0
        }
        if (slideFlick !== null) {
            slideFlick.contentX = 0
            slideFlick.contentY = 0
        }
    }

    onPdfPathChanged: root.resetForDocument()
    onDocumentKindChanged: root.syncDefaultMode()
    onPlateChanged: root.syncDefaultMode()

    onCurrentPageChanged: {
        if (root.showFilmstrip && filmstrip.count > root.currentPage && root.currentPage >= 0)
            filmstrip.positionViewAtIndex(root.currentPage, ListView.Contain)
    }

    function goToPage(index: int): void {
        if (root.pageCount <= 0)
            return
        const clamped = Math.max(0, Math.min(root.pageCount - 1, index))
        root.currentPage = clamped
        if (!root.slideMode)
            pageList.positionViewAtIndex(clamped, ListView.Beginning)
        if (slideFlick !== null) {
            slideFlick.contentX = 0
            slideFlick.contentY = 0
        }
    }

    function stepPage(delta: int): void {
        root.goToPage(root.currentPage + delta)
    }

    function setZoom(next: real): void {
        const clamped = Math.max(0.5, Math.min(4.0, Math.round(next * 20) / 20))
        if (Math.abs(clamped - root.zoom) > 0.001)
            root.zoom = clamped
    }

    function zoomBy(delta: real): void {
        root.setZoom(root.zoom + delta)
    }

    function scrollBy(dy: real): void {
        if (root.slideMode) {
            if (Math.abs(dy) >= 500000) {
                root.goToPage(dy < 0 ? 0 : root.pageCount - 1)
                return
            }
            if (root.zoom > 1.01) {
                const maxY = Math.max(0, slideFlick.contentHeight - slideFlick.height)
                slideFlick.contentY = Math.max(0, Math.min(maxY, slideFlick.contentY + dy))
            } else if (Math.abs(dy) >= 120) {
                root.stepPage(dy > 0 ? 1 : -1)
            }
            return
        }
        const maxY = Math.max(0, pageList.contentHeight - pageList.height)
        pageList.contentY = Math.max(0, Math.min(maxY, pageList.contentY + dy))
    }

    function pageBy(direction: int): void {
        if (root.slideMode) {
            root.stepPage(direction > 0 ? 1 : -1)
            return
        }
        root.scrollBy(direction * Math.max(120, pageList.height * 0.85))
    }

    function updateVisiblePage(): void {
        if (root.slideMode || root.pageCount <= 0)
            return
        const midY = pageList.contentY + pageList.height * 0.35
        const idx = pageList.indexAt(pageList.contentX + 20, midY)
        if (idx >= 0 && idx < root.pageCount && idx !== root.currentPage)
            root.currentPage = idx
    }

    Rectangle {
        anchors.fill: parent
        color: root.stageColor
        radius: Theme.radiusMd
        clip: true

        // ── Continuous multi-page scroll view ────────────────────────────
        ListView {
            id: pageList
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.bottomMargin: root.bottomReserve
            visible: !root.slideMode && root.pageCount > 0
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            flickableDirection: root.zoom > 1.01
                ? Flickable.HorizontalAndVerticalFlick : Flickable.VerticalFlick
            topMargin: root.plate ? 16 : 10
            bottomMargin: root.plate ? 16 : 10
            spacing: root.plate ? 14 : 10
            cacheBuffer: 900
            model: root.pageCount

            readonly property real sidePad: root.plate ? 20 : 10
            readonly property real basePageWidth: Math.max(120, width - sidePad * 2)
            readonly property real pageDrawWidth: Math.round(basePageWidth * root.zoom)
            readonly property int reqWidth: root.requestWidth(pageDrawWidth)

            contentWidth: Math.max(width, pageDrawWidth + sidePad * 2)

            onContentYChanged: root.updateVisiblePage()
            onHeightChanged: root.updateVisiblePage()

            WheelHandler {
                acceptedModifiers: Qt.ControlModifier
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    const step = event.angleDelta.y > 0 ? 0.2 : -0.2
                    root.zoomBy(step)
                    event.accepted = true
                }
            }

            delegate: Item {
                id: pageRow
                required property int index
                readonly property real pageW: pageList.pageDrawWidth
                readonly property real pageH: Math.max(24, Math.round(pageW * root.aspectOf(pageRow.index)))

                width: Math.max(pageList.width, pageW + pageList.sidePad * 2)
                height: pageH

                Rectangle {
                    id: paper
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: pageRow.pageW
                    height: pageRow.pageH
                    color: Theme.white
                    border.width: 1
                    border.color: root.pageBorderColor
                    radius: 2
                    clip: true

                    Image {
                        id: pageImage
                        anchors.fill: parent
                        anchors.margins: 1
                        source: root.pageUrl(pageRow.index, pageList.reqWidth)
                        fillMode: Image.PreserveAspectFit
                        asynchronous: true
                        mipmap: false
                        smooth: true
                        cache: true
                        Accessible.role: Accessible.Graphic
                        Accessible.name: qsTr("第 %1 页").arg(pageRow.index + 1)
                    }

                    M3Loader {
                        id: pageLoader
                        property bool showDelayed: false
                        anchors.centerIn: parent
                        width: 40
                        height: 40
                        contained: true
                        visible: pageImage.status === Image.Loading && pageLoader.showDelayed
                        running: visible

                        Timer {
                            interval: 120
                            repeat: false
                            running: pageImage.status === Image.Loading
                            onTriggered: pageLoader.showDelayed = true
                        }
                        Connections {
                            target: pageImage
                            function onStatusChanged(): void {
                                if (pageImage.status !== Image.Loading)
                                    pageLoader.showDelayed = false
                            }
                        }
                    }

                    Text {
                        anchors.centerIn: parent
                        visible: pageImage.status === Image.Error
                        text: qsTr("无法渲染第 %1 页").arg(pageRow.index + 1)
                        color: Theme.readableInk(Theme.white, "transparent")
                        font.pixelSize: Theme.typeCaption
                    }

                    Rectangle {
                        visible: root.plate && root.pageCount > 1
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        anchors.margins: 8
                        radius: Theme.radiusXs
                        color: Qt.rgba(Theme.black.r, Theme.black.g, Theme.black.b, 0.65)
                        width: pageBadgeText.implicitWidth + 10
                        height: 18

                        Text {
                            id: pageBadgeText
                            anchors.centerIn: parent
                            text: (pageRow.index + 1) + " / " + root.pageCount
                            color: Theme.inkOnSolid
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            font.features: { "tnum": 1 }
                        }
                    }
                }
            }
        }

        ScrollBar {
            target: pageList
            visible: !root.slideMode && pageList.contentHeight > pageList.height + 1
            anchors.right: parent.right
            anchors.rightMargin: 2
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.bottomMargin: root.bottomReserve
        }

        // ── Presentation / single-page stage ─────────────────────────────
        Item {
            id: slideStage
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.bottomMargin: root.bottomReserve
            visible: root.slideMode && root.pageCount > 0
            clip: true

            readonly property real stagePad: root.plate ? 20 : 10
            readonly property real curAspect: root.aspectOf(root.currentPage)
            readonly property real availW: Math.max(80, width - stagePad * 2)
            readonly property real availH: Math.max(80, height - stagePad * 2)
            readonly property real fitW: (availW * curAspect <= availH) ? availW : (availH / curAspect)
            readonly property real fitH: fitW * curAspect
            readonly property real drawW: Math.round(fitW * root.zoom)
            readonly property real drawH: Math.round(fitH * root.zoom)
            readonly property int reqWidth: root.requestWidth(drawW)

            Flickable {
                id: slideFlick
                anchors.fill: parent
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                contentWidth: Math.max(width, slideStage.drawW + slideStage.stagePad * 2)
                contentHeight: Math.max(height, slideStage.drawH + slideStage.stagePad * 2)
                interactive: root.zoom > 1.01

                WheelHandler {
                    acceptedModifiers: Qt.ControlModifier
                    acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                    onWheel: function (event) {
                        const step = event.angleDelta.y > 0 ? 0.2 : -0.2
                        root.zoomBy(step)
                        event.accepted = true
                    }
                }

                Item {
                    width: slideFlick.contentWidth
                    height: slideFlick.contentHeight

                    Rectangle {
                        id: slideFrame
                        anchors.centerIn: parent
                        width: slideStage.drawW
                        height: slideStage.drawH
                        color: Theme.white
                        border.width: 1
                        border.color: root.pageBorderColor
                        radius: 2
                        clip: true

                        Image {
                            id: slideImage
                            anchors.fill: parent
                            source: root.slideMode ? root.pageUrl(root.currentPage, slideStage.reqWidth) : ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            retainWhileLoading: true
                            mipmap: false
                            smooth: true
                            cache: true
                            Accessible.role: Accessible.Graphic
                            Accessible.name: qsTr("第 %1 页，共 %2 页").arg(root.currentPage + 1).arg(root.pageCount)
                        }

                        M3Loader {
                            id: slideLoader
                            property bool showDelayed: false
                            anchors.centerIn: parent
                            width: 48
                            height: 48
                            contained: true
                            visible: slideImage.status === Image.Loading && slideLoader.showDelayed
                            running: visible

                            Timer {
                                interval: 120
                                repeat: false
                                running: slideImage.status === Image.Loading
                                onTriggered: slideLoader.showDelayed = true
                            }
                            Connections {
                                target: slideImage
                                function onStatusChanged(): void {
                                    if (slideImage.status !== Image.Loading)
                                        slideLoader.showDelayed = false
                                }
                            }
                        }

                        Text {
                            anchors.centerIn: parent
                            visible: slideImage.status === Image.Error
                            text: qsTr("无法渲染当前页")
                            color: Theme.readableInk(Theme.white, "transparent")
                            font.pixelSize: Theme.typeCaption
                        }
                    }
                }
            }

            // Left / right edge click zones to advance slides cleanly.
            Item {
                id: prevZone
                visible: root.pageCount > 1 && root.zoom <= 1.01
                anchors.left: parent.left
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: Math.min(84, Math.max(40, parent.width * 0.14))

                MouseArea {
                    id: prevZoneMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: root.currentPage > 0
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("上一页")
                    onClicked: root.stepPage(-1)
                }

                Rectangle {
                    anchors.left: parent.left
                    anchors.leftMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    width: 34
                    height: 34
                    radius: height / 2
                    color: root.pillColor
                    border.width: 1
                    border.color: Theme.glassEdge
                    opacity: prevZoneMouse.containsMouse && root.currentPage > 0 ? 1 : 0
                    visible: opacity > 0.01

                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation { duration: Theme.motionFast }
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: 16
                        height: 16
                        kind: "chevronLeft"
                        tint: root.inkColor
                    }
                }
            }

            Item {
                id: nextZone
                visible: root.pageCount > 1 && root.zoom <= 1.01
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                width: Math.min(84, Math.max(40, parent.width * 0.14))

                MouseArea {
                    id: nextZoneMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: root.currentPage < root.pageCount - 1
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("下一页")
                    onClicked: root.stepPage(1)
                }

                Rectangle {
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    width: 34
                    height: 34
                    radius: height / 2
                    color: root.pillColor
                    border.width: 1
                    border.color: Theme.glassEdge
                    opacity: nextZoneMouse.containsMouse && root.currentPage < root.pageCount - 1 ? 1 : 0
                    visible: opacity > 0.01

                    Behavior on opacity {
                        enabled: Theme.motion
                        NumberAnimation { duration: Theme.motionFast }
                    }

                    Glyph {
                        anchors.centerIn: parent
                        width: 16
                        height: 16
                        kind: "chevronRight"
                        tint: root.inkColor
                    }
                }
            }
        }

        // ── Optional slide thumbnail filmstrip (large presentation mode) ──
        Rectangle {
            id: filmstripBar
            visible: root.showFilmstrip
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 44
            height: 64
            color: Theme.surfaceContainer

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: Theme.ruleWidth(root.dpr)
                color: root.pageBorderColor
            }

            ListView {
                id: filmstrip
                anchors.fill: parent
                anchors.leftMargin: 12
                anchors.rightMargin: 12
                anchors.topMargin: 6
                anchors.bottomMargin: 6
                orientation: ListView.Horizontal
                spacing: 8
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                cacheBuffer: 400
                model: root.showFilmstrip ? root.pageCount : 0

                delegate: Item {
                    id: thumbItem
                    required property int index
                    readonly property real aspect: root.aspectOf(thumbItem.index)
                    readonly property real thumbH: filmstrip.height
                    readonly property real thumbW: Math.max(36, Math.min(104, Math.round(thumbH / Math.max(0.4, thumbItem.aspect))))
                    readonly property bool active: thumbItem.index === root.currentPage

                    width: thumbW
                    height: thumbH

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusXs
                        color: Theme.white
                        border.width: thumbItem.active ? 2 : 1
                        border.color: thumbItem.active ? root.accent : root.pageBorderColor
                        clip: true

                        Image {
                            anchors.fill: parent
                            anchors.margins: thumbItem.active ? 2 : 1
                            source: root.pageUrl(thumbItem.index, Math.min(320, Math.ceil(thumbItem.thumbW * root.dpr)))
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            smooth: true
                            mipmap: true
                            cache: true
                            Accessible.ignored: true
                        }

                        Rectangle {
                            anchors.right: parent.right
                            anchors.bottom: parent.bottom
                            anchors.margins: 2
                            radius: 2
                            color: thumbItem.active ? root.accent : Qt.rgba(Theme.black.r, Theme.black.g, Theme.black.b, 0.68)
                            width: Math.max(16, thumbNum.implicitWidth + 6)
                            height: 15

                            Text {
                                id: thumbNum
                                anchors.centerIn: parent
                                text: thumbItem.index + 1
                                color: thumbItem.active ? Theme.inkOnAccent : Theme.inkOnSolid
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.typeMicro
                                font.features: { "tnum": 1 }
                            }
                        }
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("跳转到第 %1 页").arg(thumbItem.index + 1)
                        onClicked: root.goToPage(thumbItem.index)
                    }
                }
            }
        }

        // ── Bottom toolbar pill (page stepper + zoom + view toggles) ─────
        Rectangle {
            id: toolbarPill
            visible: root.pageCount > 0
            anchors.horizontalCenter: parent.horizontalCenter
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 8
            height: 32
            width: Math.min(parent.width - 16, toolbarRow.implicitWidth + 10)
            radius: height / 2
            color: root.pillColor
            border.width: Theme.edgeWidth
            border.color: Theme.glassEdge

            Row {
                id: toolbarRow
                anchors.centerIn: parent
                spacing: 2

                M3Button {
                    visible: root.pageCount > 1
                    variant: "icon"
                    size: "sm"
                    glyph: "chevronLeft"
                    tip: qsTr("上一页 (PageUp)")
                    enabled: root.currentPage > 0
                    onClicked: root.stepPage(-1)
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: (root.currentPage + 1) + " / " + root.pageCount
                    color: root.mutedColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    horizontalAlignment: Text.AlignHCenter
                    width: Math.max(40, implicitWidth + 8)
                }

                M3Button {
                    visible: root.pageCount > 1
                    variant: "icon"
                    size: "sm"
                    glyph: "chevronRight"
                    tip: qsTr("下一页 (PageDown)")
                    enabled: root.currentPage < root.pageCount - 1
                    onClicked: root.stepPage(1)
                }

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    width: Theme.ruleWidth(root.dpr)
                    height: 14
                    color: Theme.hairline
                }

                M3Button {
                    variant: "icon"
                    size: "sm"
                    glyph: "zoomOut"
                    tip: qsTr("缩小")
                    enabled: root.zoom > 0.51
                    onClicked: root.zoomBy(-0.2)
                }

                Text {
                    id: zoomLabel
                    anchors.verticalCenter: parent.verticalCenter
                    text: Math.round(root.zoom * 100) + "%"
                    color: Math.abs(root.zoom - 1.0) > 0.01 ? root.inkColor : root.mutedColor
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                    horizontalAlignment: Text.AlignHCenter
                    width: 38

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("适应窗口")
                        onClicked: root.setZoom(1.0)
                    }
                }

                M3Button {
                    variant: "icon"
                    size: "sm"
                    glyph: "zoomIn"
                    tip: qsTr("放大")
                    enabled: root.zoom < 3.99
                    onClicked: root.zoomBy(0.2)
                }

                Rectangle {
                    visible: root.pageCount > 1
                    anchors.verticalCenter: parent.verticalCenter
                    width: Theme.ruleWidth(root.dpr)
                    height: 14
                    color: Theme.hairline
                }

                M3Button {
                    visible: root.pageCount > 1
                    variant: "icon"
                    size: "sm"
                    glyph: root.slideMode ? "list" : "image"
                    tip: root.slideMode ? qsTr("切换到连续滚动") : qsTr("切换到单页幻灯片")
                    onClicked: root.slideMode = !root.slideMode
                }

                M3Button {
                    visible: root.hasTextFallback
                    variant: "icon"
                    size: "sm"
                    glyph: "text"
                    tip: qsTr("查看提取的纯文本")
                    onClicked: root.requestTextMode()
                }
            }
        }
    }
}
