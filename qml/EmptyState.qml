pragma ComponentBehavior: Bound
import QtQuick

// The one empty state: an optional Expressive tonal glyph plate, an emphasized
// sentence, an optional quiet reason, and one or two shared `M3Button` actions
// (keyboard reachable, ink ripple, press morph).
Item {
    id: root

    property string title: ""
    property string hint: ""
    property string glyph: ""
    property string primaryLabel: ""
    property string secondaryLabel: ""

    signal primaryClicked()
    signal secondaryClicked()

    implicitWidth: content.implicitWidth
    implicitHeight: content.implicitHeight

    Column {
        id: content

        x: 24
        y: 24
        width: Math.max(0, Math.min(parent.width - 48, 440))
        spacing: 10

        Rectangle {
            visible: root.glyph !== ""
            width: 44
            height: 44
            radius: Theme.radiusSegOuter
            color: Theme.secondaryContainer

            Glyph {
                anchors.centerIn: parent
                width: 22
                height: 22
                kind: root.glyph
                tint: Theme.inkOnSecondaryContainer
            }
        }

        Text {
            width: parent.width
            visible: root.title !== ""
            text: root.title
            color: Theme.ink
            font.pixelSize: Theme.typeTitleLarge
            font.weight: Theme.weightEmphasis
            font.variableAxes: Theme.fontAxesHero
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
            lineHeight: Theme.leadingTight
        }

        Text {
            width: parent.width
            visible: root.hint !== ""
            text: root.hint
            color: Theme.inkTertiary
            font.pixelSize: Theme.typeCaption
            textFormat: Text.PlainText
            wrapMode: Text.Wrap
            lineHeight: Theme.leadingBody
        }

        Item {
            width: 1
            height: 2
            visible: actions.visible
        }

        Row {
            id: actions

            spacing: Theme.space100
            visible: root.primaryLabel !== "" || root.secondaryLabel !== ""

            M3Button {
                visible: root.primaryLabel !== ""
                variant: "tonal"
                size: "lg"
                label: root.primaryLabel
                onClicked: root.primaryClicked()
            }

            M3Button {
                visible: root.secondaryLabel !== ""
                variant: "text"
                size: "lg"
                label: root.secondaryLabel
                onClicked: root.secondaryClicked()
            }
        }
    }
}
