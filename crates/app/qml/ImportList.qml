import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// The accounts of the other mail apps on this computer, to choose from (artboard MoveIn, screen
// choose; docs/adr/0027). One group per app profile, with the app's name as its caption; one row
// per account: its check box, the address, what it is ("Work · IMAP", "Gmail") and how Hyperbox
// signs in ("Password", "Google sign-in"); each is an ImportRow. An account that Hyperbox has already, or a POP account, is
// off: its box is disabled and its text is subtle.
//     ImportList { apps: Migrate's answer; checked: { "0/1": true }; onToggled: key => … }
ColumnLayout {
    id: root

    // Migrate's answer: [{ app, name, install, place, profile_name, accounts: [{ address, label, kind, added, … }] }]
    property var apps: []
    // The rows that are on, by key "<group>/<row>".
    property var checked: ({})
    signal toggled(string key)

    // An account that Hyperbox cannot add: it has it already, or it is a POP account.
    function off(account) { return account.added || account.kind === "pop" }
    // What the account is: the other app's name for it and its kind, the provider, or why it is off.
    function detail(account) {
        if (account.added) return qsTr("Already in Hyperbox")
        switch (account.kind) {
        case "pop": return qsTr("POP: Hyperbox does not read POP")
        case "google": return qsTr("Gmail")
        case "microsoft": return qsTr("Outlook")
        }
        return account.label !== "" && account.label !== account.address ? qsTr("%1 · IMAP").arg(account.label) : qsTr("IMAP")
    }
    // How Hyperbox signs in to it.
    function meta(account) {
        if (off(account)) return ""
        return account.kind === "google" ? qsTr("Google sign-in")
            : account.kind === "microsoft" ? qsTr("Microsoft sign-in") : qsTr("Password")
    }
    // A group's caption: the app's name; its install (Flatpak, Snap, Microsoft Store) when the
    // same app is found in another install too; the profile's name when the app has several.
    // When two groups would still read the same (two Flatpaks of one app, two folders of one
    // install), each also says its folder.
    function caption(app) {
        const name = shortCaption(app)
        const same = root.apps.filter(other => shortCaption(other) === name).length > 1
        return same && (app.place ?? "") !== "" ? qsTr("%1 · %2").arg(name).arg(app.place) : name
    }
    function shortCaption(app) {
        const twice = root.apps.some(other => other.app === app.app && (other.install ?? "") !== (app.install ?? ""))
        const install = !twice ? "" : app.install === "flatpak" ? qsTr("Flatpak") : app.install === "snap" ? qsTr("Snap")
            : app.install === "store" ? qsTr("Microsoft Store") : ""
        const name = install !== "" ? qsTr("%1 · %2").arg(app.name).arg(install) : app.name
        return app.profile_name !== "" ? qsTr("%1 · %2").arg(name).arg(app.profile_name) : name
    }

    // For tests: the row of an account (its `box` is the check box), by group and index.
    function row(group, index) {
        const rows = groups.itemAt(group)?.rows ?? null
        return rows ? rows.itemAt(index) : null
    }

    // Focus on the first box that can change.
    function focusFirst(reason) {
        for (let g = 0; g < groups.count; g++)
            for (let i = 0; i < (groups.itemAt(g)?.rows.count ?? 0); i++) {
                const item = row(g, i)
                if (item && !item.off) return item.box.forceActiveFocus(reason)
            }
    }

    spacing: 14

    Repeater {
        id: groups
        // By index: a model of objects with lists would reach the delegate as a QVariantMap.
        model: root.apps.length
        delegate: ColumnLayout {
            id: group
            required property int index
            readonly property var app: root.apps[index]
            readonly property alias rows: rows
            Layout.fillWidth: true
            spacing: 2
            Accessible.role: Accessible.List
            Accessible.name: root.caption(app)

            // .ob-pick__cap: 500 12px/16px, muted, 2 px over the rows.
            Label {
                Layout.fillWidth: true
                Layout.bottomMargin: 2
                style: Theme.text.caption
                font.weight: Font.Medium
                color: Theme.fgMuted
                // A long folder keeps its start and its end, which tell two groups apart.
                elide: Text.ElideMiddle
                text: root.caption(group.app)
            }
            Repeater {
                id: rows
                model: group.app.accounts.length
                delegate: ImportRow {
                    required property int index
                    readonly property var account: group.app.accounts[index]
                    readonly property string key: group.index + "/" + index
                    divider: index > 0
                    name: account.address
                    detail: root.detail(account)
                    meta: root.meta(account)
                    off: root.off(account)
                    on: !off && root.checked[key] === true
                    onToggled: root.toggled(key)
                }
            }
        }
    }
}
