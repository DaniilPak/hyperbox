import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// A small surface anchored to a control, for choosers that are not menus (Send later's custom
// time). It holds a small form: choose, then confirm. Never for a loss of data (that is a Dialog).
//     Popover {
//         anchor: sendLater
//         title: qsTr("Remind me")        // optional title row with Close
//         initialFocus: firstField
//         footer: [Button { … onClicked: popover.accept() }]
//         ColumnLayout { … }              // the body
//         onAccepted: …
//     }
// It opens 8 px from its anchor, under it when there is room, else above it, aligned to the
// anchor's left edge (`alignRight`: its right edge); it never covers the anchor. No scrim. Tab stays inside. Esc, Close or a click
// outside closes with no change (`rejected()`); Enter, when the focus is not on a button, accepts
// (`accepted(value)`). Either way the focus goes back to the anchor.
T.Popup {
    id: control

    required property Item anchor
    property string title
    // The accessible name when there is no title ("Pick a time").
    property string label: title
    property Item initialFocus: null
    default property alias content: body.data
    property alias footer: foot.data
    // A fixed width at the default text size (the DateTimePicker: 296 px), which follows the text
    // size; 0 takes the content's width.
    property int cardWidth: 0
    // .hb-popover__body: padding 12px 16px 16px, gap 12px. A chooser may set its own.
    property int bodySpacing: 12
    property var bodyPadding: [12, 16, 16, 16] // top, right, bottom, left
    property var footPadding: [12, 16]         // vertical, horizontal[, bottom]
    // The line above the footer; a short question sets false (its buttons follow the text).
    property bool footLine: true
    // Aligned to the anchor's right edge in place of its left (View options at a pane's right).
    property bool alignRight: false

    // `value`: what a chooser applies (the DateTimePicker's date); a plain form passes none.
    signal accepted(var value)
    signal rejected()

    // What Enter (off a button) and the footer's primary button do; a chooser sets its own.
    property var submit: () => control.accept()

    property bool done: false
    function accept(value) {
        done = true
        accepted(value)
        close()
    }
    function reject() {
        close()
    }

    // Under the anchor when it fits in the window, else above it; set when it opens and when its
    // height changes. mapToItem gives no notice when the anchor moves, so this is not a binding.
    property bool below: true
    function place() {
        if (!anchor || !parent) return
        const at = anchor.mapToItem(parent, 0, 0)
        below = at.y + anchor.height + Theme.space2 + height <= parent.height - Theme.space2
        const left = alignRight ? at.x + anchor.width - width : at.x
        x = Math.max(Theme.space2, Math.min(left, parent.width - width - Theme.space2))
        y = below ? at.y + anchor.height + Theme.space2 : at.y - height - Theme.space2
    }
    onHeightChanged: place()
    onWidthChanged: place()
    // The window's size changed (or was not laid out yet when the popover opened).
    Connections {
        target: control.parent
        enabled: control.visible
        function onXChanged() { control.place() }
        function onYChanged() { control.place() }
        function onWidthChanged() { control.place() }
        function onHeightChanged() { control.place() }
    }

    // A popup places itself (docs/adr/0003).
    parent: T.Overlay.overlay
    implicitWidth: implicitContentWidth
    implicitHeight: implicitContentHeight
    padding: 0
    focus: true
    closePolicy: T.Popup.CloseOnEscape | T.Popup.CloseOnPressOutside

    onAboutToShow: {
        place()
        done = false
        card.forceActiveFocus()
    }
    onOpened: (initialFocus ?? card.nextItemInFocusChain(true)).forceActiveFocus(Qt.PopupFocusReason)
    onClosed: {
        if (!done) rejected()
        if (anchor) anchor.forceActiveFocus(Qt.PopupFocusReason)
    }

    contentItem: T.Control {
        id: card

        implicitWidth: control.cardWidth > 0 ? Theme.px(control.cardWidth)
            : Math.round(Math.max(implicitBackgroundWidth + leftInset + rightInset, implicitContentWidth + leftPadding + rightPadding))
        implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
        padding: 0
        // .hb-popover: transform-origin on the anchor's side.
        transformOrigin: control.below ? Item.Top : Item.Bottom
        Accessible.role: Accessible.Dialog
        Accessible.name: control.label

        // Enter on a button presses it; elsewhere it accepts.
        Keys.onPressed: event => {
            if (event.key !== Qt.Key_Return && event.key !== Qt.Key_Enter) return
            event.accepted = true
            const focused = card.Window.activeFocusItem
            if (focused && focused.clicked !== undefined && focused.click !== undefined) focused.click()
            else control.submit()
        }

        background: Surface {
            level: Theme.shadow.popover
            radius: Theme.radiusLg
            color: Theme.surfaceRaised
        }

        contentItem: ColumnLayout {
            spacing: 0

            // .hb-popover__head: padding 10px 10px 0 16px; the title 600 14px/20px and Close.
            RowLayout {
                visible: control.title !== ""
                Layout.fillWidth: true
                Layout.topMargin: 10
                Layout.leftMargin: 16
                Layout.rightMargin: 10
                spacing: 8
                Label {
                    Layout.fillWidth: true
                    style: Theme.text.heading
                    elide: Text.ElideRight
                    text: control.title
                }
                IconButton {
                    size: "sm"
                    onCard: true
                    icon.name: "x"
                    text: qsTr("Close")
                    kbd: "Esc"
                    onClicked: control.reject()
                }
            }
            ColumnLayout {
                id: body
                Layout.fillWidth: true
                Layout.topMargin: control.bodyPadding[0]
                Layout.rightMargin: control.bodyPadding[1]
                Layout.bottomMargin: control.bodyPadding[2]
                Layout.leftMargin: control.bodyPadding[3]
                spacing: control.bodySpacing
            }
            // .hb-popover__foot: a line on top, padding 12px 16px, right-aligned, gap 8px.
            Rectangle {
                visible: foot.children.length > 0 && control.footLine
                Layout.fillWidth: true
                implicitHeight: 1
                color: Theme.line
            }
            RowLayout {
                id: foot
                visible: children.length > 0
                Layout.alignment: Qt.AlignRight
                Layout.topMargin: control.footPadding[0]
                Layout.bottomMargin: control.footPadding[2] ?? control.footPadding[0]
                Layout.leftMargin: control.footPadding[1]
                Layout.rightMargin: control.footPadding[1]
                spacing: 8
            }
        }
    }

    // As a Menu, from the anchor's side.
    enter: Transition { PopIn { target: card; fromY: control.below ? -4 : 4 } }
    exit: Transition { PopOut { target: card } }
}
