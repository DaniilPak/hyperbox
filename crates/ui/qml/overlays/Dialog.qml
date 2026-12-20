import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// Confirms an irreversible action only; everything else acts at once and offers Undo in a Toast.
//     Dialog {
//         title: qsTr("Delete %n thread(s) forever?", "", count)
//         body: qsTr("They will be removed from %1 and can’t be restored.").arg(address)
//         confirmText: qsTr("Delete forever")
//         danger: true
//         onAccepted: …
//     }
// The title is the question with the count and object, the body says what is lost, and the confirm
// button repeats the verb. Focus starts on Cancel; Esc cancels. A destructive confirm takes its
// key (dialog.confirm, Ctrl Enter), never a plain Enter (which then cancels); a non-destructive
// confirm takes Enter, unless `enterConfirms` is false.
// `details` adds lines about a further loss, in fg ("2 unsent messages in the Outbox will be
// deleted."). `extraText` adds a ghost button at the left ("Open Outbox"): it closes the dialog with
// no change, then `extraClicked()` runs its action. Tab goes extra, Cancel, confirm.
T.Dialog {
    id: control

    property string body
    property list<string> details
    property string extraText
    // Fields under the body (.hb-dialog__fields: 16 px above, 12 px apart), as the import dialog's
    // previews and name field.
    property alias fields: fieldsColumn.data
    // The card's width; 420 as .hb-dialog, wider for a dialog with previews.
    property int cardWidth: 420
    property string confirmText
    property string cancelText: qsTr("Cancel")
    property bool danger: false
    // False: only the confirm key confirms, and Cancel shows its focus (a plain Enter cancels there).
    property bool enterConfirms: !danger
    // A third choice, after Cancel (the quit warning: Cancel, Quit anyway, Send now and quit);
    // empty for none.
    property string alternativeText
    // False: the confirm emits `accepted` and the dialog stays open, for work that the confirm
    // starts; `busy` then shows the confirm in its loading state with `busyText`.
    property bool closeOnConfirm: true
    property bool busy: false
    property string busyText

    // The third choice was picked; the dialog closes.
    signal alternativeChosen()
    // The extra action was picked; the dialog closed with no change.
    signal extraClicked()

    function chooseAlternative() {
        if (busy)
            return
        alternativeChosen()
        close()
    }
    function chooseExtra() {
        if (busy)
            return
        close()
        extraClicked()
    }
    function confirm() {
        if (busy)
            return
        if (closeOnConfirm)
            accept()
        else
            accepted()
    }

    // Centered, 96 px from the top of the window, as the other modal layers (the palette, the
    // composer); in a window under 560 px high, centered both ways. A modal places itself
    // (docs/adr/0003).
    parent: T.Overlay.overlay
    x: Math.round(((parent ? parent.width : 0) - width) / 2)
    y: parent && parent.height < 560 ? Math.max(0, Math.round((parent.height - height) / 2)) : 96
    implicitWidth: implicitContentWidth
    implicitHeight: implicitContentHeight
    padding: 0
    modal: true
    focus: true
    T.Overlay.modal: Scrim {}

    onAboutToShow: cancel.focus = true

    // The whole card is the content item, so one set of animators moves it on the render thread.
    contentItem: T.Control {
        id: card

        // .hb-dialog: width 420px, padding 20px, gap 8px. The width is fixed (it follows only the text
        // size): the title and the body wrap inside it.
        implicitWidth: Theme.px(control.cardWidth)
        implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
        padding: 20
        spacing: 8
        transformOrigin: Item.Top
        Accessible.role: Accessible.AlertMessage
        Accessible.name: control.title
        Accessible.description: control.body

        // The buttons forward their keys here first: where the platform theme makes Enter press a
        // focused button, a destructive confirm must still never take a plain Enter.
        // The confirm key is the dialog's, before any shortcut of the window.
        Keys.onShortcutOverride: event => event.accepted = Keymap.matches("dialog.confirm", event)
        Keys.onPressed: event => {
            if (Keymap.matches("dialog.confirm", event)) {
                event.accepted = true
                control.confirm()
                return
            }
            if (event.key !== Qt.Key_Return && event.key !== Qt.Key_Enter)
                return
            event.accepted = true
            // Ctrl Enter that is not the confirm key (the person moved it): nothing.
            if (event.modifiers & Qt.ControlModifier)
                return
            if (cancel.activeFocus && cancel.ringShown)
                control.reject()
            else if (alternative.activeFocus && alternative.visualFocus)
                control.chooseAlternative()
            else if (extra.activeFocus && extra.visualFocus)
                control.chooseExtra()
            else if (control.enterConfirms)
                control.confirm()
        }

        background: Surface {
            level: Theme.shadow.popover
            radius: Theme.radiusXl
            color: Theme.surfaceRaised
        }

        contentItem: ColumnLayout {
            spacing: card.spacing

            Label {
                Layout.fillWidth: true
                style: Theme.text.subtitle
                wrapMode: Text.Wrap
                text: control.title
            }
            Label {
                visible: control.body !== ""
                Layout.fillWidth: true
                style: Theme.text.row
                color: Theme.fgMuted
                wrapMode: Text.Wrap
                text: control.body
            }
            // .hb-dialog__detail: the body's type, in fg.
            Repeater {
                model: control.details
                Label {
                    required property string modelData
                    Layout.fillWidth: true
                    style: Theme.text.row
                    wrapMode: Text.WordWrap
                    text: modelData
                }
            }
            ColumnLayout {
                id: fieldsColumn
                visible: children.length > 0
                Layout.fillWidth: true
                Layout.topMargin: 8
                spacing: 12
            }
            // .hb-dialog__actions: right-aligned, gap 8px, margin-top 12px; the extra action at the
            // left (margin-right auto). On a floating layer the buttons use the raised hover and
            // pressed fills (.hb-pop), which onCard gives.
            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 12
                spacing: 8

                Button {
                    id: extra
                    visible: control.extraText !== ""
                    variant: "ghost"
                    onCard: true
                    text: control.extraText
                    Keys.forwardTo: [card]
                    onClicked: control.chooseExtra()
                }
                Item { Layout.fillWidth: true }

                Button {
                    id: cancel
                    // Where Enter does not confirm, Cancel shows its focus (a plain Enter cancels
                    // there), unless a click put it there. The reason is Popup when the dialog
                    // opens in an active window, ActiveWindow when the window comes back.
                    readonly property bool ringShown: visualFocus || forceState === "focus"
                    forceState: !control.enterConfirms && activeFocus && focusReason !== Qt.MouseFocusReason ? "focus" : ""
                    variant: "secondary"
                    onCard: true
                    text: control.cancelText
                    Keys.forwardTo: [card]
                    onClicked: control.reject()
                }
                Button {
                    id: alternative
                    visible: control.alternativeText !== ""
                    variant: "secondary"
                    onCard: true
                    text: control.alternativeText
                    Keys.forwardTo: [card]
                    onClicked: control.chooseAlternative()
                }
                Button {
                    variant: control.danger ? "danger" : "primary"
                    onCard: true
                    text: control.confirmText
                    kbd: control.enterConfirms ? "Enter" : Keymap.hint("dialog.confirm")
                    loading: control.busy
                    loadingLabel: control.busyText
                    Keys.forwardTo: [card]
                    onClicked: control.confirm()
                }
            }
        }
    }

    enter: Transition { PopIn { target: card } }
    exit: Transition { PopOut { target: card } }
}
