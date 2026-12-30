pragma ComponentBehavior: Bound
import QtQuick

// The one-line name dialog used by "new folder", "new file" and rename.
// A real modal is overkill for a single input, and the frameless window has no
// native dialog to hang off; this overlay keeps focus inside the QML scene.
//
// The plate, the scrim, the head and the foot are `Dialog`'s; this file owns
// the one field and the two things a name needs — a hint and an inline error.
Dialog {
    id: root

    property string hint: ""
    property string submitLabel: qsTr("确定")
    property var quickChips: []
    /// The inline error. It lives in the field's own error line, so the
    /// border, the line and the accessible description turn with it.
    property string errorMessage: ""

    signal accepted(string text)
    signal canceled()

    /// The field (28) plus the hint line (4 + 14), plus optional chip row.
    bodyHeight: root.quickChips.length > 0 ? 80 : 48

    onCancelRequested: root.cancel()

    function open(title: string, initial: string, placeholder: string): void {
        root.openWithOptions(title, initial, placeholder, [], qsTr("确定"))
    }

    function openWithOptions(title: string, initial: string, placeholder: string,
                             chips: var, confirmLabel: string): void {
        root.heading = title
        root.hint = placeholder || ""
        root.quickChips = chips && chips.length > 0 ? chips : []
        root.submitLabel = confirmLabel && confirmLabel !== "" ? confirmLabel : qsTr("确定")
        input.text = initial || ""
        root.errorMessage = ""
        root.show()
        input.focusInput()
        // The release that opened the prompt runs after this call; without
        // the second attempt the field is focused but the dialog is not, and
        // Escape goes to the page behind it.
        Qt.callLater(function () {
            if (root.visible)
                input.focusInput()
        })
        const value = input.text
        const dot = value.lastIndexOf(".")
        if (root.quickChips.length > 0 && dot > 0)
            input.select(0, dot)
        else
            input.selectAll()
    }

    function applyChip(chip: string): void {
        const ext = String(chip)
        const current = input.text.trim()
        if (current === "") {
            input.text = "untitled" + ext
            input.focusInput()
            input.select(0, 8)
            return
        }
        const dot = current.lastIndexOf(".")
        const next = String(dot > 0 ? current.substring(0, dot) + ext : current + ext)
        input.text = next
        input.focusInput()
        const nextDot = next.lastIndexOf(".")
        if (nextDot > 0)
            input.select(0, nextDot)
    }

    function close(): void {
        root.visible = false
    }

    function submit() {
        const value = input.text.trim()
        if (value.length === 0) {
            root.errorMessage = qsTr("名称不能为空")
            return
        }
        const valueToUse = value
        root.close()
        root.accepted(valueToUse)
    }

    function cancel() {
        root.close()
        root.canceled()
    }

    /// The dialog's heading is this field's label, so a reader hears it even
    /// though nothing is printed above the well.
    Column {
        width: parent.width
        spacing: 8

        M3TextField {
            id: input

            width: parent.width
            accessibleName: root.heading
            supportText: root.hint
            errorText: root.errorMessage
            onAccepted: root.submit()
        }

        Flow {
            width: parent.width
            spacing: 6
            visible: root.quickChips.length > 0

            Repeater {
                model: root.quickChips

                delegate: Rectangle {
                    id: chipItem
                    required property var modelData
                    readonly property string chipText: String(modelData)

                    width: chipLabel.implicitWidth + 16
                    height: Theme.controlXs
                    radius: height / 2
                    color: chipMouse.containsMouse ? Theme.hover : Theme.surfaceContainer
                    border.width: 1
                    border.color: chipMouse.containsMouse ? Theme.accent : Theme.hairline

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("使用扩展名 %1").arg(chipItem.chipText)
                    Accessible.onPressAction: root.applyChip(chipItem.chipText)

                    Text {
                        id: chipLabel
                        anchors.centerIn: parent
                        text: chipItem.chipText
                        color: Theme.ink
                        font.pixelSize: Theme.typeMicro
                        textFormat: Text.PlainText
                    }

                    MouseArea {
                        id: chipMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.applyChip(chipItem.chipText)
                    }
                }
            }
        }
    }

    footer: Component {
        Item {
            implicitHeight: Theme.controlLg

            DialogButton {
                id: submitButton
                anchors.right: parent.right
                anchors.rightMargin: 16
                anchors.verticalCenter: parent.verticalCenter
                label: root.submitLabel
                tone: "primary"
                onClicked: root.submit()
            }

            DialogButton {
                anchors.right: submitButton.left
                anchors.rightMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                label: qsTr("取消")
                tone: "quiet"
                onClicked: root.cancel()
            }
        }
    }
}
