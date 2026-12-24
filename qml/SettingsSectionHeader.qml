pragma ComponentBehavior: Bound
import QtQuick

// Primary-tinted section label above a `SettingsCard`.
Item {
    property alias text: sectionLabel.text

    width: parent ? parent.width : 0
    height: 44

    Text {
        id: sectionLabel
        x: 16
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 10
        color: Theme.readableInk(Theme.inset, Theme.accent)
        font.pixelSize: Theme.typeRow
        font.weight: Theme.weightEmphasis
        textFormat: Text.PlainText
        Accessible.role: Accessible.Heading
        Accessible.name: text
    }
}
