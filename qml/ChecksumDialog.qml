pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Dual-mode batch checksum tool:
// - "verify": verify a `.sha256`/`.md5`/`.sha1` manifest against sibling files
// - "generate": generate a standard `.sha256` / `.md5` / `.sha1` manifest
FocusScope {
    id: root

    property bool dark: true
    property color accent: Theme.accent

    /// "verify" | "generate"
    property string mode: "verify"
    property string manifestPath: ""
    property list<string> targets: []
    property string targetDir: ""
    property string algorithm: "sha256"
    property string outputName: "checksums.sha256"
    property string lastGeneratedPath: ""
    property var verifyResult: ({})
    property string statusNote: ""

    readonly property color textColor: Theme.ink
    readonly property color mutedColor: Theme.inkSecondary
    readonly property color hairline: Theme.hairline
    readonly property var rows: root.verifyResult && Array.isArray(root.verifyResult.rows)
        ? root.verifyResult.rows : []

    signal closed()

    visible: false
    z: 1010
    focus: visible

    Accessible.role: Accessible.Dialog
    Accessible.name: root.mode === "verify" ? qsTr("校验文件清单") : qsTr("生成校验清单")

    Connections {
        target: ChecksumBridge

        function onVerifyJsonChanged() {
            try {
                root.verifyResult = JSON.parse(ChecksumBridge.verifyJson)
            } catch (error) {
                root.verifyResult = ({})
            }
        }

        function onGenerated(outputPath, count) {
            root.lastGeneratedPath = outputPath
            root.statusNote = qsTr("已生成校验文件（共 %1 项）：%2").arg(count).arg(outputPath)
        }
    }

    function baseNameOf(path: string): string {
        const parts = String(path).split(/[\\/]/)
        return parts.length > 0 ? parts[parts.length - 1] : path
    }

    function openVerify(path: string): void {
        root.mode = "verify"
        root.manifestPath = path
        root.verifyResult = ({})
        root.statusNote = ""
        root.visible = true
        modalFrame.activateModal()
        ChecksumBridge.verify(path)
    }

    function openGenerate(paths: list<string>, directory: string): void {
        root.mode = "generate"
        root.targets = paths
        root.targetDir = directory
        root.algorithm = "sha256"
        root.lastGeneratedPath = ""
        root.statusNote = ""
        if (paths.length === 1)
            root.outputName = root.baseNameOf(paths[0]) + ".sha256"
        else
            root.outputName = "checksums.sha256"
        outputNameInput.text = root.outputName
        root.visible = true
        modalFrame.activateModal()
        Qt.callLater(function () {
            if (root.visible && root.mode === "generate")
                outputNameInput.forceActiveFocus()
        })
    }

    function switchAlgorithm(algo: string): void {
        root.algorithm = algo
        const current = outputNameInput.text.trim()
        const stripped = current.replace(/\.(sha256|md5|sha1)$/i, "")
        root.outputName = (stripped !== "" ? stripped : "checksums") + "." + algo
        outputNameInput.text = root.outputName
    }

    function close(): void {
        if (ChecksumBridge.busy)
            ChecksumBridge.cancel()
        root.visible = false
        root.closed()
    }

    function copyReport(): void {
        const lines = [
            "Manifest: " + root.manifestPath,
            ChecksumBridge.summaryText,
            ""
        ]
        for (let i = 0; i < root.rows.length; i += 1) {
            const r = root.rows[i]
            let line = "[" + String(r.status).toUpperCase() + "] " + r.file
            if (r.status === "mismatch")
                line += " (expected=" + r.expected + ", actual=" + r.actual + ")"
            else if (r.error)
                line += " (" + r.error + ")"
            lines.push(line)
        }
        if (Workspace.copyText(lines.join("\n")))
            root.statusNote = qsTr("校验报告已复制到剪贴板")
    }

    function startGenerate(): void {
        const name = outputNameInput.text.trim()
        if (name === "" || root.targetDir === "" || root.targets.length === 0)
            return
        const sep = root.targetDir.endsWith("/") || root.targetDir.endsWith("\\") ? "" : "/"
        ChecksumBridge.generate(root.targets, root.algorithm, root.targetDir + sep + name)
    }

    function statusLabel(st: string): string {
        if (st === "matched") return qsTr("通过")
        if (st === "mismatch") return qsTr("不匹配")
        if (st === "missing") return qsTr("缺失")
        return qsTr("错误")
    }

    function statusColor(st: string): color {
        if (st === "matched") return Theme.success
        if (st === "missing") return Theme.warning
        return Theme.danger
    }

    ModalOverlay {
        id: modalFrame
        anchors.fill: parent
        active: root.visible
        dark: root.dark
        accessibleTitle: root.Accessible.name
        panelWidth: Math.min(680, root.width - 40)
        panelHeight: root.mode === "verify" ? Math.min(600, root.height - 48) : 290
        radius: Theme.radiusXl

        onScrimCanceled: root.close()
        onEscapePressed: root.close()

        Column {
            id: bodyCol
            anchors.fill: parent
            anchors.margins: 18
            spacing: 0

            DialogHeader {
                width: parent.width
                title: root.mode === "verify" ? qsTr("批量校验哈希") : qsTr("生成校验清单")
                subtitle: root.mode === "verify"
                    ? root.manifestPath
                    : qsTr("为选中的 %1 项计算并保存校验和文件").arg(root.targets.length)
                onCloseRequested: root.close()
            }

            Item { width: 1; height: 12 }

            // ---- Generate Form -------------------------------------------
            Column {
                width: parent.width
                spacing: 10
                visible: root.mode === "generate"

                Row {
                    spacing: 8

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("算法：")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    Repeater {
                        model: [
                            { id: "sha256", label: "SHA-256 (.sha256)" },
                            { id: "md5", label: "MD5 (.md5)" },
                            { id: "sha1", label: "SHA-1 (.sha1)" }
                        ]

                        delegate: Rectangle {
                            id: algoChip
                            required property var modelData
                            width: algoText.implicitWidth + 18
                            height: Theme.controlMd
                            radius: Theme.radiusSm
                            color: root.algorithm === algoChip.modelData.id
                                ? Theme.selection
                                : (algoMouse.containsMouse ? Theme.hover : Theme.surface)
                            border.width: 1
                            border.color: root.algorithm === algoChip.modelData.id
                                ? root.accent : root.hairline

                            Text {
                                id: algoText
                                anchors.centerIn: parent
                                text: algoChip.modelData.label
                                color: root.textColor
                                font.pixelSize: Theme.typeMicro
                            }

                            MouseArea {
                                id: algoMouse
                                Accessible.role: Accessible.Button
                                Accessible.name: algoChip.modelData.label
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.switchAlgorithm(algoChip.modelData.id)
                            }
                        }
                    }
                }

                Row {
                    width: parent.width
                    spacing: 10

                    Text {
                        anchors.verticalCenter: parent.verticalCenter
                        text: qsTr("输出文件名：")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    Rectangle {
                        width: Math.max(180, parent.width - 104)
                        height: Theme.controlMd
                        radius: Theme.radiusSm
                        color: Theme.field
                        border.width: outputNameInput.activeFocus ? 1.5 : 1
                        border.color: outputNameInput.activeFocus ? root.accent : root.hairline

                        TextInput {
                            id: outputNameInput
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            verticalAlignment: TextInput.AlignVCenter
                            color: root.textColor
                            selectionColor: root.accent
                            selectedTextColor: Theme.inkOnAccent
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeCaption
                            clip: true
                            Accessible.role: Accessible.EditableText
                            Accessible.name: qsTr("输出文件名")
                            Keys.onReturnPressed: root.startGenerate()
                            Keys.onEnterPressed: root.startGenerate()
                        }
                    }
                }
            }

            // ---- Status / Progress ---------------------------------------
            Text {
                width: parent.width
                text: ChecksumBridge.error !== ""
                    ? ChecksumBridge.error
                    : (root.statusNote !== "" ? root.statusNote : ChecksumBridge.summaryText)
                color: ChecksumBridge.error !== "" ? Theme.danger : root.mutedColor
                font.pixelSize: Theme.typeMicro
                elide: Text.ElideMiddle
            }

            Item { width: 1; height: 6 }

            M3Progress {
                width: parent.width
                visible: ChecksumBridge.busy
                indeterminate: ChecksumBridge.progressTotal <= 0
                value: ChecksumBridge.progressTotal > 0
                    ? Math.min(1, ChecksumBridge.progressDone / ChecksumBridge.progressTotal)
                    : 0
            }

            Item { width: 1; height: root.mode === "verify" ? 8 : 12 }

            // ---- Verify Results Table ------------------------------------
            Rectangle {
                visible: root.mode === "verify"
                width: parent.width
                height: Math.max(180, bodyCol.height - y - 48)
                radius: Theme.radiusSm
                color: Theme.field
                border.width: 1
                border.color: root.hairline
                clip: true

                ListView {
                    id: verifyList
                    anchors.fill: parent
                    anchors.margins: 4
                    model: root.rows
                    clip: true
                    reuseItems: true
                    spacing: 2
                    boundsBehavior: Flickable.StopAtBounds

                    delegate: Item {
                        id: vRow
                        required property var modelData
                        width: verifyList.width
                        height: vRow.modelData.status === "mismatch" || vRow.modelData.error !== ""
                            ? 44 : 28

                        Rectangle {
                            anchors.fill: parent
                            radius: Theme.radiusSm
                            color: Theme.surface
                        }

                        Rectangle {
                            id: badge
                            x: 8
                            y: 6
                            width: badgeText.implicitWidth + 12
                            height: 18
                            radius: Theme.radiusSm
                            color: root.statusColor(vRow.modelData.status)
                            opacity: 0.16
                        }

                        Text {
                            id: badgeText
                            x: 14
                            y: 7
                            text: root.statusLabel(vRow.modelData.status)
                            color: root.statusColor(vRow.modelData.status)
                            font.pixelSize: Theme.typeMicro
                            font.weight: Font.Medium
                        }

                        Text {
                            anchors.left: badge.right
                            anchors.leftMargin: 8
                            anchors.right: algoTag.left
                            anchors.rightMargin: 8
                            y: 7
                            text: vRow.modelData.file
                            color: root.textColor
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideMiddle
                            textFormat: Text.PlainText
                        }

                        Text {
                            id: algoTag
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            y: 7
                            text: vRow.modelData.algorithm
                            color: Theme.inkTertiary
                            font.pixelSize: Theme.typeMicro
                        }

                        Text {
                            visible: vRow.modelData.status === "mismatch" || vRow.modelData.error !== ""
                            x: 10
                            y: 25
                            width: parent.width - 20
                            text: vRow.modelData.status === "mismatch"
                                ? qsTr("期望 %1 · 实际 %2")
                                    .arg(String(vRow.modelData.expected).substring(0, 16) + "…")
                                    .arg(String(vRow.modelData.actual).substring(0, 16) + "…")
                                : (vRow.modelData.error || "")
                            color: Theme.danger
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideRight
                        }
                    }
                }
            }

            Item { width: 1; height: 10 }

            // ---- Footer --------------------------------------------------
            Row {
                width: parent.width
                height: Theme.controlLg
                spacing: 8

                Item {
                    width: Math.max(0, parent.width - 240)
                    height: 1
                }

                Rectangle {
                    visible: root.mode === "verify" && root.rows.length > 0
                    width: 96
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: copyRepMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("复制报告")
                        color: root.textColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: copyRepMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("复制报告")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.copyReport()
                    }
                }

                Rectangle {
                    visible: root.mode === "generate" && root.lastGeneratedPath !== ""
                    width: 88
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: verifyGenMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.accent

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("立即校验")
                        color: root.accent
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: verifyGenMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("立即校验")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.openVerify(root.lastGeneratedPath)
                    }
                }

                Rectangle {
                    visible: root.mode === "generate"
                    width: 96
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: ChecksumBridge.busy ? Theme.inset
                        : (genMouse.containsMouse ? Theme.accentHover : root.accent)

                    Text {
                        anchors.centerIn: parent
                        text: ChecksumBridge.busy ? qsTr("生成中…") : qsTr("生成清单")
                        color: ChecksumBridge.busy ? root.mutedColor : Theme.inkOnAccent
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: genMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("生成清单")
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: !ChecksumBridge.busy
                        onClicked: root.startGenerate()
                    }
                }

                Rectangle {
                    width: 72
                    height: Theme.controlMd
                    anchors.verticalCenter: parent.verticalCenter
                    radius: Theme.radiusSm
                    color: closeMouse.containsMouse ? Theme.hover : "transparent"
                    border.width: 1
                    border.color: root.hairline

                    Text {
                        anchors.centerIn: parent
                        text: qsTr("关闭")
                        color: root.mutedColor
                        font.pixelSize: Theme.typeCaption
                    }

                    MouseArea {
                        id: closeMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTr("关闭")
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.close()
                    }
                }
            }
        }
    }
}
