pragma ComponentBehavior: Bound
import QtQuick

// The one text field (m3.material.io/components/text-fields, 2026-06). The
// tree carried four hand-written `component Field`s that agreed on 28 dp and
// `radiusSm` and disagreed on everything else — the label's colour, whether a
// resting border existed, what focus looked like, whether a reader was told
// anything. This is the shared one: a `surfaceContainer` well with no resting
// border (the colour step is the edge), an 8 % on-surface state layer under
// the pointer, a 2 px `primary` ring on focus, and an error that is a border,
// a support line and an accessible description at once.
//
// Shape stays dae's: `radiusSm`, `controlMd` in a dense dialog and
// `controlLg` in a form. The fully rounded M3 field is a touch shape and is
// not adopted here. The caller sets `width`; the height follows the label,
// the field and the support line.
Item {
    id: root

    property string label: ""
    property string placeholder: ""
    /// The name a reader hears when the field carries no visible label of its
    /// own — a prompt whose dialog heading is the label.
    property string accessibleName: ""
    property string text: ""
    /// The line under the field. `errorText` wins over it and turns the
    /// border, the line and the accessible description to `error`.
    property string supportText: ""
    property string errorText: ""
    property bool password: false
    property bool readOnly: false
    /// A `TextEdit` in a field as tall as the caller makes it; Enter inserts
    /// a line break instead of accepting.
    property bool multiline: false
    /// Paths, hashes and commands: the fixed-pitch face.
    property bool mono: false
    /// Shows the clear button while there is text to clear.
    property bool clearable: false
    property string leadingGlyph: ""
    property string trailingGlyph: ""
    property int fieldHeight: Theme.controlMd
    property int inputHints: Qt.ImhNone
    property string inputObjectName: ""
    property int intMin: 0
    property int intMax: -1
    /// Whether the live input joins the Tab chain. Form fields should be
    /// reachable via Tab by default; callers that manage their own navigation
    /// may opt out explicitly.
    property bool tabStop: true

    /// Set by `M3FieldGroup`: the group coordinates joined horizontal input
    /// wells while keeping labels and support lines outside the filled box.
    property bool grouped: false
    property bool groupFirst: false
    property bool groupLast: false
    property bool groupSeparator: false
    property bool groupVertical: false

    /// True while the live input holds active focus. The input writes it
    /// rather than the ring reading through the `Loader`, whose `item` is an
    /// untyped object to the QML compiler.
    property bool focused: false

    /// True while the live input shows nothing at all. The input writes it
    /// from `displayText`, not `text`: during an IME composition `text` still
    /// holds the committed string, and a placeholder drawn over the
    /// composition is the bug that check avoids.
    property bool inputEmpty: true

    signal edited()
    signal accepted()
    /// Return pressed or focus lost — the moment a field that commits to a
    /// store has to write.
    signal editingFinished()

    readonly property bool hovered: hover.hovered
    readonly property color hoverLayer: Qt.rgba(Theme.inkOnSurface.r,
        Theme.inkOnSurface.g, Theme.inkOnSurface.b, 0.08)
    /// Joined horizontal segments keep outer corners rounded and inner joined
    /// edges crisp (`0`), while vertical and standalone fields stay rounded.
    readonly property int leftRadius: (root.grouped && !root.groupFirst)
        ? 0 : Theme.radiusMd
    readonly property int rightRadius: (root.grouped && !root.groupLast)
        ? 0 : Theme.radiusMd
    readonly property int trailingSlot: root.trailingGlyph !== ""
        ? 16 + Theme.space100 : 0
    readonly property int leftInset: root.leadingGlyph !== ""
        ? 16 + Theme.space200 : Theme.space100
    readonly property int rightInset: Theme.space100 + root.trailingSlot
        + (clearButton.visible ? Theme.controlSm + Theme.space050 : 0)

    implicitHeight: column.implicitHeight

    function focusInput() {
        if (inputLoader.item !== null)
            // qmllint disable missing-property
            inputLoader.item.forceActiveFocus()
            // qmllint enable missing-property
    }

    function selectAll() {
        if (inputLoader.item !== null)
            // qmllint disable missing-property
            inputLoader.item.selectAll()
            // qmllint enable missing-property
    }

    function select(start: int, end: int): void {
        if (inputLoader.item !== null)
            // qmllint disable missing-property
            inputLoader.item.select(start, end)
            // qmllint enable missing-property
    }

    function clearFocus(): void {
        if (inputLoader.item !== null)
            // qmllint disable missing-property
            inputLoader.item.focus = false
            // qmllint enable missing-property
    }

    /// Empties the field the way typing does, so a caller that listens to
    /// `edited` sees the clear.
    function clear() {
        if (root.text.length === 0)
            return
        root.text = ""
        root.edited()
    }

    Column {
        id: column
        width: root.width
        spacing: Theme.space050

        Text {
            id: labelText
            width: parent.width
            visible: root.label !== ""
            text: root.label
            color: Theme.inkOnSurfaceVariant
            font.pixelSize: Theme.typeMicro
            font.weight: Theme.weightStrong
            elide: Text.ElideRight
            /// Qt reports a password `TextInput` with role PasswordText but no
            /// name, so the visible label is the node a reader can announce.
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Rectangle {
            id: frame
            width: parent.width
            height: root.fieldHeight
            topLeftRadius: root.leftRadius
            bottomLeftRadius: root.leftRadius
            topRightRadius: root.rightRadius
            bottomRightRadius: root.rightRadius
            color: Theme.surfaceContainer
            z: root.focused ? 2 : 0

            HoverHandler {
                id: hover
            }

            /// The 1 px rule separating joined horizontal input wells — placed
            /// strictly inside the well band so labels above stay clean.
            Rectangle {
                visible: root.grouped && root.groupSeparator && !root.groupVertical
                x: 0
                y: 4
                width: Theme.edgeWidth
                height: Math.max(0, parent.height - 8)
                color: Theme.outlineVariant
            }

            Rectangle {
                anchors.fill: parent
                topLeftRadius: root.leftRadius
                bottomLeftRadius: root.leftRadius
                topRightRadius: root.rightRadius
                bottomRightRadius: root.rightRadius
                color: root.hovered ? root.hoverLayer : "transparent"
            }

            Rectangle {
                anchors.fill: parent
                topLeftRadius: root.leftRadius
                bottomLeftRadius: root.leftRadius
                topRightRadius: root.rightRadius
                bottomRightRadius: root.rightRadius
                color: "transparent"
                // Preserve the error color even while focused so invalid
                // fields never lose their validation cue.
                border.width: root.focused ? 2 : (root.errorText !== "" ? Theme.edgeWidth : 0)
                border.color: root.errorText !== "" ? Theme.error : Theme.primary
            }

            Glyph {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space100
                anchors.verticalCenter: parent.verticalCenter
                visible: root.leadingGlyph !== ""
                width: 16
                height: 16
                kind: root.leadingGlyph
                tint: Theme.inkOnSurfaceVariant
            }

            Glyph {
                anchors.right: parent.right
                anchors.rightMargin: Theme.space100
                anchors.verticalCenter: parent.verticalCenter
                visible: root.trailingGlyph !== ""
                width: 16
                height: 16
                kind: root.trailingGlyph
                tint: Theme.inkOnSurfaceVariant
            }

            /// The clear button's hit area is a full 24 dp; the mark inside it
            /// is 12.
            Item {
                id: clearButton
                anchors.right: parent.right
                anchors.rightMargin: Theme.space100 + root.trailingSlot
                anchors.verticalCenter: parent.verticalCenter
                visible: root.clearable && !root.readOnly
                    && root.text.length > 0
                width: Theme.controlSm
                height: Theme.controlSm

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: clearMouse.containsMouse ? Theme.hover : "transparent"
                    Accessible.ignored: true

                    Behavior on color {
                        enabled: Theme.motion
                        ColorAnimation { duration: Theme.motionFast; easing.type: Theme.motionEaseEffects }
                    }
                }

                Glyph {
                    anchors.centerIn: parent
                    width: 12
                    height: 12
                    kind: "close"
                    tint: Theme.inkOnSurfaceVariant
                }

                MouseArea {
                    id: clearMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("清除")
                    Accessible.onPressAction: root.clear()
                    onClicked: root.clear()
                }
            }

            Loader {
                id: inputLoader
                anchors.fill: parent
                anchors.leftMargin: root.leftInset
                anchors.rightMargin: root.rightInset
                anchors.topMargin: root.multiline ? Theme.space050 : 0
                anchors.bottomMargin: root.multiline ? Theme.space050 : 0
                sourceComponent: root.multiline ? multilineInput : singleInput
            }

            Text {
                anchors.fill: inputLoader
                visible: root.placeholder !== "" && root.text.length === 0
                    && root.inputEmpty
                text: root.placeholder
                color: Theme.inkOnSurfaceVariant
                font.pixelSize: Theme.typeCaption
                verticalAlignment: root.multiline ? Text.AlignTop
                                                  : Text.AlignVCenter
                elide: Text.ElideRight
            }
        }

        Text {
            width: parent.width
            visible: root.errorText !== "" || root.supportText !== ""
            text: root.errorText !== "" ? root.errorText : root.supportText
            color: root.errorText !== "" ? Theme.error
                                         : Theme.inkOnSurfaceVariant
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
    }

    Component {
        id: singleInput

        TextInput {
            objectName: root.inputObjectName
            anchors.fill: parent
            verticalAlignment: TextInput.AlignVCenter
            color: Theme.ink
            selectionColor: Theme.primary
            selectedTextColor: Theme.inkOnPrimary
            font.pixelSize: Theme.typeCaption
            font.family: root.mono ? Theme.monoFamily : Theme.uiFamily
            echoMode: root.password ? TextInput.Password : TextInput.Normal
            inputMethodHints: root.inputHints
            validator: root.intMax >= root.intMin ? intValidator : null
            readOnly: root.readOnly
            selectByMouse: true
            clip: true
            activeFocusOnTab: root.tabStop
            text: root.text

            IntValidator {
                id: intValidator
                bottom: root.intMin
                top: Math.max(root.intMin, root.intMax)
            }

            Accessible.role: Accessible.EditableText
            Accessible.name: root.accessibleName !== "" ? root.accessibleName
                : (root.label !== "" ? root.label : root.placeholder)
            Accessible.editable: !root.readOnly
            Accessible.focusable: true
            Accessible.passwordEdit: root.password
            Accessible.labelledBy: labelText
            Accessible.description: root.errorText !== ""
                ? root.errorText : root.supportText

            onActiveFocusChanged: root.focused = activeFocus
            onDisplayTextChanged: root.inputEmpty = displayText.length === 0
            onTextEdited: {
                root.text = text
                root.edited()
            }
            onAccepted: root.accepted()
            onEditingFinished: root.editingFinished()
        }
    }

    Component {
        id: multilineInput

        TextEdit {
            anchors.fill: parent
            color: Theme.ink
            selectionColor: Theme.primary
            selectedTextColor: Theme.inkOnPrimary
            font.pixelSize: Theme.typeCaption
            font.family: root.mono ? Theme.monoFamily : Theme.uiFamily
            inputMethodHints: root.inputHints
            readOnly: root.readOnly
            selectByMouse: true
            wrapMode: TextEdit.WrapAnywhere
            clip: true
            activeFocusOnTab: root.tabStop
            text: root.text

            Accessible.role: Accessible.EditableText
            Accessible.name: root.accessibleName !== "" ? root.accessibleName
                : (root.label !== "" ? root.label : root.placeholder)
            Accessible.editable: !root.readOnly
            Accessible.focusable: true
            Accessible.labelledBy: labelText
            Accessible.description: root.errorText !== ""
                ? root.errorText : root.supportText

            onActiveFocusChanged: root.focused = activeFocus
            /// `TextEdit` has no `textEdited`, so a write from `root.text` is
            /// told apart from a keystroke by comparing the two. It has no
            /// `displayText` either: `text` carries the composition, and
            /// `inputMethodComposing` covers a composition it does not.
            onTextChanged: {
                if (text !== root.text) {
                    root.text = text
                    root.edited()
                }
                root.inputEmpty = text.length === 0 && !inputMethodComposing
            }
            onInputMethodComposingChanged: root.inputEmpty = text.length === 0
                && !inputMethodComposing
            onEditingFinished: root.editingFinished()
        }
    }
}
