import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// The From line of a composition: the address it is from, and the list to choose another one. It
// is also where a person hides their address:
//     FromField { senders: …; address: …; offer: …; onChosen: a => …; onAliasAsked: (what, value) => … }
// `senders`: [{ name, address, tone, hosted }], an alias with `hosted` { id, note, enabled, used,
// pending }. `offer`: what the list says about aliases, or null for none:
//     { ready,      // an alias is one click; else the first one starts the setup
//       reply, person, real,   // the words: who the mail is for, and the address they would see
//       known,      // that person has an alias, or the mail is from one
//       next,       // the name the next alias gets { name, address }, or null
//       step,       // the setup: "", check, slow, lost, offline, problem, yours, ready
//       busy, error, naming, nameError, setupOpen }
// `aliasAsked(what, value)`: open (the list shows), setup, make (a name), rename (a name), another,
// edited, retry or real (back to the real address).
ColumnLayout {
    id: root

    property var senders: []
    property string address
    property var offer: null
    property int labelWidth: 64
    property int leftPadding: 16
    property int rightPadding: 16
    readonly property alias select: select
    readonly property alias notice: notice

    signal chosen(string address)
    signal aliasAsked(string what, string value)

    readonly property var current: senders.find(s => s.address === address) ?? null
    readonly property bool pending: current?.hosted?.pending ?? false
    readonly property string step: offer?.step ?? ""
    // The setup stopped, or cannot go on: the line under From says so, and gives the ways out.
    readonly property bool stopped: pending && !offer?.setupOpen && ["lost", "offline", "problem"].includes(step)

    // The name that the person changes: "" for none, "new" for the next alias, else its address.
    property string editing: ""
    readonly property string hideRow: "hide"
    readonly property string makeRow: "make"

    function edit(which) {
        root.aliasAsked("edited", "")
        editing = which
    }
    // Focus goes back to the list when a name field closes.
    function leaveEditor() { editing = "" }
    // An alias made or renamed in the list is the choice: the list is done.
    onAddressChanged: if (select.list?.visible) select.list.close()

    // What the list draws, as text: the accounts and the offer come again with each sync and each
    // step of a name in progress, and the rows must not be made again for that (the name field is
    // one of them).
    readonly property string drawn: {
        const o = root.offer
        return JSON.stringify({
            senders: root.senders.map(s => ({ name: s.name, address: s.address, tone: s.tone, hosted: s.hosted
                ? { note: s.hosted.note, enabled: s.hosted.enabled, used: s.hosted.used, pending: s.hosted.pending } : null })),
            offer: o ? { ready: o.ready, reply: o.reply, person: o.person, real: o.real, known: o.known, busy: o.busy, error: o.error,
                next: root.editing === "new" ? null : o.next } : null
        })
    }
    readonly property var options: {
        const { senders, offer: o } = JSON.parse(root.drawn)
        const real = senders.filter(s => !s.hosted)
            .map(s => ({ value: s.address, label: s.name || s.address, hint: s.name ? s.address : "", account: s.tone }))
        const aliases = senders.filter(s => s.hosted && (s.hosted.enabled || s.address === root.address))
        const rows = aliases.length ? [{ heading: qsTr("Your real addresses") }].concat(real) : real
        if (aliases.length) rows.push({ separator: true }, { heading: qsTr("Aliases that hide your address") })
        for (const s of aliases) {
            if (root.editing === s.address) {
                rows.push({ value: s.address, label: s.address, part: nameEditor })
                continue
            }
            const own = s.address === root.address
            rows.push({
                value: s.address, label: s.hosted.note || s.address, hint: s.hosted.note ? s.address : "", shown: s.address,
                icon: s.hosted.enabled ? "alias" : "alias-off", disabled: !s.hosted.enabled,
                reason: qsTr("This alias is off"),
                action: own && !s.hosted.used && !s.hosted.pending ? { icon: "pencil", text: qsTr("Change the name") } : null
            })
        }
        if (!o || o.known) return rows
        rows.push({ separator: true })
        if (!o.ready) {
            rows.push({
                value: root.hideRow, icon: "alias",
                label: o.reply ? qsTr("Answer from an alias") : qsTr("Hide my address"),
                detail: o.reply ? qsTr("%1 gets a different address from now on.").arg(o.person)
                    : o.person ? qsTr("Write to %1 without showing %2.").arg(o.person).arg(o.real)
                    : qsTr("Write without showing %1.").arg(o.real)
            })
        } else if (root.editing === "new") {
            rows.push({ value: root.makeRow, part: nameEditor })
        } else {
            const offline = o.error === "offline"
            rows.push({
                value: root.makeRow, icon: "plus", keepsOpen: true, busy: o.busy, disabled: offline, failed: o.error !== "" && !offline,
                label: o.person ? qsTr("Make an alias for %1").arg(o.person) : qsTr("Make an alias"),
                detail: offline ? qsTr("You are offline. Try again later.")
                    : o.error === "full" ? qsTr("You have as many aliases as an inbox can have.")
                    : o.error === "many" ? qsTr("You made many aliases today. Make more tomorrow.")
                    : o.error !== "" ? qsTr("Hyperbox could not make it. Click to try again.")
                    : o.next?.address ?? qsTr("Hyperbox picks the name."),
                action: o.next && !o.busy && !o.error ? { icon: "pencil", text: qsTr("Change the name") } : null
            })
        }
        return rows
    }

    spacing: 0

    Component {
        id: nameEditor
        Item {
            implicitHeight: editor.implicitHeight + 12
            AliasNameEditor {
                id: editor
                readonly property bool fresh: root.editing === "new"
                readonly property string own: fresh ? root.offer?.next?.address ?? "" : root.editing
                anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: 8; rightMargin: 4; topMargin: 6 }
                // "Another name" gives the next one, also for an alias that is made.
                name: fresh || root.offer?.renamed ? root.offer?.next?.name ?? "" : root.editing.split("@")[0]
                domain: own.split("@")[1] ?? ""
                confirmText: fresh ? qsTr("Make") : qsTr("Save")
                busy: root.offer?.naming ?? false
                error: root.offer?.nameError ?? ""
                onConfirmed: name => {
                    if (!fresh && name === root.editing.split("@")[0]) return root.leaveEditor()
                    root.aliasAsked(fresh ? "make" : "rename", name)
                }
                onAnotherAsked: root.aliasAsked("another", "")
                onEdited: root.aliasAsked("edited", "")
                onDismissed: root.leaveEditor()
            }
        }
    }

    ComposeField {
        Layout.fillWidth: true
        label: qsTr("From")
        labelFor: select.trigger
        labelWidth: root.labelWidth
        leftPadding: root.leftPadding
        rightPadding: root.rightPadding

        // .hb-from: the inline Select (28px, its fill 8 px to the left of the text).
        Select {
            id: select
            enabled: root.senders.length > 0
            placeholder: qsTr("Choose an account")
            variant: "inline"
            label: qsTr("From")
            // Room for a name and its address.
            listWidth: root.offer ? 384 : 360
            options: root.options
            value: root.address
            onOpenChanged: {
                if (open) root.aliasAsked("open", "")
                else root.editing = ""
            }
            onActivated: v => {
                if (v === root.hideRow) root.aliasAsked("setup", "")
                else if (v !== root.address) root.chosen(v)
            }
            onPicked: root.aliasAsked("make", root.offer?.next?.name ?? "")
            onActed: v => root.edit(v === root.makeRow ? "new" : v)
        }
        RowLayout {
            visible: root.pending && !root.stopped
            spacing: 6
            Spinner { size: 12; decorative: true; visible: root.pending && !root.stopped }
            Label {
                Layout.fillWidth: true
                style: Theme.text.caption
                color: Theme.fgSubtle
                elide: Text.ElideRight
                text: qsTr("Making your alias")
                Accessible.role: Accessible.StatusBar
                Accessible.name: text
            }
        }
    }

    Banner {
        id: notice
        objectName: "aliasNotice"
        visible: root.stopped
        Layout.fillWidth: true
        Layout.leftMargin: 8
        Layout.rightMargin: 8
        Layout.topMargin: 8
        tone: "warning"
        icon: root.step === "offline" ? "wifi-off" : "alert"
        text: root.step === "offline" ? qsTr("You are offline. Hyperbox makes the alias when you are online.")
            : root.step === "lost" ? qsTr("The code did not arrive, so the alias is not ready.")
            : qsTr("Hyperbox could not make the alias.")
        action: root.step === "offline" ? qsTr("Use my real address") : qsTr("Try again")
        secondaryAction: root.step === "offline" ? "" : qsTr("Use my real address")
        onActionClicked: root.aliasAsked(root.step === "offline" ? "real" : "retry", "")
        onSecondaryActionClicked: root.aliasAsked("real", "")
    }
}
