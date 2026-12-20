import QtQuick
import QtQuick.Templates as T
import Hyperbox.Ui

// A context menu (right-click a thread, the More button): the toolbar's actions with their keys,
// destructive items last after a separator.
//     Menu {
//         id: menu
//         MenuText { text: qsTr("3 selected") }
//         MenuItem { text: qsTr("Archive"); icon.name: "archive"; kbd: "E"; onTriggered: … }
//         MenuItem { text: qsTr("Move to folder"); kbd: "V"; enabled: false; reason: qsTr("…") }
//         MenuSeparator {}
//         MenuItem { text: qsTr("Delete"); icon.name: "trash"; kbd: "#"; danger: true }
//     }
//     menu.popup()              // at the pointer
//     menu.popupFromKeyboard()  // Menu key, Shift F10: the first item is current
// Up and Down move the current item and wrap; Home and End go to the first and last item. Disabled
// items stay reachable, so their reason shows; titles, notes and separators are skipped. Enter or
// Space triggers the current item. An item's own key (E, V, #) runs it: menus have no type-ahead.
// Esc closes the menu and gives the focus back. The More menu ends with "Command palette  Ctrl K"
// and "Keyboard shortcuts  ?".
T.Menu {
    id: control

    // The current item came from the keyboard: it shows the tick. A pointer move clears it.
    property bool keyboardCurrent: false
    // The item under the pointer, enabled or not.
    readonly property Item pointerItem: pointer.hovered
        ? list.itemAt(pointer.point.position.x + list.contentX, pointer.point.position.y + list.contentY) : null

    // The items that the keys reach, in order (MenuItems, disabled ones too).
    function navigable() {
        const out = []
        for (let i = 0; i < count; i++) {
            const item = itemAt(i)
            if (item && item.kbd !== undefined && item.triggered !== undefined && item.visible)
                out.push(i)
        }
        return out
    }
    function makeCurrent(index) {
        keyboardCurrent = true
        currentIndex = index
        const item = itemAt(index)
        if (item.enabled)
            item.forceActiveFocus(Qt.TabFocusReason)
        else
            list.forceActiveFocus(Qt.TabFocusReason)
    }
    // From the current item, `by` steps on, wrapping at the ends.
    function moveCurrent(by) {
        const items = navigable()
        if (items.length === 0) return
        const at = items.indexOf(currentIndex)
        const next = at < 0 ? (by > 0 ? 0 : items.length - 1) : (at + by + items.length) % items.length
        makeCurrent(items[next])
    }
    function popupFromKeyboard(item) {
        if (item) popup(item, 0, item.height + Theme.space1)
        else popup()
        const items = navigable()
        if (items.length > 0) makeCurrent(items[0])
    }

    // .hb-menu: width 232px at the default text size, padding 4px. The width follows the text size.
    property int cardWidth: 232
    implicitWidth: Theme.px(cardWidth)
    implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
    padding: 4
    margins: Theme.space1

    onAboutToShow: {
        keyboardCurrent = false
        list.forceActiveFocus()
    }

    delegate: MenuItem {}

    contentItem: ListView {
        id: list
        implicitHeight: contentHeight
        model: control.contentModel
        currentIndex: control.currentIndex
        focus: true
        // Scrolls only when the menu is taller than the window.
        interactive: Window.window ? contentHeight + control.topPadding + control.bottomPadding > Window.window.height : false
        clip: interactive
        boundsBehavior: Flickable.StopAtBounds
        // .hb-menu: transform-origin top left. The list and the card move as one.
        transformOrigin: Item.TopLeft

        // Over disabled items too, which get no hover of their own.
        HoverHandler { id: pointer }

        Keys.onPressed: event => {
            const current = control.itemAt(control.currentIndex)
            switch (event.key) {
            case Qt.Key_Down: control.moveCurrent(1); break
            case Qt.Key_Up: control.moveCurrent(-1); break
            case Qt.Key_Home: control.makeCurrent(control.navigable()[0]); break
            case Qt.Key_End: control.makeCurrent(control.navigable().slice(-1)[0]); break
            case Qt.Key_Return:
            case Qt.Key_Enter:
            case Qt.Key_Space:
                // A disabled current item does nothing; an enabled one has the focus and the key.
                if (current && current.enabled) return
                break
            default: {
                if (event.text === "" || event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))
                    return
                const typed = event.text.toUpperCase()
                const key = (event.modifiers & Qt.ShiftModifier) && /^[A-Z]$/.test(typed) ? "SHIFT " + typed : typed
                const hit = control.navigable().map(i => control.itemAt(i)).find(i => i.kbd.toUpperCase() === key)
                if (!hit) return
                if (hit.enabled) hit.click()
            }
            }
            event.accepted = true
        }
    }

    background: Surface {
        level: Theme.shadow.popover
        radius: Theme.radiusLg
        color: Theme.surfaceRaised
        transformOrigin: Item.TopLeft
    }

    // The menu's content item must be the list (T.Menu sizes its items to it), so the card and the
    // list each get the same motion.
    enter: Transition {
        PopIn { target: control.background }
        PopIn { target: control.contentItem; restY: control.topPadding }
    }
    exit: Transition {
        PopOut { target: control.background }
        PopOut { target: control.contentItem }
    }
}
