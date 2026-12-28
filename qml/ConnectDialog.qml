pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// The add/edit dialog for SMB, SFTP, FTP, FTPS and WebDAV servers.
//
// Validation, testing and storage all live on the bridge; this file only
// collects the fields, shows the outcome, and emits intent.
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
    /// Non-empty while editing an existing saved connection (`connection.id`).
    property string editingId: ""
    property bool hasSavedPassword: false
    /// Parsed concrete `Host` entries from `~/.ssh/config`.
    property var sshHosts: []
    property string selectedProxyJump: ""

    readonly property bool isEditing: root.editingId !== ""
    readonly property bool isSftp: root.protocol === "sftp"
    readonly property bool keepExistingPassword: root.isEditing
        && root.hasSavedPassword && passField.text === ""

    signal testRequested(string protocol, string host, string port, string username,
                         string password, string identityFile, string previousId,
                         bool keepExistingPassword)
    signal saveRequested(string protocol, string host, string port, string username,
                         string password, bool remember, string identityFile,
                         string previousId, bool keepExistingPassword)
    signal browseIdentityFileRequested(string currentPath)
    signal canceled()

    visible: false
    z: 1001
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.isEditing ? qsTr("编辑网络存储") : qsTr("连接网络存储")

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color fieldColor: Theme.field
    readonly property color hairline: Theme.hairline
    readonly property color dangerColor: Theme.danger
    readonly property color okColor: Theme.success

    function defaultPort(): string {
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

    function loadSshHosts(): void {
        try {
            const parsed = JSON.parse(Workspace.sshConfigHostsJson())
            root.sshHosts = Array.isArray(parsed) ? parsed : []
        } catch (error) {
            root.sshHosts = []
        }
    }

    function applySshHost(entry: var): void {
        if (!entry)
            return
        root.protocol = "sftp"
        hostField.text = String(entry.hostName || entry.alias || "")
        portField.text = entry.port !== undefined && entry.port !== null ? String(entry.port) : ""
        userField.text = String(entry.user || "")
        identityFileField.text = String(entry.identityFile || "")
        root.selectedProxyJump = String(entry.proxyJump || "")
        root.clearStatus()
    }

    function setIdentityFile(path: string): void {
        identityFileField.text = path
        root.clearStatus()
    }

    function resetFields(): void {
        root.editingId = ""
        root.hasSavedPassword = false
        root.selectedProxyJump = ""
        root.protocol = "smb"
        hostField.text = ""
        portField.text = ""
        userField.text = ""
        passField.text = ""
        identityFileField.text = ""
        root.remember = true
        root.testing = false
        root.saving = false
        root.testOk = false
        root.testMessage = ""
        root.errorText = ""
    }

    function present(): void {
        root.loadSshHosts()
        root.visible = true
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (root.visible) {
                modalFrame.activateModal()
                hostField.focusInput()
            }
        })
    }

    function open(): void {
        root.resetFields()
        root.present()
    }

    /// Opens with protocol, host and port filled — the shape a discovered
    /// server arrives in. Credentials are never pre-filled: nothing an
    /// advertiser publishes is trusted as a secret.
    function openWith(protocol: string, host: string, port: var): void {
        root.resetFields()
        root.protocol = String(protocol)
        hostField.text = String(host)
        portField.text = port !== undefined && port !== null ? String(port) : ""
        root.present()
    }

    /// Opens in edit mode for an existing saved connection (`details` from
    /// `Workspace.connectionDetailsJson`).
    function openEdit(details: var): void {
        root.resetFields()
        if (details) {
            root.editingId = String(details.id || "")
            root.protocol = String(details.protocol || "smb")
            hostField.text = String(details.host || "")
            portField.text = String(details.port || "")
            userField.text = String(details.username || "")
            identityFileField.text = String(details.identityFile || "")
            root.hasSavedPassword = details.hasPassword === true
        }
        root.present()
    }

    function close(): void {
        root.visible = false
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
        root.selectedProxyJump = ""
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
        const raw = portField.text.trim()
        if (raw === "")
            return ""
        const port = parseInt(raw, 10)
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
            root.errorText = qsTr("端口必须是 1-65535")
            return null
        }
        return raw
    }

    function requestTest(): void {
        if (root.testing || root.saving)
            return
        root.clearStatus()
        const host = hostField.text.trim()
        if (host === "") {
            root.errorText = qsTr("请输入服务器地址")
            return
        }
        const port = root.validatedPort()
        if (port === null)
            return
        root.setTesting(true)
        root.testRequested(
            root.protocol,
            host,
            port,
            userField.text.trim(),
            passField.text,
            root.isSftp ? identityFileField.text.trim() : "",
            root.editingId,
            root.keepExistingPassword)
    }

    function submit(): void {
        if (root.testing || root.saving)
            return
        root.clearStatus()
        const host = hostField.text.trim()
        if (host === "") {
            root.errorText = qsTr("请输入服务器地址")
            return
        }
        const port = root.validatedPort()
        if (port === null)
            return
        root.setSaving(true)
        root.saveRequested(
            root.protocol,
            host,
            port,
            userField.text.trim(),
            passField.text,
            root.remember,
            root.isSftp ? identityFileField.text.trim() : "",
            root.editingId,
            root.keepExistingPassword)
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(490, root.width - 48)
        panelHeight: Math.min(contentColumn.implicitHeight + 36, Math.max(360, root.height - 48))
        radius: Theme.radiusXl

        onScrimCanceled: root.dismiss()
        onEscapePressed: root.dismiss()

        Flickable {
            anchors.fill: parent
            anchors.margins: 18
            contentWidth: width
            contentHeight: contentColumn.implicitHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            Column {
                id: contentColumn
                width: parent.width
                spacing: 12

                DialogHeader {
                    width: parent.width
                    inset: 0
                    title: root.isEditing ? qsTr("编辑网络存储") : qsTr("连接网络存储")
                    onCloseRequested: root.dismiss()
                }

                Column {
                    width: parent.width
                    spacing: 6

                    Text {
                        text: qsTr("协议")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                    }

                    Flow {
                        width: parent.width
                        spacing: 8

                        ProtocolButton { protocol: "smb"; label: qsTr("SMB") }
                        ProtocolButton { protocol: "sftp"; label: "SFTP" }
                        ProtocolButton { protocol: "ftp"; label: "FTP" }
                        ProtocolButton { protocol: "ftps"; label: "FTPS" }
                        ProtocolButton { protocol: "webdav"; label: "WebDAV" }
                    }
                }

                Column {
                    width: parent.width
                    spacing: 6
                    visible: root.isSftp && root.sshHosts.length > 0

                    Text {
                        text: qsTr("从 ~/.ssh/config 填入")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                    }

                    Flickable {
                        width: parent.width
                        height: Theme.controlSm + 4
                        contentWidth: sshHostRow.implicitWidth
                        contentHeight: height
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalFlick

                        Row {
                            id: sshHostRow
                            spacing: 6

                            Repeater {
                                model: root.sshHosts

                                delegate: Rectangle {
                                    id: sshChip
                                    required property var modelData
                                    readonly property string aliasLabel: String(modelData.alias || modelData.hostName || "")

                                    width: sshChipText.implicitWidth + 18
                                    height: Theme.controlSm
                                    radius: height / 2
                                    color: sshChipMouse.containsMouse ? Theme.hover : Theme.surfaceContainer
                                    border.width: 1
                                    border.color: sshChipMouse.containsMouse ? root.accent : root.hairline

                                    Accessible.role: Accessible.Button
                                    Accessible.name: qsTr("填入 SSH 主机 %1").arg(sshChip.aliasLabel)
                                    Accessible.onPressAction: root.applySshHost(sshChip.modelData)

                                    Text {
                                        id: sshChipText
                                        anchors.centerIn: parent
                                        text: sshChip.aliasLabel
                                        color: root.textColor
                                        font.pixelSize: Theme.typeMicro
                                        textFormat: Text.PlainText
                                    }

                                    MouseArea {
                                        id: sshChipMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: root.applySshHost(sshChip.modelData)
                                    }
                                }
                            }
                        }
                    }

                    Text {
                        width: parent.width
                        visible: root.selectedProxyJump !== ""
                        text: qsTr("检测到 ProxyJump：%1（当前直连客户端暂不支持跳板机）")
                            .arg(root.selectedProxyJump)
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.Wrap
                    }
                }

                M3FieldGroup {
                    id: addressGroup
                    width: parent.width

                    M3TextField {
                        id: hostField
                        width: Math.max(120, contentColumn.width - 104)
                        label: qsTr("服务器地址")
                        placeholder: qsTr("例如 nas.local 或 192.168.1.10")
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }

                    M3TextField {
                        id: portField
                        width: 104
                        label: qsTr("端口")
                        placeholder: root.defaultPort()
                        inputHints: Qt.ImhDigitsOnly
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }
                }

                Row {
                    width: parent.width
                    spacing: 12

                    M3TextField {
                        id: userField
                        width: (parent.width - 12) / 2
                        label: qsTr("账号（可选）")
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }

                    M3TextField {
                        id: passField
                        width: (parent.width - 12) / 2
                        label: root.isSftp ? qsTr("密码或密钥口令") : qsTr("密码（可选）")
                        placeholder: (root.isEditing && root.hasSavedPassword)
                            ? qsTr("留空则保留已保存密码") : ""
                        password: true
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }
                }

                Row {
                    width: parent.width
                    spacing: 8
                    visible: root.isSftp

                    M3TextField {
                        id: identityFileField
                        width: Math.max(120, parent.width - browseKeyButton.width - 8)
                        label: qsTr("私钥文件（可选）")
                        placeholder: qsTr("例如 ~/.ssh/id_ed25519")
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }

                    M3Button {
                        id: browseKeyButton
                        anchors.bottom: parent.bottom
                        size: "md"
                        variant: "quiet"
                        label: qsTr("浏览…")
                        onClicked: root.browseIdentityFileRequested(identityFileField.text.trim())
                    }
                }

                Item {
                    id: rememberRow
                    width: parent.width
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
                    width: parent.width
                    visible: text !== ""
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

                Item {
                    width: parent.width
                    height: Theme.controlLg

                    M3Button {
                        id: testButton
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        size: "md"
                        variant: "quiet"
                        enabled: !root.testing && !root.saving
                        label: root.testing ? qsTr("测试中…") : qsTr("测试连接")
                        onClicked: root.requestTest()
                    }

                    M3Button {
                        id: submitButton
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        size: "md"
                        variant: "primary"
                        enabled: !root.testing && !root.saving
                        label: root.saving ? qsTr("保存中…")
                            : (root.isEditing ? qsTr("保存") : qsTr("连接"))
                        Accessible.defaultButton: true
                        onClicked: root.submit()
                    }

                    M3Button {
                        anchors.right: submitButton.left
                        anchors.rightMargin: 8
                        anchors.verticalCenter: parent.verticalCenter
                        size: "md"
                        variant: "quiet"
                        label: qsTr("取消")
                        onClicked: root.dismiss()
                    }
                }
            }
        }
    }

    component ProtocolButton: Rectangle {
        id: button

        property string protocol: ""
        property string label: ""

        readonly property bool selected: root.protocol === button.protocol
        readonly property bool hovered: protocolMouse.containsMouse

        width: Math.max(82, labelText.implicitWidth + 24)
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
}
