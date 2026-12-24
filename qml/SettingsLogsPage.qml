pragma ComponentBehavior: Bound
import QtQuick
import dae 1.0

// Diagnostics / logs page extracted from `SettingsPanel.qml`.
Flickable {
    id: logsPage

    contentWidth: width
    contentHeight: logsColumn.implicitHeight + 48
    clip: true
    flickableDirection: Flickable.VerticalFlick
    boundsBehavior: Flickable.StopAtBounds

    Column {
        id: logsColumn
        x: 24
        y: 20
        width: Math.min(Theme.readingMaxWidth, Math.max(320, logsPage.width - 48))
        spacing: 0

        SettingsPageHeader {
            title: qsTr("日志")
            glyph: "text"
        }

        SettingsSectionHeader {
            text: qsTr("诊断文件")
        }

        SettingsCard {
            SettingsBlock {
                spacing: 10

                Text {
                    text: qsTr("日志目录")
                    color: Theme.ink
                    font.pixelSize: Theme.typeBody
                    font.weight: Theme.weightStrong
                }

                Rectangle {
                    width: parent.width
                    height: Theme.controlLg + 4
                    radius: Theme.radiusMd
                    color: Theme.surfaceContainer

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        verticalAlignment: Text.AlignVCenter
                        text: Workspace.logDirectory
                        color: Theme.ink
                        font.pixelSize: Theme.typeRow
                        font.family: Theme.monoFamily
                        elide: Text.ElideMiddle
                    }
                }

                M3Button {
                    variant: "primary"
                    size: "lg"
                    glyph: "external"
                    label: qsTr("打开日志目录")
                    onClicked: Workspace.openLogDirectory()
                }
            }

            SettingsBlock {
                spacing: 10

                Text {
                    text: qsTr("崩溃转储")
                    color: Theme.ink
                    font.pixelSize: Theme.typeBody
                    font.weight: Theme.weightStrong
                }

                Rectangle {
                    width: parent.width
                    height: Theme.controlLg + 4
                    radius: Theme.radiusMd
                    color: Theme.surfaceContainer

                    Text {
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 12
                        verticalAlignment: Text.AlignVCenter
                        text: Workspace.crashDumpDirectory
                        color: Theme.ink
                        font.pixelSize: Theme.typeRow
                        font.family: Theme.monoFamily
                        elide: Text.ElideMiddle
                    }
                }

                M3Button {
                    variant: "quiet"
                    size: "lg"
                    glyph: "external"
                    label: qsTr("打开崩溃转储目录")
                    onClicked: Workspace.openCrashDumpDirectory()
                }
            }
        }
    }
}
