pragma ComponentBehavior: Bound
import QtQuick
import dae.m3 1.0

// The M3 Expressive / Material 2026 Wrapped loading indicator: a blob morphing
// through seven Material shapes while it rotates, not a spinner (see
// cpp/m3_items.cpp). Set `contained: true` for the circular `primaryContainer`
// backing recommended for region/overlay loading (48 dp default). Reduced
// motion holds one static shape.
LoadingIndicator {
    property bool contained: false

    color: contained ? Theme.inkOnPrimaryContainer : Theme.accent
    containerColor: contained ? Theme.primaryContainer : "transparent"
    reduceMotion: !Theme.motion
    implicitWidth: contained ? 48 : 24
    implicitHeight: contained ? 48 : 24

    Accessible.role: Accessible.ProgressBar
    Accessible.name: qsTr("加载中")
}