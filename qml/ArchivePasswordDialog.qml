pragma ComponentBehavior: Bound
import QtQuick
import "DialogFocus.js" as DialogFocus
import "Localize.js" as Localize

// Asks for an archive password. `compress` mode protects a new ZIP or 7Z
// archive and asks twice; `extract` mode retries a protected archive after the
// core answered with a wrong-password error. The caller keeps the dialog open
// until the operation succeeds, so a wrong retry can show the new message in
// place.
FocusScope {
    id: root

    property bool dark: true
    property string mode: "extract"
    property string archiveName: ""

    readonly property bool compressMode: root.mode === "compress"
    readonly property string heading: root.compressMode
        ? qsTr("设置压缩包密码")
        : qsTr("解压加密压缩包")
    readonly property string description: root.compressMode
        ? qsTr("为新的压缩包设置打开密码（AES-256 加密）。")
        : "“" + root.archiveName + qsTr("”已加密，请输入密码后解压。")

    signal accepted(string password)
    signal canceled()

    visible: false
    z: 1003
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.heading

    function open(mode: string, archiveName: string, error: string): void {
        root.mode = mode
        root.archiveName = archiveName || ""
        passwordInput.text = ""
        confirmInput.text = ""
        errorText.text = Localize.message(error) || ""
        root.visible = true
        Qt.callLater(function () {
            if (root.visible)
                passwordInput.forceActiveFocus()
        })
    }

    function close(): void {
        root.visible = false
    }

    function showError(message: string): void {
        errorText.text = Localize.message(message) || ""
    }

    function submit(): void {
        if (passwordInput.text.length === 0) {
            errorText.text = qsTr("请输入密码")
            return
        }
        if (root.compressMode && passwordInput.text !== confirmInput.text) {
            errorText.text = qsTr("两次输入的密码不一致")
            return
        }
        errorText.text = ""
        root.accepted(passwordInput.text)
    }

    Keys.onEscapePressed: {
        root.close()
        root.canceled()
    }
    Keys.onTabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, true)
    }
    Keys.onBacktabPressed: function (event) {
        event.accepted = DialogFocus.cycle(root, false)
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.scrim

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onClicked: {
                root.close()
                root.canceled()
            }
        }
    }

    /// The plate's hard shadow, declared before the plate so it paints
    /// behind it (see `Shadow.qml`).
    Shadow {
        target: dialogPanel
    }

    Rectangle {
        id: dialogPanel
        anchors.centerIn: parent
        width: Math.min(420, root.width - 48)
        height: Math.max(236, contentColumn.implicitHeight + 78)
        radius: Theme.radiusXl
        color: "transparent"

        Glass { radius: Theme.radiusXl }
        border.width: 1
        border.color: Theme.overlayLine

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onWheel: function (wheel) { wheel.accepted = true }
        }

        Column {
            id: contentColumn
            x: 18
            y: 18
            width: parent.width - 36
            spacing: 8

            DialogHeader {
                width: contentColumn.width
                title: root.heading
                onCloseRequested: {
                    root.close()
                    root.canceled()
                }
            }

            Text {
                width: contentColumn.width
                text: root.description
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
                lineHeight: Theme.leadingTight
                wrapMode: Text.Wrap
            }

            Text {
                width: contentColumn.width
                text: qsTr("密码")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
            }

            Rectangle {
                width: contentColumn.width
                height: Theme.controlMd
                radius: Theme.radiusSm
                color: Theme.field
                border.width: passwordInput.activeFocus ? 1.5 : 1
                border.color: passwordInput.activeFocus
                    ? Theme.accent
                    : Theme.hairline

                TextInput {
                    id: passwordInput
                    anchors.fill: parent
                    anchors.leftMargin: 9
                    anchors.rightMargin: 9
                    verticalAlignment: TextInput.AlignVCenter
                    color: Theme.ink
                    selectionColor: Theme.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeBody
                    echoMode: TextInput.Password
                    selectByMouse: true
                    clip: true
                    KeyNavigation.tab: confirmInput

                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("压缩包密码")

                    onAccepted: {
                        if (root.compressMode && confirmInput.text.length === 0) {
                            confirmInput.forceActiveFocus()
                            return
                        }
                        root.submit()
                    }
                }
            }

            Text {
                visible: root.compressMode
                width: contentColumn.width
                text: qsTr("确认密码")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeMicro
            }

            Rectangle {
                visible: root.compressMode
                width: contentColumn.width
                height: Theme.controlMd
                radius: Theme.radiusSm
                color: Theme.field
                border.width: confirmInput.activeFocus ? 1.5 : 1
                border.color: confirmInput.activeFocus
                    ? Theme.accent
                    : Theme.hairline

                TextInput {
                    id: confirmInput
                    anchors.fill: parent
                    anchors.leftMargin: 9
                    anchors.rightMargin: 9
                    verticalAlignment: TextInput.AlignVCenter
                    color: Theme.ink
                    selectionColor: Theme.accent
                    selectedTextColor: Theme.inkOnAccent
                    font.pixelSize: Theme.typeBody
                    echoMode: TextInput.Password
                    selectByMouse: true
                    clip: true
                    KeyNavigation.tab: passwordInput

                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("确认密码")

                    onAccepted: root.submit()
                }
            }

            Text {
                id: errorText
                width: contentColumn.width
                height: Math.max(16, implicitHeight)
                text: ""
                color: Theme.danger
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }
        }

        Rectangle {
            id: cancelButton
            anchors.right: submitButton.left
            anchors.rightMargin: 8
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            width: 72
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: cancelMouse.containsMouse
                ? Theme.hover : "transparent"
            border.width: 1
            border.color: Theme.hairline

            Accessible.role: Accessible.Button
            Accessible.name: qsTr("取消")
            Accessible.onPressAction: {
                root.close()
                root.canceled()
            }

            Text {
                anchors.centerIn: parent
                text: qsTr("取消")
                color: Theme.inkSecondary
                font.pixelSize: Theme.typeCaption
            }

            MouseArea {
                id: cancelMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: {
                    root.close()
                    root.canceled()
                }
            }
        }

        Rectangle {
            id: submitButton
            anchors.right: parent.right
            anchors.rightMargin: 14
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            width: 78
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: submitMouse.containsMouse ? Theme.accentHover : Theme.accent

            Accessible.role: Accessible.Button
            Accessible.name: submitLabel.text
            Accessible.onPressAction: root.submit()

            Text {
                id: submitLabel
                anchors.centerIn: parent
                text: root.compressMode ? qsTr("压缩") : qsTr("解压")
                color: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
            }

            MouseArea {
                id: submitMouse
                anchors.fill: parent
                hoverEnabled: true
                onClicked: root.submit()
            }
        }
    }
}
