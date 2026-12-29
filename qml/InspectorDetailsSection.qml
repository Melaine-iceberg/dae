pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0
import "Localize.js" as Localize

// Single-entry metadata, checksum verification card, tag pills, and action row
// extracted from `Inspector.qml`.
Column {
    id: singleDetails

    property var inspector: null
    property PreviewController controller: null
    property PropertiesController detailsController: null
    property bool mediaLoadError: false

    width: parent ? parent.width : 0
    spacing: 12

    function clearExpectedHash(): void {
        expectedHashInput.text = ""
    }

    component TextAction: Item {
        id: action

        property string label: ""
        property bool accent: false
        property bool chevron: false
        property bool available: true

        signal clicked()

        implicitWidth: actionRowText.implicitWidth + 2
        implicitHeight: Theme.controlMd
        opacity: action.available ? 1 : 0.4

        Accessible.role: Accessible.Button
        Accessible.name: action.label

        activeFocusOnTab: action.available || activeFocus
        Keys.onReturnPressed: action.clicked()
        Keys.onEnterPressed: action.clicked()
        Keys.onSpacePressed: action.clicked()

        Rectangle {
            anchors.fill: parent
            anchors.margins: -6
            visible: action.activeFocus
            color: "transparent"
            radius: Theme.radiusFull
            border.width: 2
            border.color: Theme.accent
        }

        Row {
            id: actionRowText
            anchors.verticalCenter: parent.verticalCenter
            spacing: 3

            Text {
                anchors.verticalCenter: parent.verticalCenter
                text: action.label
                color: action.accent
                    ? (actionMouse.containsMouse && action.available
                        ? Theme.accentHover : Theme.accent)
                    : (actionMouse.containsMouse && action.available
                        ? Theme.accent : Theme.ink)
                font.pixelSize: Theme.typeCaption
                textFormat: Text.PlainText
            }

            Glyph {
                anchors.verticalCenter: parent.verticalCenter
                width: 12
                height: 12
                visible: action.chevron
                kind: "chevron"
                tint: actionMouse.containsMouse && action.available
                    ? Theme.accent : (singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary)
            }
        }

        MouseArea {
            id: actionMouse
            anchors.fill: parent
            hoverEnabled: true
            enabled: action.available
            cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
            onClicked: action.clicked()
        }
    }

    Text {
        width: parent.width
        visible: singleDetails.mediaLoadError
        text: qsTranslate("Inspector", "当前构建不支持媒体播放")
        color: singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary
        font.pixelSize: Theme.typeCaption
        wrapMode: Text.Wrap
    }

    Text {
        width: parent.width
        visible: singleDetails.inspector !== null && singleDetails.controller !== null
            && (singleDetails.inspector.showsMedia || singleDetails.inspector.showsThumbnail)
            && singleDetails.controller.mediaText !== ""
        text: singleDetails.controller !== null ? Localize.message(singleDetails.controller.mediaText) : ""
        color: singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary
        font.pixelSize: Theme.typeCaption
        lineHeight: Theme.leadingBody
        wrapMode: Text.Wrap
    }

    Text {
        width: parent.width
        text: singleDetails.controller !== null && singleDetails.controller.name !== ""
            ? singleDetails.controller.name
            : (singleDetails.inspector !== null && singleDetails.inspector.paths.length === 1
                ? singleDetails.inspector.paths[0].split(/[\\/]/).pop() : "")
        color: singleDetails.inspector !== null ? singleDetails.inspector.textColor : Theme.ink
        font.family: Theme.uiFamily
        font.pixelSize: Theme.typeHeading
        font.weight: Font.Medium
        lineHeight: Theme.leadingTight
        wrapMode: Text.Wrap
    }

    Text {
        width: parent.width
        text: singleDetails.controller !== null ? singleDetails.controller.path : ""
        color: singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary
        font.family: Theme.monoFamily
        font.pixelSize: Theme.typeCaption
        elide: Text.ElideMiddle
        textFormat: Text.PlainText
    }

    Column {
        width: parent.width
        visible: singleDetails.controller !== null
            && singleDetails.controller.error === ""
            && singleDetails.controller.path !== ""

        Repeater {
            model: singleDetails.controller !== null && singleDetails.detailsController !== null && singleDetails.inspector !== null
                ? [
                    [qsTranslate("Inspector", "类型"), Localize.message(singleDetails.controller.kindText)],
                    [qsTranslate("Inspector", "大小"), singleDetails.controller.sizeText],
                    [qsTranslate("Inspector", "修改时间"), singleDetails.detailsController.modifiedText],
                    [qsTranslate("Inspector", "创建时间"), singleDetails.detailsController.createdText],
                    [qsTranslate("Inspector", "权限"), singleDetails.inspector.permissionSummary()],
                    [qsTranslate("Inspector", "所有者"), singleDetails.inspector.ownerSummary()],
                    [qsTranslate("Inspector", "数字签名"), singleDetails.inspector.signatureSummary()]
                ].filter(function (row) { return row[1] !== "" })
                : []

            InspectorMetaRow {
                width: singleDetails.width
                required property var modelData
                key: modelData[0]
                value: modelData[1]
            }
        }

        InspectorMetaRow {
            width: singleDetails.width
            visible: singleDetails.controller !== null && singleDetails.inspector !== null
                && !singleDetails.controller.isDirectory
                && !singleDetails.controller.remote
                && !singleDetails.inspector.plate
            key: qsTranslate("Inspector", "校验和")
            actionLabel: singleDetails.inspector !== null && singleDetails.inspector.verifyExpanded
                ? qsTranslate("Inspector", "收起")
                : (singleDetails.detailsController !== null && singleDetails.detailsController.hashDone
                    ? qsTranslate("Inspector", "查看")
                    : (singleDetails.detailsController !== null && singleDetails.detailsController.hashing
                        ? qsTranslate("Inspector", "计算中…") : qsTranslate("Inspector", "计算…")))
            onActionClicked: if (singleDetails.inspector !== null) singleDetails.inspector.toggleVerifyPanel()
        }
    }

    Rectangle {
        id: verifyCard
        width: parent.width
        visible: singleDetails.inspector !== null && singleDetails.controller !== null
            && singleDetails.inspector.verifyExpanded
            && singleDetails.controller.error === ""
            && singleDetails.controller.path !== ""
            && !singleDetails.controller.isDirectory
            && !singleDetails.controller.remote
            && !singleDetails.inspector.plate
        height: visible ? verifyColumn.implicitHeight + 20 : 0
        radius: Theme.radiusSm
        color: singleDetails.inspector !== null ? singleDetails.inspector.wellColor : Theme.surfaceContainerLowest
        border.width: Theme.ruleWidth(1)
        border.color: singleDetails.inspector !== null ? singleDetails.inspector.hairline : Theme.hairline

        Column {
            id: verifyColumn
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 10
            spacing: 8

            Row {
                width: parent.width
                spacing: 8

                Text {
                    width: Math.max(0, parent.width - hashActionLink.width - 8)
                    anchors.verticalCenter: parent.verticalCenter
                    text: singleDetails.detailsController !== null && singleDetails.detailsController.hashDone
                        ? qsTranslate("Inspector", "校验值（点击复制）")
                        : (singleDetails.detailsController !== null && singleDetails.detailsController.hashing
                            ? qsTranslate("Inspector", "正在计算校验值…")
                            : qsTranslate("Inspector", "MD5 / SHA-1 / SHA-256"))
                    color: singleDetails.inspector !== null ? singleDetails.inspector.mutedColor : Theme.inkSecondary
                    font.pixelSize: Theme.typeMicro
                    elide: Text.ElideRight
                }

                TextAction {
                    id: hashActionLink
                    anchors.verticalCenter: parent.verticalCenter
                    label: singleDetails.detailsController !== null && singleDetails.detailsController.hashing
                        ? qsTranslate("Inspector", "取消")
                        : (singleDetails.detailsController !== null && singleDetails.detailsController.hashDone
                            ? qsTranslate("Inspector", "重算") : qsTranslate("Inspector", "开始"))
                    accent: singleDetails.detailsController === null || !singleDetails.detailsController.hashing
                    onClicked: {
                        if (singleDetails.detailsController === null)
                            return
                        if (singleDetails.detailsController.hashing)
                            singleDetails.detailsController.cancelHashing()
                        else
                            singleDetails.detailsController.startHashing()
                    }
                }
            }

            Rectangle {
                width: parent.width
                height: 3
                radius: height / 2
                visible: singleDetails.detailsController !== null && singleDetails.detailsController.hashing
                color: Theme.hairline

                Rectangle {
                    height: parent.height
                    radius: parent.radius
                    width: singleDetails.detailsController !== null ? parent.width * singleDetails.detailsController.hashProgress : 0
                    color: singleDetails.inspector !== null ? singleDetails.inspector.accent : Theme.accent
                }
            }

            Text {
                width: parent.width
                visible: singleDetails.detailsController !== null && singleDetails.detailsController.hashError !== ""
                text: singleDetails.detailsController !== null ? Localize.message(singleDetails.detailsController.hashError) : ""
                color: Theme.danger
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }

            Repeater {
                model: singleDetails.detailsController !== null
                    ? [
                        { alg: "MD5", val: singleDetails.detailsController.hashMd5 },
                        { alg: "SHA-1", val: singleDetails.detailsController.hashSha1 },
                        { alg: "SHA-256", val: singleDetails.detailsController.hashSha256 }
                    ]
                    : []

                delegate: Item {
                    id: hashLine
                    required property var modelData
                    width: verifyColumn.width
                    height: hashLineCol.implicitHeight + 4
                    visible: (singleDetails.detailsController !== null && singleDetails.detailsController.hashDone) || modelData.val !== ""

                    Column {
                        id: hashLineCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        spacing: 2

                        Row {
                            width: parent.width
                            Text {
                                id: algNameText
                                text: hashLine.modelData.alg
                                color: singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary
                                font.pixelSize: Theme.typeMicro
                            }
                            Item {
                                width: Math.max(0, parent.width - algNameText.implicitWidth
                                    - algCopyHint.implicitWidth)
                                height: 1
                            }
                            Text {
                                id: algCopyHint
                                text: singleDetails.inspector !== null && singleDetails.inspector.copiedAlgorithm === hashLine.modelData.alg
                                    ? qsTranslate("Inspector", "已复制")
                                    : (hashCopyMouse.containsMouse && hashLine.modelData.val !== ""
                                        ? qsTranslate("Inspector", "复制") : "")
                                color: singleDetails.inspector !== null && singleDetails.inspector.copiedAlgorithm === hashLine.modelData.alg
                                    ? Theme.success : (singleDetails.inspector !== null ? singleDetails.inspector.accent : Theme.accent)
                                font.pixelSize: Theme.typeMicro
                            }
                        }

                        Text {
                            width: parent.width
                            text: hashLine.modelData.val !== "" ? hashLine.modelData.val : "—"
                            color: singleDetails.inspector !== null ? singleDetails.inspector.textColor : Theme.ink
                            font.family: Theme.monoFamily
                            font.pixelSize: Theme.typeMicro
                            elide: Text.ElideMiddle
                            textFormat: Text.PlainText
                        }
                    }

                    MouseArea {
                        id: hashCopyMouse
                        Accessible.role: Accessible.Button
                        Accessible.name: qsTranslate("Inspector", "复制 %1 校验值").arg(hashLine.modelData.alg)
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: hashLine.modelData.val !== ""
                        cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        onClicked: if (singleDetails.inspector !== null) singleDetails.inspector.copyChecksum(hashLine.modelData.alg, hashLine.modelData.val)
                    }
                }
            }

            M3TextField {
                id: expectedHashInput
                width: parent.width
                fieldHeight: Theme.controlSm
                mono: true
                accessibleName: qsTranslate("Inspector", "期望的校验值")
                placeholder: qsTranslate("Inspector", "粘贴期望的 MD5 / SHA-1 / SHA-256 比对")
                onEdited: if (singleDetails.inspector !== null) singleDetails.inspector.expectedHash = expectedHashInput.text
            }

            Text {
                width: parent.width
                visible: singleDetails.inspector !== null && singleDetails.inspector.expectedHash.trim() !== ""
                text: {
                    if (singleDetails.inspector === null || singleDetails.detailsController === null
                            || singleDetails.inspector.expectedHash.trim() === "")
                        return ""
                    if (!singleDetails.detailsController.hashDone)
                        return qsTranslate("Inspector", "计算完成后自动比对")
                    if (singleDetails.inspector.expectedMatches)
                        return qsTranslate("Inspector", "与 %1 校验值一致").arg(singleDetails.inspector.expectedMatch)
                    return qsTranslate("Inspector", "与任何校验值都不匹配")
                }
                color: singleDetails.inspector !== null && singleDetails.inspector.expectedMatches ? Theme.success
                    : (singleDetails.detailsController !== null && singleDetails.detailsController.hashDone
                        ? Theme.danger
                        : (singleDetails.inspector !== null ? singleDetails.inspector.mutedColor : Theme.inkSecondary))
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }

            Text {
                width: parent.width
                visible: singleDetails.detailsController !== null && singleDetails.detailsController.signatureDetail !== ""
                text: singleDetails.detailsController !== null ? Localize.message(singleDetails.detailsController.signatureDetail) : ""
                color: singleDetails.detailsController !== null && singleDetails.detailsController.signatureStatus === "valid"
                    ? Theme.success : (singleDetails.inspector !== null ? singleDetails.inspector.faintColor : Theme.inkTertiary)
                font.pixelSize: Theme.typeMicro
                wrapMode: Text.Wrap
            }
        }
    }

    InspectorTagFlow {
        inspector: singleDetails.inspector
    }

    Text {
        width: parent.width
        visible: singleDetails.controller !== null && singleDetails.controller.error !== ""
        text: singleDetails.controller !== null ? Localize.message(singleDetails.controller.error) : ""
        color: Theme.danger
        font.pixelSize: Theme.typeCaption
        wrapMode: Text.Wrap
    }

    Row {
        id: actionRow
        width: parent.width
        height: Theme.controlLg
        spacing: Theme.space100
        visible: singleDetails.controller !== null && singleDetails.inspector !== null
            && singleDetails.controller.path !== "" && !singleDetails.inspector.plate
        enabled: singleDetails.controller !== null && !singleDetails.controller.loading
        opacity: singleDetails.controller !== null && singleDetails.controller.loading ? 0.4 : 1

        M3Button {
            id: openAction
            variant: "tonal"
            size: "md"
            label: singleDetails.controller !== null && singleDetails.controller.isDirectory
                ? qsTranslate("Inspector", "打开文件夹")
                : (singleDetails.inspector !== null && singleDetails.controller !== null
                    && singleDetails.inspector.showsArchive && singleDetails.controller.archiveBrowsable
                    && !singleDetails.inspector.remote
                    ? qsTranslate("Inspector", "浏览压缩包")
                    : (singleDetails.inspector !== null && singleDetails.inspector.remote
                        ? qsTranslate("Inspector", "远程文件") : qsTranslate("Inspector", "打开")))
            enabled: singleDetails.inspector !== null && singleDetails.controller !== null
                && (!singleDetails.inspector.remote || singleDetails.controller.isDirectory)
            onClicked: if (singleDetails.inspector !== null && singleDetails.controller !== null) singleDetails.inspector.openRequested(singleDetails.controller.path, singleDetails.controller.isDirectory)
        }

        M3Button {
            id: revealAction
            variant: "outlined"
            size: "md"
            label: qsTranslate("Inspector", "定位")
            enabled: singleDetails.inspector !== null && !singleDetails.inspector.remote
            onClicked: if (singleDetails.controller !== null) Workspace.reveal(singleDetails.controller.path)
        }

        Item {
            width: Math.max(0, actionRow.width - openAction.width
                - revealAction.width - propertiesAction.width
                - actionRow.spacing * 3)
            height: 1
        }

        M3Button {
            id: propertiesAction
            variant: "text"
            size: "md"
            label: qsTranslate("Inspector", "全部属性")
            trailingGlyph: "chevron"
            onClicked: if (singleDetails.inspector !== null && singleDetails.controller !== null) singleDetails.inspector.propertiesRequested(singleDetails.controller.path)
        }
    }
}
