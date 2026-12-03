pragma ComponentBehavior: Bound
import QtQuick
import "DialogFocus.js" as DialogFocus
import "Localize.js" as Localize

// The add/edit dialog for SMB, SFTP, FTP, FTPS and WebDAV servers.
//
// Validation, testing and storage all live on the bridge; this file only
// collects the fields, shows the outcome, and emits intent, so the same dialog
// would work if a server is later edited instead of created.
Item {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property string protocol: "smb"
    property bool remember: true
    property bool testing: false
    property bool saving: false
    property bool testOk: false
    property string testMessage: ""
    property string errorText: ""

    signal testRequested(string protocol, string host, string port, string username, string password)
    signal saveRequested(string protocol, string host, string port, string username,
                         string password, bool remember)
    signal canceled()

    visible: false
    z: 1001
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: qsTr("连接网络存储")

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property color okColor: Theme.success

    function defaultPort() {
        if (root.protocol === "sftp")
            return "22"
        if (root.protocol === "webdav")
            return "80"
        if (root.protocol === "ftp")
            return "21"
        if (root.protocol === "ftps")
            return "21"
        return "445"
    }

    function open() {
        root.protocol = "smb"
        hostField.value = ""
        portField.value = ""
        userField.value = ""
        passField.value = ""
        root.remember = true
        root.testing = false
        root.saving = false
        root.testOk = false
        root.testMessage = ""
        root.errorText = ""
        root.visible = true
        Qt.callLater(function () {
            if (root.visible)
                hostField.inputItem.forceActiveFocus()
        })
    }

    function close() {
        root.visible = false
    }

    /// Opens with protocol, host and port filled — the shape a discovered
    /// server arrives in. Credentials are never pre-filled: nothing an
    /// advertiser publishes is trusted as a secret.
    function openWith(protocol: string, host: string, port: var): void {
        root.open()
        root.protocol = protocol
        hostField.value = host
        portField.value = port
        root.clearStatus()
    }

    function dismiss(): void {
        if (root.saving)
            return
        root.visible = false
        root.canceled()
    }

    function setProtocol(value: string): void {
        if (root.protocol === value)
            return
        root.protocol = value
        root.clearStatus()
    }

    function clearStatus(): void {
        root.testOk = false
        root.testMessage = ""
        root.errorText = ""
    }

    function setTesting(value: bool): void {
        root.testing = value
        if (value) {
            root.testOk = false
            root.testMessage = ""
            root.errorText = ""
        }
    }

    function applyTestResult(ok: bool, message: string): void {
        root.testing = false
        root.testOk = ok
        root.testMessage = Localize.message(message)
        if (ok)
            root.errorText = ""
    }

    function setSaving(value: bool): void {
        root.saving = value
        if (value)
            root.errorText = ""
    }

    function applySaveError(message: string): void {
        root.saving = false
        root.errorText = Localize.message(message)
    }

    /// Returns the trimmed port text, or sets `errorText` and returns null.
    function validatedPort() {
        const raw = portField.value.trim()
        if (raw === "")
            return ""
        const port = parseInt(raw, 10)
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
            root.errorText = qsTr("端口必须是 1-65535")
            return null
        }
        return raw
    }

    function requestTest() {
        if (root.testing || root.saving)
            return
        root.clearStatus()
        const host = hostField.value.trim()
        if (host === "") {
            root.errorText = qsTr("请输入服务器地址")
            return
        }
        const port = root.validatedPort()
        if (port === null)
            return
        root.setTesting(true)
        root.testRequested(root.protocol, host, port, userField.value.trim(), passField.value)
    }

    function submit() {
        if (root.testing || root.saving)
            return
        root.clearStatus()
        const host = hostField.value.trim()
        if (host === "") {
            root.errorText = qsTr("请输入服务器地址")
            return
        }
        const port = root.validatedPort()
        if (port === null)
            return
        root.setSaving(true)
        root.saveRequested(root.protocol, host, port, userField.value.trim(),
                           passField.value, root.remember)
    }

    Keys.onEscapePressed: root.dismiss()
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
            onClicked: root.dismiss()
        }
    }

    /// The plate's hard shadow, declared before the plate so it paints
    /// behind it (see `Shadow.qml`).
    Shadow {
        target: card
    }

    Rectangle {
        id: card
        anchors.centerIn: parent
        width: Math.min(470, root.width - 48)
        height: 416
        radius: Theme.radiusXl
        color: "transparent"

        Glass { radius: Theme.radiusXl }
        border.width: 1
        border.color: Theme.overlayLine

        // The dimmed backdrop must not scroll the list behind the dialog, and
        // clicks inside the card must never reach that backdrop.
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
            onWheel: function (wheel) { wheel.accepted = true }
        }

        // The card positions its fields absolutely, so the head is the one
        // element that has to agree with every other dialog: 44 tall, title
        // and its one-line note stacked, dismiss on the right.
        DialogHeader {
            width: parent.width
            inset: 20
            title: qsTr("连接网络存储")
            subtitle: qsTr("连接 SMB、SFTP、FTP、FTPS 或 WebDAV 服务器。")
            onCloseRequested: root.dismiss()
        }

        Text {
            x: 20
            y: 72
            text: qsTr("协议")
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
        }

        Flow {
            x: 20
            y: 92
            width: card.width - 40
            spacing: 8

            ProtocolButton {
                protocol: "smb"
                label: qsTr("SMB")
            }

            ProtocolButton {
                protocol: "sftp"
                label: "SFTP"
            }

            ProtocolButton {
                protocol: "ftp"
                label: "FTP"
            }

            ProtocolButton {
                protocol: "ftps"
                label: "FTPS"
            }

            ProtocolButton {
                protocol: "webdav"
                label: "WebDAV"
            }
        }

        Field {
            id: hostField
            x: 20
            y: 174
            width: card.width - 40 - 104 - 12
            label: qsTr("服务器地址")
            placeholder: qsTr("例如 nas.local 或 192.168.1.10")
            onEdited: root.clearStatus()
        }

        Field {
            id: portField
            x: hostField.x + hostField.width + 12
            y: 174
            width: 104
            label: qsTr("端口")
            placeholder: root.defaultPort()
            inputHints: Qt.ImhDigitsOnly
            onEdited: root.clearStatus()
        }

        Field {
            id: userField
            x: 20
            y: 238
            width: (card.width - 40 - 12) / 2
            label: qsTr("账号（可选）")
            onEdited: root.clearStatus()
        }

        Field {
            id: passField
            x: userField.x + userField.width + 12
            y: 238
            width: userField.width
            label: qsTr("密码（可选）")
            password: true
            onEdited: root.clearStatus()
        }

        Item {
            id: rememberRow
            x: 20
            y: 302
            width: card.width - 40
            height: Theme.controlXs

            Rectangle {
                id: checkBox
                anchors.verticalCenter: parent.verticalCenter
                width: 16
                height: 16
                radius: Theme.radiusSm
                color: root.remember ? root.accent : "transparent"
                border.width: 1
                border.color: root.remember ? root.accent : root.hairline

                Glyph {
                    anchors.centerIn: parent
                    visible: root.remember
                    width: 10
                    height: 10
                    kind: "check"
                    tint: Theme.inkOnAccent
                }
            }

            Text {
                anchors.left: checkBox.right
                anchors.leftMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                text: qsTr("记住密码（保存在系统钥匙串中）")
                color: root.mutedColor
                font.pixelSize: Theme.typeMicro
            }

            MouseArea {
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.role: Accessible.CheckBox
                Accessible.name: qsTr("记住密码（保存在系统钥匙串中）")
                Accessible.checkable: true
                Accessible.checked: root.remember
                Accessible.onPressAction: root.remember = !root.remember
                onClicked: root.remember = !root.remember
            }
        }

        Text {
            id: statusText
            x: 20
            y: 328
            width: card.width - 40
            height: Theme.controlXl
            text: root.testMessage !== "" ? root.testMessage : root.errorText
            color: root.errorText !== "" ? root.dangerColor
                : (root.testOk ? root.okColor : root.mutedColor)
            font.pixelSize: Theme.typeMicro
            wrapMode: Text.Wrap
            elide: Text.ElideRight
            Accessible.role: Accessible.StaticText
            Accessible.name: text
            Accessible.ignored: text === ""
        }

        Rectangle {
            id: testButton
            x: 20
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            width: 90
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: testMouse.containsMouse && testButton.enabled
                ? Theme.hover : "transparent"
            border.width: 1
            border.color: root.hairline
            enabled: !root.testing && !root.saving

            Text {
                anchors.centerIn: parent
                text: root.testing ? qsTr("测试中…") : qsTr("测试连接")
                color: testButton.enabled ? Theme.inkSecondary : root.mutedColor
                font.pixelSize: Theme.typeCaption
            }

            MouseArea {
                id: testMouse
                anchors.fill: parent
                hoverEnabled: true
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("测试连接")
                Accessible.onPressAction: root.requestTest()
                onClicked: root.requestTest()
            }
        }

        Rectangle {
            id: submitButton
            anchors.right: parent.right
            anchors.rightMargin: 14
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            width: 82
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: submitButton.enabled
                ? (submitMouse.containsMouse ? Theme.accentHover : root.accent)
                : Theme.inset

            Text {
                anchors.centerIn: parent
                text: root.saving ? qsTr("保存中…") : qsTr("连接")
                color: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
            }

            MouseArea {
                id: submitMouse
                anchors.fill: parent
                hoverEnabled: true
                enabled: !root.testing && !root.saving
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("连接")
                Accessible.defaultButton: true
                Accessible.onPressAction: root.submit()
                onClicked: root.submit()
            }
        }

        Rectangle {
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
            border.color: root.hairline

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
                Accessible.role: Accessible.Button
                Accessible.name: qsTr("取消")
                Accessible.onPressAction: root.dismiss()
                onClicked: root.dismiss()
            }
        }
    }

    component ProtocolButton: Rectangle {
        id: button

        property string protocol: ""
        property string label: ""

        readonly property bool selected: root.protocol === button.protocol
        readonly property bool hovered: protocolMouse.containsMouse

        width: Math.max(120, labelText.implicitWidth + 28)
        height: Theme.controlMd
        radius: Theme.radiusSm
        color: selected
            ? Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.20)
            : (hovered ? Theme.hover : "transparent")
        border.width: 1
        border.color: selected ? root.accent : root.hairline

        Accessible.role: Accessible.Button
        Accessible.name: button.label
        Accessible.onPressAction: root.setProtocol(button.protocol)

        Text {
            id: labelText
            anchors.centerIn: parent
            text: button.label
            color: button.selected ? root.textColor : Theme.inkSecondary
            font.pixelSize: Theme.typeMicro
        }

        MouseArea {
            id: protocolMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: root.setProtocol(button.protocol)
        }
    }

    component Field: Item {
        id: field

        property string label: ""
        property string placeholder: ""
        property bool password: false
        property int inputHints: Qt.ImhNone
        property alias value: input.text
        property alias inputItem: input

        signal edited()

        height: 52

        Text {
            id: fieldLabel
            x: 0
            y: 0
            text: field.label
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            /// Qt reports a password `TextInput` with role PasswordText but no
            /// name, so the visible label is the node a reader can announce.
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }

        Rectangle {
            id: frame
            y: 20
            width: parent.width
            height: Theme.controlMd
            radius: Theme.radiusSm
            color: root.fieldColor
            border.width: 1
            border.color: input.activeFocus ? root.accent : root.hairline

            Text {
                anchors.left: parent.left
                anchors.leftMargin: 9
                anchors.verticalCenter: parent.verticalCenter
                visible: input.text.length === 0
                text: field.placeholder
                color: root.mutedColor
                font.pixelSize: Theme.typeCaption
                elide: Text.ElideRight
                width: parent.width - 18
            }

            TextInput {
                id: input
                anchors.fill: parent
                anchors.leftMargin: 9
                anchors.rightMargin: 9
                verticalAlignment: TextInput.AlignVCenter
                color: root.textColor
                selectionColor: root.accent
                selectedTextColor: Theme.inkOnAccent
                font.pixelSize: Theme.typeCaption
                echoMode: field.password ? TextInput.Password : TextInput.Normal
                inputMethodHints: field.inputHints
                selectByMouse: true

                Accessible.role: Accessible.EditableText
                Accessible.name: field.label
                Accessible.editable: true
                Accessible.focusable: true
                Accessible.passwordEdit: field.password
                Accessible.labelledBy: fieldLabel
                clip: true

                onTextEdited: field.edited()
                onAccepted: root.submit()
            }
        }
    }
}
