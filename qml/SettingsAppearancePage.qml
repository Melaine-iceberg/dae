pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Dialogs
import QtQuick.Shapes
import dae 1.0

// Appearance, material, background, and font page extracted from `SettingsPanel.qml`.
Flickable {
    id: appearancePage

    property var themeOptions: []
    property var accentSwatches: []
    property bool customAccentOffPalette: false
    property var languageOptions: []
    property var materialOptions: []
    property bool showMaterialChoices: false
    property bool showSystemTitlebarChoice: false
    property var homeSectionHiddenFn: null
    property var toggleHomeSectionFn: null
    property string fontError: ""
    property string fontStatus: ""
    readonly property alias uiFontText: uiFontInput.text
    readonly property alias monoFontText: monoFontInput.text

    signal chooseBackgroundRequested()
    signal saveFontsRequested()
    signal resetMenuRequested(var rowItem, var sourceItem, real localX, real localY)

    function syncFontFields(): void {
        uiFontInput.text = Appearance.uiFontFamily
        monoFontInput.text = Appearance.monoFontFamily
    }


    contentWidth: width
    contentHeight: appearanceColumn.implicitHeight + 48
    clip: true
    flickableDirection: Flickable.VerticalFlick
    boundsBehavior: Flickable.StopAtBounds

    Column {
        id: appearanceColumn

        x: 24
        y: 20
        /// A settings page keeps a readable measure instead of
        /// stretching rows to a 1200 dp window: the label and its
        /// control stay one glance apart.
        width: Math.min(Theme.readingMaxWidth, Math.max(320, appearancePage.width - 48))
        spacing: 0

        SettingsPageHeader {
            title: qsTr("外观与字体")
            glyph: "eye"
        }

        // ── 颜色 ────────────────────────────────────────────────
        SettingsSectionHeader {
            text: qsTr("颜色")
        }

        SettingsCard {
            // Material 2026 Wrapped colour studio: a connected
            // theme-mode group above a tonal grid of three-tone
            // seed circles (plus custom eyedropper), then separate
            // segmented rows for OS accent sync and language.
            SettingsBlock {
                spacing: 16

                // ── 浅色 / 深色 / 设备 (Connected Button Group) ──
                Row {
                    id: themeModeRow
                    width: parent.width
                    spacing: 4

                    Repeater {
                        model: appearancePage.themeOptions
                        delegate: Rectangle {
                            id: segmentItem
                            required property int index
                            required property var modelData
                            readonly property bool picked:
                                Appearance.theme === modelData.value
                            readonly property bool isFirst: segmentItem.index === 0
                            readonly property bool isLast:
                                segmentItem.index === appearancePage.themeOptions.length - 1
                            readonly property real pill: height / 2
                            readonly property real restLeft:
                                (segmentItem.picked || segmentItem.isFirst)
                                    ? segmentItem.pill : Theme.radiusSegInner
                            readonly property real restRight:
                                (segmentItem.picked || segmentItem.isLast)
                                    ? segmentItem.pill : Theme.radiusSegInner
                            readonly property real leftCorner: segmentMouse.pressed
                                ? Math.min(segmentItem.restLeft, Theme.radiusButtonPress)
                                : segmentItem.restLeft
                            readonly property real rightCorner: segmentMouse.pressed
                                ? Math.min(segmentItem.restRight, Theme.radiusButtonPress)
                                : segmentItem.restRight

                            width: (themeModeRow.width - 8) / 3
                            height: 44
                            topLeftRadius: segmentItem.leftCorner
                            bottomLeftRadius: segmentItem.leftCorner
                            topRightRadius: segmentItem.rightCorner
                            bottomRightRadius: segmentItem.rightCorner
                            color: segmentItem.picked
                                ? Theme.primary : Theme.surfaceContainer
                            border.width: segmentItem.activeFocus ? 2 : 0
                            border.color: segmentItem.picked
                                ? Theme.inkOnAccent : Theme.accent

                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation {
                                    duration: Theme.motionFast
                                    easing.type: Theme.motionEaseEffects
                                }
                            }
                            Behavior on topLeftRadius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }
                            Behavior on bottomLeftRadius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }
                            Behavior on topRightRadius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }
                            Behavior on bottomRightRadius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }

                            Rectangle {
                                anchors.fill: parent
                                topLeftRadius: parent.topLeftRadius
                                bottomLeftRadius: parent.bottomLeftRadius
                                topRightRadius: parent.topRightRadius
                                bottomRightRadius: parent.bottomRightRadius
                                color: Theme.hover
                                opacity: segmentMouse.containsMouse
                                    && !segmentItem.picked ? 1 : 0
                                Accessible.ignored: true
                            }

                            InkRipple {
                                id: segmentRipple
                                radius: Math.max(segmentItem.topLeftRadius,
                                                 segmentItem.topRightRadius)
                                color: segmentItem.picked
                                    ? Theme.accentRipple : Theme.ripple
                            }

                            Accessible.role: Accessible.RadioButton
                            Accessible.name: modelData.label
                            Accessible.checkable: true
                            Accessible.checked: segmentItem.picked
                            Accessible.onPressAction:
                                Appearance.chooseTheme(segmentItem.modelData.value)

                            activeFocusOnTab: true
                            Keys.onReturnPressed: {
                                segmentRipple.pulse()
                                Appearance.chooseTheme(segmentItem.modelData.value)
                            }
                            Keys.onSpacePressed: {
                                segmentRipple.pulse()
                                Appearance.chooseTheme(segmentItem.modelData.value)
                            }

                            Row {
                                anchors.centerIn: parent
                                spacing: 8

                                Glyph {
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: 16
                                    height: 16
                                    kind: segmentItem.picked
                                        ? "check" : segmentItem.modelData.glyph
                                    tint: segmentItem.picked
                                        ? Theme.inkOnAccent : Theme.inkOnSurfaceVariant
                                }

                                Text {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: segmentItem.modelData.label
                                    color: segmentItem.picked
                                        ? Theme.inkOnAccent : Theme.inkOnSurfaceVariant
                                    font.pixelSize: Theme.typeBody
                                    font.weight: segmentItem.picked
                                        ? Theme.weightEmphasis : Font.Normal
                                    textFormat: Text.PlainText
                                }
                            }

                            MouseArea {
                                id: segmentMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onPressed: function (mouse) {
                                    segmentRipple.burst(mouse.x, mouse.y)
                                }
                                onReleased: segmentRipple.release()
                                onCanceled: segmentRipple.release()
                                onClicked: Appearance.chooseTheme(
                                    segmentItem.modelData.value)
                            }
                        }
                    }
                }

                // ── 色圈网格 + 取色格 ───────────────────────
                Grid {
                    id: swatchGrid
                    width: parent.width
                    columns: width >= 540 ? 7 : 4
                    spacing: 8

                    Repeater {
                        model: appearancePage.accentSwatches
                        delegate: Rectangle {
                            id: swatchTile
                            required property var modelData
                            readonly property bool picked: modelData.brand
                                ? Appearance.accent === "brand"
                                : Appearance.accent === "custom"
                                  && Appearance.customAccent === modelData.seed
                            property color seed: modelData.seed
                            readonly property var hsl: Theme.rgbToHsl(swatchTile.seed)
                            // Three tones of one hue: pale container
                            // on top, primary bottom-left, mid
                            // secondary bottom-right.
                            readonly property color toneTop:
                                Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.90, 1)
                            readonly property color toneLeft:
                                Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.40, 1)
                            readonly property color toneRight:
                                Theme.hslColor(swatchTile.hsl.h, swatchTile.hsl.s, 0.68, 1)
                            width: (swatchGrid.width - (swatchGrid.columns - 1) * 8)
                                / swatchGrid.columns
                            height: 76
                            radius: swatchMouse.pressed
                                ? Theme.radiusMd : Theme.radiusControl
                            color: swatchTile.picked
                                ? Theme.secondaryContainer
                                : (swatchMouse.containsMouse
                                   ? Theme.fieldHover : Theme.surfaceContainer)
                            border.width: swatchTile.activeFocus ? 2 : 0
                            border.color: Theme.accent

                            Behavior on radius {
                                enabled: Theme.motion
                                SpringAnimation {
                                    spring: Theme.springSpatialFast
                                    damping: Theme.dampSpatialFast
                                    epsilon: 0.25
                                }
                            }
                            Behavior on color {
                                enabled: Theme.motion
                                ColorAnimation {
                                    duration: Theme.motionFast
                                    easing.type: Theme.motionEaseEffects
                                }
                            }

                            Accessible.role: Accessible.RadioButton
                            Accessible.name: modelData.brand
                                ? qsTr("品牌色") : modelData.seed
                            Accessible.checkable: true
                            Accessible.checked: swatchTile.picked
                            Accessible.onPressAction: swatchTile.pickedClicked()

                            activeFocusOnTab: true
                            Keys.onReturnPressed: swatchTile.pickedClicked()
                            Keys.onSpacePressed: swatchTile.pickedClicked()
                            function pickedClicked(): void {
                                if (swatchTile.modelData.brand)
                                    Appearance.chooseAccent("brand")
                                else
                                    Appearance.chooseCustomAccent(swatchTile.modelData.seed)
                            }

                            Item {
                                id: swatchCircle

                                anchors.centerIn: parent
                                width: Math.min(50, parent.width - 20)
                                height: width
                                scale: swatchMouse.pressed ? 0.90
                                    : (swatchTile.picked ? 1.06 : 1)

                                Behavior on scale {
                                    enabled: Theme.motion
                                    SpringAnimation {
                                        spring: Theme.springSpatialFast
                                        damping: Theme.dampSpatialFast
                                        epsilon: 0.01
                                    }
                                }

                                Rectangle {
                                    anchors.fill: parent
                                    radius: width / 2
                                    color: swatchTile.toneRight
                                }

                                Shape {
                                    anchors.fill: parent
                                    preferredRendererType: Shape.CurveRenderer

                                    ShapePath {
                                        strokeWidth: -1
                                        fillColor: swatchTile.toneTop
                                        startX: 0
                                        startY: swatchCircle.height / 2
                                        PathArc {
                                            x: swatchCircle.width
                                            y: swatchCircle.height / 2
                                            radiusX: swatchCircle.width / 2
                                            radiusY: swatchCircle.height / 2
                                            direction: PathArc.Clockwise
                                        }
                                    }

                                    ShapePath {
                                        strokeWidth: -1
                                        fillColor: swatchTile.toneLeft
                                        startX: swatchCircle.width / 2
                                        startY: swatchCircle.height / 2
                                        PathLine {
                                            x: 0
                                            y: swatchCircle.height / 2
                                        }
                                        PathArc {
                                            x: swatchCircle.width / 2
                                            y: swatchCircle.height
                                            radiusX: swatchCircle.width / 2
                                            radiusY: swatchCircle.height / 2
                                            direction: PathArc.Counterclockwise
                                        }
                                    }
                                }

                                Rectangle {
                                    visible: swatchTile.picked
                                    x: parent.width / 2 + parent.width * 0.3536 - width / 2
                                    y: parent.height / 2 - parent.height * 0.3536 - height / 2
                                    width: 22
                                    height: 22
                                    radius: width / 2
                                    color: Theme.accent
                                    border.width: 2
                                    border.color: swatchTile.color

                                    Glyph {
                                        anchors.centerIn: parent
                                        width: 12
                                        height: 12
                                        kind: "check"
                                        tint: Theme.inkOnAccent
                                    }
                                }
                            }

                            ToolTip {
                                text: swatchTile.modelData.brand
                                    ? qsTr("品牌色") : swatchTile.modelData.seed
                            }

                            MouseArea {
                                id: swatchMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: swatchTile.pickedClicked()
                            }
                        }
                    }

                    Rectangle {
                        id: pickerTile

                        readonly property bool picked: appearancePage.customAccentOffPalette
                        width: (swatchGrid.width - (swatchGrid.columns - 1) * 8)
                            / swatchGrid.columns
                        height: 76
                        radius: pickerMouse.pressed
                            ? Theme.radiusMd : Theme.radiusControl
                        color: pickerTile.picked ? Theme.secondaryContainer
                            : (pickerMouse.containsMouse
                               ? Theme.fieldHover : Theme.surfaceContainer)
                        border.width: pickerTile.activeFocus ? 2 : 0
                        border.color: Theme.accent

                        Behavior on radius {
                            enabled: Theme.motion
                            SpringAnimation {
                                spring: Theme.springSpatialFast
                                damping: Theme.dampSpatialFast
                                epsilon: 0.25
                            }
                        }
                        Behavior on color {
                            enabled: Theme.motion
                            ColorAnimation {
                                duration: Theme.motionFast
                                easing.type: Theme.motionEaseEffects
                            }
                        }

                        Accessible.role: Accessible.RadioButton
                        Accessible.name: qsTr("自定义颜色")
                        Accessible.checkable: true
                        Accessible.checked: pickerTile.picked
                        Accessible.onPressAction: accentPicker.open()

                        activeFocusOnTab: true
                        Keys.onReturnPressed: accentPicker.open()
                        Keys.onSpacePressed: accentPicker.open()

                        Glyph {
                            anchors.centerIn: parent
                            width: 22
                            height: 22
                            kind: "eyedropper"
                            tint: pickerTile.picked
                                ? Theme.inkOnSecondaryContainer : Theme.inkOnSurfaceVariant
                        }

                        Rectangle {
                            visible: pickerTile.picked
                            anchors.right: parent.right
                            anchors.top: parent.top
                            anchors.rightMargin: 6
                            anchors.topMargin: 6
                            width: 22
                            height: 22
                            radius: width / 2
                            color: Theme.accent
                            border.width: 2
                            border.color: pickerTile.color

                            Glyph {
                                anchors.centerIn: parent
                                width: 12
                                height: 12
                                kind: "check"
                                tint: Theme.inkOnAccent
                            }
                        }

                        ToolTip {
                            text: Appearance.customAccent !== ""
                                ? Appearance.customAccent : qsTr("自定义颜色")
                        }

                        MouseArea {
                            id: pickerMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: accentPicker.open()
                        }
                    }
                }

                ColorDialog {
                    id: accentPicker
                    onAccepted: Appearance.chooseCustomAccent(selectedColor)
                }
            }

            // ── 遵循设备强调色 ──────────────────────────────
            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
                label: qsTr("遵循设备强调色")
                onReset: Appearance.chooseAccent("brand")

                M3Switch {
                    id: followDeviceSwitch

                    checked: Appearance.accent === "system"
                    Accessible.name: qsTr("遵循设备强调色")
                    onClicked: Appearance.chooseAccent(
                        Appearance.accent === "system" ? "brand" : "system")
                }
            }

            // ── 界面语言 ────────────────────────────────────
            SettingsRow {
                onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
                label: qsTr("界面语言")
                onReset: Appearance.chooseLanguage("system")
            }

            SettingsBlock {
                segmentJoin: true

                Flow {
                    width: parent.width
                    spacing: 8

                    Repeater {
                        model: appearancePage.languageOptions
                        delegate: SettingsChoiceChip {
                            required property var modelData
                            connected: false
                            label: modelData.label
                            selected: Appearance.language === modelData.value
                            onClicked: Appearance.chooseLanguage(modelData.value)
                        }
                    }
                }
            }
        }


        // ── 网格与密度 ──────────────────────────────────────────
        SettingsSectionHeader {
            text: qsTr("网格与密度")
        }

        SettingsCard {
        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("界面密度")
            onReset: ExplorerPrefs.setString("density", "comfortable")

            Row {
                spacing: 2

                Repeater {
                    model: [
                        { value: "compact", label: qsTr("紧凑") },
                        { value: "comfortable", label: qsTr("标准") },
                        { value: "spacious", label: qsTr("宽松") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        label: modelData.label
                        selected: ExplorerPrefs.density === modelData.value
                        onClicked: ExplorerPrefs.setString("density",
                                                           modelData.value)
                    }
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("缩略图形状")
            onReset: ExplorerPrefs.setString("gridThumb", "portrait")

            Row {
                spacing: 2

                Repeater {
                    model: [
                        { value: "portrait", label: qsTr("3:4") },
                        { value: "square", label: qsTr("1:1") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        label: modelData.label
                        selected: ExplorerPrefs.gridThumb === modelData.value
                        onClicked: ExplorerPrefs.setString("gridThumb",
                                                           modelData.value)
                    }
                }
            }
        }
        }


        // ── 界面 ────────────────────────────────────────────────
        SettingsSectionHeader {
            text: qsTr("界面")
        }

        SettingsCard {
        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("动效方案")
            onReset: ExplorerPrefs.setString("motionScheme", "expressive")

            Row {
                spacing: 2

                Repeater {
                    model: [
                        { value: "expressive", label: qsTr("生动") },
                        { value: "standard", label: qsTr("标准") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        label: modelData.label
                        selected: ExplorerPrefs.motionScheme === modelData.value
                        onClicked: ExplorerPrefs.setString("motionScheme",
                                                           modelData.value)
                    }
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("减少动效")
            onReset: ExplorerPrefs.setBool("reduceMotion", false)

            M3Switch {
                checked: ExplorerPrefs.reduceMotion
                onClicked: ExplorerPrefs.setBool("reduceMotion",
                                                 !ExplorerPrefs.reduceMotion)
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            visible: appearancePage.showSystemTitlebarChoice
            label: qsTr("窗口标题栏与按钮")
            description: qsTr("系统原生模式交由桌面窗口管理器绘制标题栏、边框与按钮")
            onReset: Appearance.chooseSystemTitlebar(false)

            Row {
                spacing: 2

                Repeater {
                    model: [
                        { value: false, label: qsTr("自绘") },
                        { value: true, label: qsTr("系统原生") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        label: modelData.label
                        selected: Appearance.systemTitlebar === modelData.value
                        onClicked: Appearance.chooseSystemTitlebar(modelData.value)
                    }
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("窗口材质")
            visible: appearancePage.showMaterialChoices
            onReset: Appearance.chooseWindowMaterial("none")
        }

        SettingsBlock {
            segmentJoin: true
            visible: appearancePage.showMaterialChoices

            Flow {
                width: parent.width
                spacing: 6

                Repeater {
                    model: appearancePage.materialOptions
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        connected: false
                        label: modelData.label
                        selected: Appearance.windowMaterial === modelData.value
                        onClicked: {
                            // Enable the backdrop effect before
                            // choosing a material so selecting
                            // Acrylic never resolves through `none`.
                            if (modelData.value !== "none"
                                    && !Appearance.blurEnabled)
                                Appearance.chooseBlur(true)
                            Appearance.chooseWindowMaterial(modelData.value)
                        }
                    }
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("背景效果")
            onReset: Appearance.chooseBlur(false)

            M3Switch {
                checked: Appearance.blurEnabled
                onClicked: Appearance.chooseBlur(!Appearance.blurEnabled)
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("浮层毛玻璃")
            onReset: Appearance.chooseFrostedGlass(true)

            M3Switch {
                checked: Appearance.frostedGlass
                onClicked: Appearance.chooseFrostedGlass(!Appearance.frostedGlass)
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("启动")
            onReset: Appearance.chooseShellFirst(true)

            M3Switch {
                checked: Appearance.shellFirst
                onClicked: Appearance.chooseShellFirst(!Appearance.shellFirst)
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("主页小部件")
            onReset: ExplorerPrefs.setString("hiddenHomeSections", "")
        }

        SettingsBlock {
            segmentJoin: true

            Flow {
                width: parent.width
                spacing: 8

                Repeater {
                    model: [
                        { value: "Projects", label: qsTr("项目") },
                        { value: "Favorites", label: qsTr("已固定") },
                        { value: "Recent", label: qsTr("最近") },
                        { value: "Tags", label: qsTr("标签") },
                        { value: "Drives", label: qsTr("驱动器") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        Accessible.role: Accessible.CheckBox
                        connected: false
                        label: modelData.label
                        selected: !appearancePage.homeSectionHiddenFn(modelData.value)
                        onClicked: appearancePage.toggleHomeSectionFn(modelData.value)
                    }
                }
            }
        }
        }


        // ── 背景 ───────────────────────────────────────────────
        SettingsSectionHeader {
            text: qsTr("背景")
        }

        SettingsCard {
        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("背景图")
            onReset: ExplorerPrefs.setString("backgroundImage", "")
        }

        SettingsBlock {
            segmentJoin: true

            Row {
                width: parent.width
                spacing: 8

                M3TextField {
                    id: backgroundField
                    width: Math.max(120, Math.min(380, parent.width - 156))
                    fieldHeight: Theme.controlLg
                    accessibleName: qsTr("背景图片路径")
                    Component.onCompleted: text = ExplorerPrefs.backgroundImage
                    onEditingFinished:
                        ExplorerPrefs.setString("backgroundImage", text)

                    /// The picker, the reset row and the clear
                    /// button all write the preference. The field
                    /// cannot bind to it: typing assigns `text`
                    /// from the inside, which drops a binding.
                    Connections {
                        target: ExplorerPrefs
                        function onBackgroundImageChanged() {
                            backgroundField.text = ExplorerPrefs.backgroundImage
                        }
                    }
                }

                M3Button {
                    variant: "tonal"
                    size: "lg"
                    label: qsTr("选择…")
                    Accessible.name: qsTr("选择背景图片")
                    onClicked: appearancePage.chooseBackgroundRequested()
                }

                M3Button {
                    variant: "outlined"
                    size: "lg"
                    label: qsTr("清除")
                    Accessible.name: qsTr("清除背景图片")
                    enabled: ExplorerPrefs.backgroundImage !== ""
                    onClicked: ExplorerPrefs.setString("backgroundImage", "")
                }
            }
        }

        SettingsRow {
            onResetMenuRequested: function (r, s, x, y) { appearancePage.resetMenuRequested(r, s, x, y) }
            label: qsTr("遮罩")
            onReset: ExplorerPrefs.setNumber("backgroundDim", 70)

            Row {
                spacing: 2

                Repeater {
                    model: [
                        { value: 0, label: qsTr("无遮罩") },
                        { value: 40, label: qsTr("轻") },
                        { value: 70, label: qsTr("中") },
                        { value: 90, label: qsTr("强") }
                    ]
                    delegate: SettingsChoiceChip {
                        required property var modelData
                        label: modelData.label
                        selected: ExplorerPrefs.backgroundDim === modelData.value
                        onClicked: ExplorerPrefs.setNumber("backgroundDim",
                                                          modelData.value)
                    }
                }
            }
        }
        }


        // ── 字体 ───────────────────────────────────────────────
        SettingsSectionHeader {
            text: qsTr("字体")
        }

        SettingsCard {
            SettingsBlock {
                spacing: 12

                Row {
                    width: parent.width
                    spacing: 12

                    Text {
                        width: 96
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("界面字体")
                        color: Theme.ink
                        font.pixelSize: Theme.typeRow
                    }

                    M3TextField {
                        id: uiFontInput
                        width: Math.min(420, Math.max(120, parent.width - 108))
                        fieldHeight: Theme.controlLg
                        accessibleName: qsTr("界面字体")
                        onAccepted: appearancePage.saveFontsRequested()
                    }
                }

                Row {
                    width: parent.width
                    spacing: 12

                    Text {
                        width: 96
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("等宽字体")
                        color: Theme.ink
                        font.pixelSize: Theme.typeRow
                    }

                    M3TextField {
                        id: monoFontInput
                        width: Math.min(420, Math.max(120, parent.width - 108))
                        fieldHeight: Theme.controlLg
                        accessibleName: qsTr("等宽字体")
                        onAccepted: appearancePage.saveFontsRequested()
                    }
                }

                Text {
                    width: Math.min(parent.width, 620)
                    visible: text !== ""
                    text: appearancePage.fontError
                    color: Theme.danger
                    font.pixelSize: Theme.typeCaption
                    wrapMode: Text.WordWrap
                }

                Row {
                    spacing: 12

                    M3Button {
                        variant: "filled"
                        size: "lg"
                        label: qsTr("保存字体")
                        onClicked: appearancePage.saveFontsRequested()
                    }

                    Row {
                        visible: appearancePage.fontStatus !== ""
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 6

                        Glyph {
                            anchors.verticalCenter: parent.verticalCenter
                            width: 14
                            height: 14
                            kind: "check"
                            tint: Theme.success
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: appearancePage.fontStatus
                            color: Theme.success
                            font.pixelSize: Theme.typeCaption
                        }
                    }
                }
            }
        }
    }
}
