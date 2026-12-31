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
    readonly property bool browseMode: root.mode === "browse"
    readonly property bool unlockVolumeMode: root.mode === "unlockVolume"
    readonly property string heading: root.compressMode
        ? qsTr("设置压缩包密码")
        : (root.unlockVolumeMode
            ? qsTr("解锁加密卷")
            : (root.browseMode ? qsTr("打开加密压缩包") : qsTr("解压加密压缩包")))
    readonly property string description: root.compressMode
        ? qsTr("为新的压缩包设置打开密码（AES-256 加密）。")
        : (root.unlockVolumeMode
            ? qsTr("“%1”已加密，请输入口令以解锁并挂载。").arg(root.archiveName)
            : (root.browseMode
                ? "“" + root.archiveName + qsTr("”已加密，请输入密码后浏览。")
                : "“" + root.archiveName + qsTr("”已加密，请输入密码后解压。")))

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
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (root.visible) {
                modalFrame.activateModal()
                passwordInput.focusInput()
            }
        })
    }

    function close(): void {
        passwordInput.text = ""
        confirmInput.text = ""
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

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(420, root.width - 48)
        panelHeight: Math.max(240, contentColumn.implicitHeight + 82)
        radius: Theme.radiusXl

        onScrimCanceled: {
            root.close()
            root.canceled()
        }
        onEscapePressed: {
            root.close()
            root.canceled()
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

            /// A password and its confirmation are one credential, so they
            /// share one connected group; the second field only exists while
            /// a new archive is being protected.
            M3FieldGroup {
                vertical: true

                M3TextField {
                    id: passwordInput
                    width: contentColumn.width
                    label: root.unlockVolumeMode ? qsTr("口令") : qsTr("密码")
                    password: true
                    accessibleName: root.unlockVolumeMode ? qsTr("加密卷口令") : qsTr("压缩包密码")
                    onAccepted: {
                        if (root.compressMode && confirmInput.text.length === 0) {
                            confirmInput.focusInput()
                            return
                        }
                        root.submit()
                    }
                }

                M3TextField {
                    id: confirmInput
                    visible: root.compressMode
                    width: contentColumn.width
                    label: qsTr("确认密码")
                    password: true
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

        M3Button {
            id: cancelButton
            anchors.right: submitButton.left
            anchors.rightMargin: 8
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            size: "lg"
            variant: "quiet"
            label: qsTr("取消")
            onClicked: {
                root.close()
                root.canceled()
            }
        }

        M3Button {
            id: submitButton
            anchors.right: parent.right
            anchors.rightMargin: 14
            anchors.bottom: parent.bottom
            anchors.bottomMargin: 14
            size: "lg"
            variant: "primary"
            label: root.compressMode ? qsTr("压缩")
                : (root.unlockVolumeMode ? qsTr("解锁")
                    : (root.browseMode ? qsTr("打开") : qsTr("解压")))
            onClicked: root.submit()
        }
    }
}
