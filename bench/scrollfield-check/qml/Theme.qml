pragma Singleton
import QtQuick

// A stand-in for `qml/Theme.qml` so the scroll-field check runs without the
// Rust singletons (`Appearance`, `Workspace`) the real one reads. Only the
// tokens `ScrollField.qml` touches are defined, at their light-theme values.
QtObject {
    readonly property color ink: "#1a1a1a"
    readonly property color inkSecondary: "#5f6368"
    readonly property color accent: "#0b57d0"
    readonly property color field: "#edf2fa"
    readonly property color outlineVariant: "#c4c7c5"
    readonly property int radiusSm: 6
    readonly property int controlLg: 32
    readonly property int typeBody: 13
    readonly property int typeMicro: 11
    readonly property bool motion: false
    readonly property var springSpatialFast: 1
    readonly property var dampSpatialFast: 1
}
