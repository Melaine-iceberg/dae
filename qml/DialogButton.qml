pragma ComponentBehavior: Bound
import QtQuick

// Thin compatibility wrapper over `M3Button` so every existing dialog call
// site gets unified Expressive press morphing, optical type scale, and ink
// ripple without repeating button geometry.
M3Button {
    id: root

    /// "quiet" (cancel/outlined), "primary" (filled), "danger" (filled error).
    property string tone: "quiet"

    variant: root.tone
    size: "lg"
}
