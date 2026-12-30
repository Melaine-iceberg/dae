pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Instant `/` in-memory directory filter bar extracted from `FileList.qml`.
Rectangle {
    id: bar

    property FileList fileList: null

    function setSeedAndFocus(seed: string): void {
        const initial = String(seed)
        if (instantFilterInput.text !== initial)
            instantFilterInput.text = initial
        Qt.callLater(function () {
            if (bar.fileList !== null && bar.fileList.instantFilterOpen) {
                instantFilterInput.forceActiveFocus()
                instantFilterInput.cursorPosition = instantFilterInput.text.length
            }
        })
    }

    function clearInput(): void {
        instantFilterInput.text = ""
    }

    visible: bar.fileList !== null && bar.fileList.searchModel === null && bar.fileList.model !== null
        && (bar.fileList.instantFilterOpen || bar.fileList.model.instantFilter !== "")
    anchors.left: parent ? parent.left : undefined
    anchors.right: parent ? parent.right : undefined
    anchors.bottom: parent ? parent.bottom : undefined
    anchors.margins: 12
    height: 36
    z: 35
    radius: Theme.radiusMd
    color: Theme.raised
    border.width: 1
    border.color: instantFilterInput.activeFocus ? Theme.accent : Theme.hairline

    Row {
        anchors.fill: parent
        anchors.leftMargin: 10
        anchors.rightMargin: 8
        spacing: 8

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: "/"
            color: Theme.accent
            font.family: Theme.monoFamily
            font.pixelSize: Theme.typeBody
            font.weight: Font.Bold
            Accessible.ignored: true
        }

        TextInput {
            id: instantFilterInput
            width: Math.max(80, parent.width - 140)
            anchors.verticalCenter: parent.verticalCenter
            color: bar.fileList !== null ? bar.fileList.textColor : Theme.ink
            selectionColor: Theme.accentSoft
            selectedTextColor: bar.fileList !== null ? bar.fileList.textColor : Theme.ink
            font.family: Theme.uiFamily
            font.pixelSize: Theme.typeBody
            clip: true
            Accessible.role: Accessible.EditableText
            Accessible.name: qsTranslate("FileList", "即时过滤当前目录")

            Text {
                anchors.fill: parent
                verticalAlignment: Text.AlignVCenter
                visible: instantFilterInput.text === ""
                text: qsTranslate("FileList", "即时过滤（支持文件名与拼音首字母）…")
                color: Theme.inkTertiary
                font.pixelSize: Theme.typeCaption
                elide: Text.ElideRight
                Accessible.ignored: true
            }

            onTextEdited: {
                if (bar.fileList !== null && bar.fileList.model !== null && bar.fileList.searchModel === null)
                    bar.fileList.model.setInstantFilter(text)
            }
            Keys.onEscapePressed: if (bar.fileList !== null) bar.fileList.closeInstantFilter()
            Keys.onReturnPressed: {
                if (bar.fileList === null)
                    return
                const idx = bar.fileList.cursorIndex()
                if (idx >= 0)
                    bar.fileList.handleActivate(idx)
                else
                    bar.fileList.takeFocus()
            }
            Keys.onEnterPressed: {
                if (bar.fileList === null)
                    return
                const idx = bar.fileList.cursorIndex()
                if (idx >= 0)
                    bar.fileList.handleActivate(idx)
                else
                    bar.fileList.takeFocus()
            }
            Keys.onDownPressed: {
                if (bar.fileList === null)
                    return
                bar.fileList.takeFocus()
                if (bar.fileList.model !== null && bar.fileList.model.loaded > 0 && bar.fileList.cursorIndex() < 0)
                    bar.fileList.model.selectOnly(0)
            }
        }

        Text {
            anchors.verticalCenter: parent.verticalCenter
            text: bar.fileList !== null && bar.fileList.model !== null
                ? qsTranslate("FileList", "%n 项", "", bar.fileList.model.loaded)
                : ""
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeMicro
            font.features: { "tnum": 1 }
            Accessible.ignored: true
        }

        Item {
            width: 24
            height: 24
            anchors.verticalCenter: parent.verticalCenter
            Accessible.role: Accessible.Button
            Accessible.name: qsTranslate("FileList", "关闭即时过滤")
            Accessible.onPressAction: if (bar.fileList !== null) bar.fileList.closeInstantFilter()

            Glyph {
                anchors.centerIn: parent
                kind: "close"
                width: 12
                height: 12
                tint: closeFilterMouse.containsMouse
                    ? (bar.fileList !== null ? bar.fileList.textColor : Theme.ink)
                    : Theme.inkTertiary
            }

            MouseArea {
                id: closeFilterMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                Accessible.ignored: true
                onClicked: if (bar.fileList !== null) bar.fileList.closeInstantFilter()
            }
        }
    }
}
