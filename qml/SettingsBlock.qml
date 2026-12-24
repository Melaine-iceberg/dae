pragma ComponentBehavior: Bound
import QtQuick

// Free-form segment inside a `SettingsCard`. Setting `segmentJoin: true` folds
// this block into the card segment directly above it.
Column {
    property bool segmentJoin: false

    width: parent ? parent.width : 0
    topPadding: segmentJoin ? 0 : 16
    bottomPadding: 16
    spacing: 12
}
