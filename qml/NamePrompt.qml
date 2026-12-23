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
    /// The inline error. It lives in the field's own error line, so the
    /// border, the line and the accessible description turn with it.
    property string errorMessage: ""

    signal accepted(string text)
    signal canceled()

    /// The field (28) plus the hint line (4 + 14).
    bodyHeight: 48

    onCancelRequested: root.cancel()

    function open(title, initial, placeholder) {
        root.heading = title
        root.hint = placeholder || ""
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
        input.selectAll()
    }

    function close() {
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
    M3TextField {
        id: input

        width: parent.width
        accessibleName: root.heading
        supportText: root.hint
        errorText: root.errorMessage
        onAccepted: root.submit()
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
