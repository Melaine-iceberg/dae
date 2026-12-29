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
    /// Parsed remotes from `rclone.conf`.
    property var rcloneRemotes: []
    property bool rclonePasswordObscured: false
    property bool s3UseTls: true
    property bool s3PathStyle: true

    readonly property bool isEditing: root.editingId !== ""
    readonly property bool isSftp: root.protocol === "sftp"
    readonly property bool isS3: root.protocol === "s3"
    readonly property bool keepExistingPassword: root.isEditing
        && root.hasSavedPassword && passField.text === ""

    signal testRequested(string protocol, string host, string port, string username,
                         string password, string identityFile, string region, string bucket,
                         bool useTls, bool pathStyle, string previousId,
                         bool keepExistingPassword)
    signal saveRequested(string protocol, string host, string port, string username,
                         string password, bool remember, string identityFile,
                         string region, string bucket, bool useTls, bool pathStyle,
                         string previousId, bool keepExistingPassword)
    signal browseIdentityFileRequested(string currentPath)
    signal browseRcloneConfigRequested()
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
        if (root.protocol === "s3")
            return root.s3UseTls ? "443" : "9000"
        return "445"
    }

    function loadRcloneRemotes(path: string): void {
        try {
            const raw = path !== undefined && path !== ""
                ? Workspace.rcloneRemotesFromFileJson(path)
                : Workspace.rcloneRemotesJson()
            const parsed = JSON.parse(raw)
            root.rcloneRemotes = Array.isArray(parsed) ? parsed : []
        } catch (error) {
            root.rcloneRemotes = []
        }
    }

    function applyRcloneRemote(entry: var): void {
        if (!entry)
            return
        root.protocol = String(entry.protocol || "s3")
        hostField.text = String(entry.host || "")
        portField.text = entry.port !== undefined && entry.port !== null ? String(entry.port) : ""
        userField.text = String(entry.username || "")
        passField.text = String(entry.password || "")
        identityFileField.text = String(entry.identityFile || "")
        s3RegionField.text = String(entry.region || "")
        s3BucketField.text = String(entry.bucket || "")
        root.s3UseTls = entry.useTls !== false
        root.s3PathStyle = entry.pathStyle !== false
        root.rclonePasswordObscured = entry.passwordObscured === true
        root.selectedProxyJump = ""
        root.clearStatus()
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
        s3RegionField.text = ""
        s3BucketField.text = ""
        root.s3UseTls = true
        root.s3PathStyle = true
        root.rclonePasswordObscured = false
        root.remember = true
        root.testing = false
        root.saving = false
        root.testOk = false
        root.testMessage = ""
        root.errorText = ""
    }

    function present(): void {
        root.loadSshHosts()
        root.loadRcloneRemotes("")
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
            s3RegionField.text = String(details.region || "")
            s3BucketField.text = String(details.bucket || "")
            root.s3UseTls = details.useTls !== false
            root.s3PathStyle = details.pathStyle !== false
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
            root.isS3 ? s3RegionField.text.trim() : "",
            root.isS3 ? s3BucketField.text.trim() : "",
            root.s3UseTls,
            root.s3PathStyle,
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
            root.isS3 ? s3RegionField.text.trim() : "",
            root.isS3 ? s3BucketField.text.trim() : "",
            root.s3UseTls,
            root.s3PathStyle,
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
                        ProtocolButton { protocol: "s3"; label: "S3 / R2" }
                    }
                }

                Column {
                    width: parent.width
                    spacing: 6

                    Row {
                        width: parent.width
                        spacing: 8

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: root.rcloneRemotes.length > 0
                                ? qsTr("从 rclone.conf 填入") : qsTr("rclone 配置")
                            color: Theme.inkTertiary
                            font.pixelSize: Theme.typeMicro
                        }

                        Item {
                            width: Math.max(4, parent.width - 210)
                            height: 1
                        }

                        M3Button {
                            size: "sm"
                            variant: "text"
                            label: qsTr("导入 rclone.conf…")
                            onClicked: root.browseRcloneConfigRequested()
                        }
                    }

                    Flickable {
                        width: parent.width
                        height: Theme.controlSm + 4
                        visible: root.rcloneRemotes.length > 0
                        contentWidth: rcloneRow.implicitWidth
                        contentHeight: height
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        flickableDirection: Flickable.HorizontalFlick

                        Row {
                            id: rcloneRow
                            spacing: 6

                            Repeater {
                                model: root.rcloneRemotes

                                delegate: M3Chip {
                                    required property var modelData
                                    label: String(modelData.name || modelData.host || "")
                                        + " (" + String(modelData.protocol || "").toUpperCase() + ")"
                                    tip: String(modelData.host || "")
                                    onClicked: root.applyRcloneRemote(modelData)
                                }
                            }
                        }
                    }

                    Text {
                        width: parent.width
                        visible: root.rclonePasswordObscured
                        text: qsTr("rclone.conf 中的密码已混淆，请手动重新输入密码。")
                        color: Theme.inkTertiary
                        font.pixelSize: Theme.typeMicro
                        wrapMode: Text.Wrap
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
                        label: root.isS3 ? qsTr("Endpoint 地址") : qsTr("服务器地址")
                        placeholder: root.isS3
                            ? qsTr("例如 s3.amazonaws.com 或 <id>.r2.cloudflarestorage.com")
                            : qsTr("例如 nas.local 或 192.168.1.10")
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
                        label: root.isS3 ? "Access Key ID" : qsTr("账号（可选）")
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }

                    M3TextField {
                        id: passField
                        width: (parent.width - 12) / 2
                        label: root.isS3 ? "Secret Access Key"
                            : (root.isSftp ? qsTr("密码或密钥口令") : qsTr("密码（可选）"))
                        placeholder: (root.isEditing && root.hasSavedPassword)
                            ? qsTr("留空则保留已保存密码") : ""
                        password: true
                        onEdited: root.clearStatus()
                        onAccepted: root.submit()
                    }
                }

                Column {
                    width: parent.width
                    spacing: 10
                    visible: root.isS3

                    Row {
                        width: parent.width
                        spacing: 12

                        M3TextField {
                            id: s3RegionField
                            width: (parent.width - 12) / 2
                            label: qsTr("区域 (Region)")
                            placeholder: "auto / us-east-1"
                            onEdited: root.clearStatus()
                            onAccepted: root.submit()
                        }

                        M3TextField {
                            id: s3BucketField
                            width: (parent.width - 12) / 2
                            label: qsTr("存储桶（可选）")
                            placeholder: qsTr("留空则列出全部桶")
                            onEdited: root.clearStatus()
                            onAccepted: root.submit()
                        }
                    }

                    Row {
                        width: parent.width
                        spacing: 10

                        M3Chip {
                            label: "HTTPS / TLS"
                            active: root.s3UseTls
                            onClicked: root.s3UseTls = !root.s3UseTls
                        }

                        M3Chip {
                            label: qsTr("Path-Style (MinIO / R2)")
                            active: root.s3PathStyle
                            onClicked: root.s3PathStyle = !root.s3PathStyle
                        }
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
