import QtQuick
import QtQuick.Controls as Controls

Controls.Popup {
    id: popup
    parent: Controls.Overlay.overlay
    property Item anchorItem
    // Pointer coordinates stay in the source item's space so scrolling and resizing keep the
    // popover at the point of activation. Keyboard and accessible actions use the focused item.
    property var anchorPoint: null
    property bool leftOfAnchor: false
    // The anchor is not on the screen: the popover stays where it is, inside the window.
    property bool held: false
    function place() {
        if (!parent) return
        const inset = 8, gap = 12
        const maxX = parent.width - width - inset, maxY = parent.height - height - inset
        if (held) {
            x = Math.max(inset, Math.min(maxX, x))
            y = Math.max(inset, Math.min(maxY, y))
            return
        }
        if (!anchorItem) {
            x = Math.max(inset, (parent.width - width) / 2)
            y = Math.max(inset, (parent.height - height) / 2)
            return
        }
        const pointer = anchorPoint !== null
        const origin = pointer ? anchorItem.mapToItem(parent, anchorPoint.x, anchorPoint.y)
                               : anchorItem.mapToItem(parent, 0, 0)
        const right = origin.x + (pointer ? 0 : anchorItem.width) + gap
        const left = origin.x - width - gap
        leftOfAnchor = right > maxX && (left >= inset || origin.x > parent.width / 2)
        x = Math.max(inset, Math.min(maxX, leftOfAnchor ? left : right))
        // Keep the heading beside the pointer while a disclosure grows below it.
        const top = pointer ? origin.y : origin.y + (anchorItem.height - height) / 2
        y = Math.max(inset, Math.min(maxY, top))
    }
    // A new height keeps the card beside its anchor, inside the window.
    onHeightChanged: if (visible) place()
    onWidthChanged: if (visible) place()
    Connections {
        target: popup.parent
        function onWidthChanged() { if (popup.visible) popup.place() }
        function onHeightChanged() { if (popup.visible) popup.place() }
    }
}
