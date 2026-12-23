import QtQuick
import QtQuick.Templates as T
import Qt.labs.qmlmodels
import Hyperbox.Ui

// The list under a Select or a field (.hb-listbox): a raised card, 280 px wide by default, at
// most 320 px high, then it scrolls.
//     Listbox { options: [{ value: "14", label: "14 days" }, …]; value: "14"; onChosen: v => … }
// An option is a string or { value, label, hint, detail, icon, account, disabled, reason }: `detail`
// is a second line in the list only. Up, Down, Home
// and End move the keyboard's current option and skip disabled ones; letters move to the next
// option that starts with them; Enter or a click chooses; Esc and Tab close with no change
// (`dismissed(move)`). The opener places it and gives focus back.
// A list with parts (the composer's From) has rows that are no choice: { heading: "…" } and
// { separator: true }. An option with `keepsOpen` works in the open list: it emits `picked(value)`
// and shows its own `busy`. An option with `action` { icon, text } has a small button at its end
// (Right on the keyboard): `acted(value)`. { value, part: component } shows the component in place
// of the row, such as a name field; the keys are then its own.
T.Popup {
    id: control

    property var options: []
    // The chosen value; it gets the check. Undefined: no check column.
    property var value
    // An accessible name for the list.
    property string label
    property alias currentIndex: list.currentIndex
    // Taller lists scroll (.hb-listbox: 320 px; the time list of the booking hours: 244 px).
    property real maximumHeight: 320

    // `row` is what the list draws: "option", "heading", "separator" or "part".
    readonly property var items: options.map(o => typeof o === "string" ? { row: "option", value: o, label: o }
        : Object.assign({ row: o.heading !== undefined ? "heading" : o.separator ? "separator" : o.part ? "part" : "option" }, o))

    // The rows on show. A closed list keeps its last ones: new options make no rows that nobody
    // sees, and a list that closes on a choice does not make them again.
    property var rows: []
    property bool follows: false
    onItemsChanged: if (follows) Qt.callLater(follow)
    function follow() { if (follows && rows !== items) rows = items }
    readonly property bool hasIcons: rows.some(o => o.icon)

    signal chosen(var value)
    signal picked(var value)
    signal acted(var value)
    // Closed by Esc (`move` 0), Tab (1) or Shift Tab (-1): the opener moves focus on by `move`.
    signal dismissed(int move)

    function enabledAt(i) {
        return i >= 0 && i < items.length && items[i].row === "option" && !items[i].disabled
    }
    // The next option from `from`, `step` at a time, that is not disabled; `from` when none.
    function step(from, by) {
        for (let i = from + by; i >= 0 && i < items.length; i += by)
            if (enabledAt(i)) return i
        return from
    }
    function choose(i) {
        if (!enabledAt(i) || items[i].busy) return
        if (items[i].keepsOpen) return picked(items[i].value)
        chosen(items[i].value)
        close()
    }

    // Typed letters within this time are one prefix.
    property string typed
    Timer {
        id: typing
        interval: 600
        onTriggered: control.typed = ""
    }
    function typeAhead(text) {
        typed += text.toLowerCase()
        typing.restart()
        const n = items.length
        // A new prefix starts after the current option; a longer one may stay on it.
        const start = typed.length === 1 ? list.currentIndex + 1 : list.currentIndex
        for (let k = 0; k < n; k++) {
            const i = (start + k + n) % n
            if (enabledAt(i) && String(items[i].label).toLowerCase().startsWith(typed)) {
                go(i)
                return
            }
        }
    }

    // New rows in the open list: the keyboard stays on its option. A part takes the keys itself.
    property var currentValue
    function go(i) {
        list.currentIndex = i
        currentValue = items[i]?.value
    }
    function keepCurrent() {
        if (!visible) return
        const at = currentValue === undefined ? -1 : items.findIndex(o => o.value === currentValue)
        go(at >= 0 ? at : step(-1, 1))
        if (!items.some(o => o.row === "part")) list.forceActiveFocus()
    }

    // On open, the keyboard is on the chosen value, else on the first option it can choose.
    onAboutToShow: {
        typed = ""
        rows = items
        follows = true
        const at = items.findIndex(o => o.value === value)
        go(enabledAt(at) ? at : step(-1, 1))
        list.positionViewAtIndex(list.currentIndex, ListView.Contain)
        list.forceActiveFocus()
    }

    onAboutToHide: follows = false

    // .hb-listbox: width 280px at the default text size, max-height 320px, padding 4px, radius-lg.
    implicitWidth: Theme.px(280)
    implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
    padding: 4
    margins: Theme.space2
    focus: true
    closePolicy: T.Popup.CloseOnPressOutside | T.Popup.CloseOnPressOutsideParent

    contentItem: ListView {
        id: list
        implicitHeight: Math.min(contentHeight, control.maximumHeight - control.topPadding - control.bottomPadding)
        model: control.rows
        interactive: contentHeight > height
        clip: interactive
        boundsBehavior: Flickable.StopAtBounds
        reuseItems: true
        keyNavigationEnabled: false
        // The view starts again at its first row for a new model.
        onModelChanged: control.keepCurrent()
        focus: true
        transformOrigin: Item.TopLeft
        Accessible.role: Accessible.List
        Accessible.name: control.label

        WheelScroller { id: scroller; flickable: list }
        T.ScrollBar.vertical: ScrollBar { scrolling: scroller.scrolling }

        delegate: DelegateChooser {
            role: "row"
            DelegateChoice { roleValue: "option"; delegate: optionRow }
            DelegateChoice { roleValue: "heading"; delegate: headingRow }
            DelegateChoice { roleValue: "separator"; delegate: separatorRow }
            DelegateChoice { roleValue: "part"; delegate: partRow }
        }
        Keys.onPressed: event => {
            const last = control.items.length - 1
            switch (event.key) {
            case Qt.Key_Down: control.go(control.step(list.currentIndex, 1)); break
            case Qt.Key_Up: control.go(control.step(list.currentIndex, -1)); break
            case Qt.Key_Home: control.go(control.step(-1, 1)); break
            case Qt.Key_End: control.go(control.step(last + 1, -1)); break
            case Qt.Key_Return:
            case Qt.Key_Enter: control.choose(list.currentIndex); break
            case Qt.Key_Right:
                if (!control.items[list.currentIndex]?.action) return
                control.acted(control.items[list.currentIndex].value)
                break
            case Qt.Key_Escape:
                control.close()
                control.dismissed(0)
                break
            case Qt.Key_Tab:
            case Qt.Key_Backtab:
                control.close()
                control.dismissed(event.key === Qt.Key_Tab ? 1 : -1)
                break
            default:
                if (event.text === "" || event.text.trim() === "" || event.modifiers & (Qt.ControlModifier | Qt.AltModifier))
                    return
                control.typeAhead(event.text)
            }
            event.accepted = true
            list.positionViewAtIndex(list.currentIndex, ListView.Contain)
        }
    }

    Component {
        id: optionRow
        ListOption {
            required property var modelData
            required property int index
            width: ListView.view.width
            text: modelData.label
            hint: modelData.hint ?? ""
            detail: modelData.detail ?? ""
            iconName: modelData.icon ?? ""
            account: modelData.account ?? 0
            iconColumn: control.hasIcons
            mark: modelData.color ?? "transparent"
            disabled: modelData.disabled ?? false
            reason: modelData.reason ?? ""
            busy: modelData.busy ?? false
            failed: modelData.failed ?? false
            actionIcon: modelData.action?.icon ?? ""
            actionText: modelData.action?.text ?? ""
            onActionClicked: {
                control.go(index)
                control.acted(modelData.value)
            }
            current: index === ListView.view.currentIndex
            showCheck: control.value !== undefined
            checked: control.value !== undefined && modelData.value === control.value
            onClicked: control.choose(index)
        }
    }
    Component {
        id: headingRow
        MenuText {
            required property var modelData
            text: modelData.heading
        }
    }
    Component {
        id: separatorRow
        MenuSeparator { width: ListView.view.width }
    }
    Component {
        id: partRow
        Loader {
            required property var modelData
            width: ListView.view.width
            sourceComponent: modelData.part
            // A key that its field did not take is not for the list.
            Keys.onPressed: event => event.accepted = true
        }
    }

    background: Surface {
        level: Theme.shadow.popover
        radius: Theme.radiusLg
        color: Theme.surfaceRaised
        transformOrigin: Item.TopLeft
    }

    // The menu motion: the card and the list move as one.
    enter: Transition {
        PopIn { target: control.background }
        PopIn { target: control.contentItem; restY: control.topPadding }
    }
    exit: Transition {
        PopOut { target: control.background }
        PopOut { target: control.contentItem }
    }
}
