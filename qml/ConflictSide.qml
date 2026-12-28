pragma ComponentBehavior: Bound
import QtQuick

// One side of a transfer conflict: which entry, what kind, how big, when it was
// last written.
//
// The source card is plain and the target card is tinted with the accent,
// because the question the dialog asks is "does the one on the right give way
// to the one on the left" — the eye should land on the incumbent.
Rectangle {
    id: root

    property bool dark: true
    property color accent: Theme.accent
    property bool highlight: false
    property string heading: ""
    property string name: ""
    /// The glyph set's category name (`folder`, `file`, `link`, `other`).
    property string category: "file"
    /// Full path so image conflicts can show a thumbnail comparison.
    property string path: ""
    /// The two caption lines, already formatted by the command surface.
    property string detail: ""

    readonly property bool isImage: root.path !== "" && (
        root.category === "image"
        || /\.(png|jpe?g|webp|gif|bmp|svg|ico|tiff?|avif|heic|jxl)$/i.test(root.path))

    height: column.implicitHeight + 20
    radius: Theme.radiusMd
    color: root.highlight
        ? Qt.rgba(root.accent.r, root.accent.g, root.accent.b, root.dark ? 0.16 : 0.07)
        : (root.dark ? Theme.hover : Theme.chrome)
    border.width: 1
    border.color: root.highlight
        ? Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.45)
        : Theme.hairline

    Column {
        id: column
        x: 10
        y: 10
        width: parent.width - 20
        spacing: 4

        Text {
            width: parent.width
            text: root.heading
            color: Theme.inkSecondary
            font.pixelSize: Theme.typeMicro
            elide: Text.ElideRight
        }

        Rectangle {
            width: parent.width
            height: 96
            visible: root.isImage
            radius: Theme.radiusSm
            color: root.dark ? Theme.surfaceContainer : Theme.field
            border.width: 1
            border.color: Theme.hairline
            clip: true

            Image {
                anchors.fill: parent
                anchors.margins: 4
                source: root.isImage
                    ? "image://thumbnail/" + encodeURIComponent(root.path) + "?size=160"
                    : ""
                fillMode: Image.PreserveAspectFit
                asynchronous: true
                Accessible.ignored: true
            }
        }

        Row {
            width: parent.width
            height: 16
            spacing: 6

            FileIcon {
                anchors.verticalCenter: parent.verticalCenter
                edge: 16
                category: root.category
                Accessible.ignored: true
            }

            Text {
                id: nameText
                anchors.verticalCenter: parent.verticalCenter
                width: Math.min(implicitWidth, parent.width - 22)
                text: root.name
                color: Theme.ink
                font.pixelSize: Theme.typeCaption
                font.weight: Font.Medium
                elide: Text.ElideMiddle
            }
        }

        Text {
            width: parent.width
            text: root.detail
            color: Theme.inkSecondary
            font.pixelSize: Theme.typeMicro
            lineHeight: Theme.leadingBody
            wrapMode: Text.WordWrap
        }
    }
}
