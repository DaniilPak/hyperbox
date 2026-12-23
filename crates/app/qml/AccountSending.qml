import QtQuick
import QtQuick.Layouts
import Hyperbox
import Hyperbox.Ui

// The account page's sending groups (artboard Signatures): "Sending" (the name people see, the
// other addresses the account sends from, Gmail's list for a Google account) and "Signature"
// (one per address: its preview, where it goes). The owner saves each change:
//     AccountSending {
//         account: …   // accountsJson: its `addresses` [{ address, name, own, signature }]
//         onSenderNameSaved: name => …; onIdentitySaved: (address, name) => …
//         onIdentityRemoved: address => …; onImportClicked: …
//         onSignatureSwitchesSaved: (address, forReplies, aboveQuote) => …
//         onSignatureRemoved: address => …; onSignatureWindowRequested: (address, name) => …
//     }
// Your name: Enter or leaving the field saves (empty: no name); Esc puts the saved one back. The
// signature shows as mail shows it, on the app's paper; Edit and "Make a signature" open the
// signature window, Remove asks first, each switch saves at once.
ColumnLayout {
    id: root

    required property var account
    // "Google", "Fastmail", "IMAP": who must allow an alias.
    property string providerName
    // Gmail's list is read (the Import button's loading state).
    property bool importing: false
    // For tests and captures: the sent mail the "No signature yet" row searches (SignatureView).
    property string sentFixture

    // An alias of Hyperbox (AccountAliases) is not here: it sends with no name and no signature.
    readonly property var addresses: (account?.addresses ?? []).filter(a => !a.hosted)
    readonly property var own: addresses.find(a => a.own) ?? { address: account?.address ?? "", name: "", own: true, signature: null }
    readonly property var aliases: addresses.filter(a => !a.own)
    readonly property bool google: account?.signIn === "google"

    // The address whose signature shows.
    property string chosen: own.address
    readonly property var current: addresses.find(a => a.address.toLowerCase() === chosen.toLowerCase()) ?? own
    readonly property var signature: current.signature ?? null
    // The name a new signature starts from.
    readonly property string startName: current.name || own.name || account?.name || ""

    // For the tests and captures.
    readonly property alias nameField: nameField
    readonly property alias addressDialog: addressDialog
    readonly property alias addRow: addRow
    readonly property alias aliasRows: aliasRows
    readonly property alias addressSelect: addressSelect
    readonly property alias signaturePreview: signaturePreview
    readonly property alias editButton: editButton
    readonly property alias removeButton: removeButton
    readonly property alias removeDialog: removeDialog
    readonly property alias makeButton: makeButton
    readonly property alias noSignatureRow: noSignatureRow
    readonly property alias sentSearch: sentSearch
    readonly property alias repliesSwitch: repliesSwitch
    readonly property alias aboveSwitch: aboveSwitch
    readonly property alias importButton: importButton

    signal senderNameSaved(string name)
    signal identitySaved(string address, string name)
    signal identityRemoved(string address)
    signal signatureSwitchesSaved(string address, bool forReplies, bool aboveQuote)
    signal signatureRemoved(string address)
    // Opens the signature window for `address`, which starts a new one from `name`.
    signal signatureWindowRequested(string address, string name)
    signal importClicked()

    Layout.fillWidth: true
    spacing: 48

    function commitName() {
        const name = nameField.text.trim()
        if (name !== (own.name ?? "")) senderNameSaved(name)
    }
    function restoreName() { nameField.text = own.name ?? "" }

    // With no signature, the sent mail says which start the window offers.
    readonly property string searchKey: signature || !account ? "" : account.id + ":" + current.address
    onSearchKeyChanged: if (searchKey) sentSearch.lookForSent(account.id, current.address)
    Component.onCompleted: if (searchKey) sentSearch.lookForSent(account.id, current.address)
    SignatureView {
        id: sentSearch
        sentFixture: root.sentFixture
    }

    SettingGroup {
        title: qsTr("Sending")
        subtitle: qsTr("Other addresses work only when %1 lets this account send from them.").arg(root.account?.provider === "generic" || !root.providerName ? qsTr("your mail provider") : root.providerName)
        SettingCard {
            SettingRow {
                title: qsTr("Your name")
                description: qsTr("Shown to the people you write to.")
                TextField {
                    id: nameField
                    Layout.preferredWidth: Theme.px(240)
                    label: qsTr("Your name")
                    hideLabel: true
                    placeholderText: qsTr("Not set")
                    text: root.own.name ?? ""
                    Keys.onShortcutOverride: event => event.accepted = event.key === Qt.Key_Escape
                        && nameField.text !== (root.own.name ?? "")
                    Keys.onEscapePressed: root.restoreName()
                    Connections {
                        target: nameField.input
                        function onAccepted() { root.commitName() }
                        function onActiveFocusChanged() { if (!nameField.input.activeFocus) root.commitName() }
                    }
                }
            }
            SettingRow {
                title: root.own.address
                description: qsTr("The account’s address")
            }
            Repeater {
                id: aliasRows
                model: root.aliases
                delegate: SettingRow {
                    required property var modelData
                    title: modelData.address
                    description: modelData.name || qsTr("No name")
                    IconButton {
                        objectName: "editAlias"
                        onCard: true
                        icon.name: "pencil"
                        text: qsTr("Edit name")
                        onClicked: addressDialog.edit(modelData)
                    }
                    IconButton {
                        objectName: "removeAlias"
                        onCard: true
                        icon.name: "trash"
                        text: qsTr("Remove address")
                        onClicked: root.identityRemoved(modelData.address)
                    }
                }
            }
            SettingRow {
                visible: root.google
                title: qsTr("Addresses in Gmail")
                description: qsTr("Hyperbox reads your name, addresses and signatures from Gmail. What you set here stays.")
                Button {
                    id: importButton
                    icon.name: "download"
                    text: qsTr("Import from Gmail")
                    loading: root.importing
                    loadingLabel: qsTr("Importing…")
                    onClicked: root.importClicked()
                }
            }
            SettingAddRow {
                id: addRow
                text: qsTr("Add an address")
                onClicked: addressDialog.edit(null)
            }
        }
    }

    SettingGroup {
        title: qsTr("Signature")
        subtitle: qsTr("Hyperbox adds it to new mail, replies and forwards from this address.")
        SettingCard {
            SettingRow {
                visible: root.addresses.length > 1
                title: qsTr("Address")
                Select {
                    id: addressSelect
                    Layout.preferredWidth: Theme.px(240)
                    label: qsTr("Address")
                    hideLabel: true
                    options: root.addresses.map(a => ({ value: a.address, label: a.address, account: root.account.tone }))
                    value: root.current.address
                    onActivated: address => root.chosen = address
                }
            }
            SettingRow {
                id: noSignatureRow
                visible: !root.signature
                title: qsTr("No signature yet")
                description: sentSearch.sent === "found" ? qsTr("Hyperbox found one in your sent mail. It can start from that.")
                    : qsTr("Hyperbox can start from your name and company.")
                Button {
                    id: makeButton
                    icon.name: "pencil"
                    text: qsTr("Make a signature")
                    onClicked: root.signatureWindowRequested(root.current.address, root.startName)
                }
            }
            // .sb-sigrow: the signature on its paper, then Edit and Remove.
            Item {
                id: signatureRow
                visible: !!root.signature
                Layout.fillWidth: true
                implicitHeight: sigLayout.implicitHeight + 24
                Rectangle {
                    visible: signatureRow.parent ? signatureRow.parent.visibleChildren[0] !== signatureRow : false
                    anchors { top: parent.top; left: parent.left; right: parent.right; leftMargin: 16; rightMargin: 16 }
                    height: 1
                    color: Theme.lineStrong
                }
                RowLayout {
                    id: sigLayout
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 16; rightMargin: 16 }
                    spacing: 16
                    // .sb-sigrow__pic: the theme's reading surface with a line ring (a strong one on dark).
                    Rectangle {
                        id: paper
                        readonly property bool dark: Theme.surface.hslLightness < 0.5
                        Layout.fillWidth: true
                        Layout.minimumWidth: 160
                        implicitHeight: signaturePreview.implicitHeight + 28
                        radius: Theme.radiusMd
                        color: Theme.surface
                        border.width: 1
                        border.color: dark ? Theme.lineStrong : Theme.line
                        SignaturePreview {
                            id: signaturePreview
                            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: 16; rightMargin: 16; topMargin: 14 }
                            stored: root.signature ? JSON.stringify(root.signature.stored) : ""
                            dark: paper.dark
                        }
                        Accessible.role: Accessible.Graphic
                        Accessible.name: qsTr("Signature: %1").arg(root.signature?.text ?? "")
                    }
                    // .sb-sigrow__acts: gap 4px.
                    RowLayout {
                        spacing: 4
                        Button {
                            id: editButton
                            objectName: "signatureEdit"
                            icon.name: "pencil"
                            text: qsTr("Edit")
                            onClicked: root.signatureWindowRequested(root.current.address, root.startName)
                        }
                        IconButton {
                            id: removeButton
                            objectName: "signatureRemove"
                            size: "sm"
                            onCard: true
                            icon.name: "trash"
                            text: qsTr("Remove signature")
                            onClicked: removeDialog.ask(root.current.address)
                        }
                    }
                }
            }
            SettingRow {
                visible: !!root.signature
                title: qsTr("Replies and forwards")
                description: qsTr("Off: only new mail gets the signature.")
                Switch {
                    id: repliesSwitch
                    text: qsTr("Replies and forwards")
                    hideLabel: true
                    checked: root.signature?.forReplies ?? true
                    onToggled: root.signatureSwitchesSaved(root.current.address, checked, aboveSwitch.checked)
                }
            }
            SettingRow {
                visible: !!root.signature
                title: qsTr("Above the quoted mail")
                description: qsTr("In a reply, before the mail you answer, not at the end.")
                Switch {
                    id: aboveSwitch
                    text: qsTr("Above the quoted mail")
                    hideLabel: true
                    checked: root.signature?.aboveQuote ?? true
                    onToggled: root.signatureSwitchesSaved(root.current.address, repliesSwitch.checked, checked)
                }
            }
        }
    }

    // Remove asks first: a designed signature is work the person may want to keep.
    Dialog {
        id: removeDialog
        property string address
        function ask(address) {
            removeDialog.address = address
            open()
        }
        title: qsTr("Remove the signature?")
        body: qsTr("Hyperbox stops adding it to mail from %1.").arg(address)
        confirmText: qsTr("Remove signature")
        danger: true
        onAccepted: root.signatureRemoved(address)
    }

    // Add an address, or edit the name of one (`editing`).
    Dialog {
        id: addressDialog
        property var editing: null
        readonly property alias addressField: addressField
        readonly property alias aliasNameField: aliasNameField
        function edit(alias) {
            editing = alias
            addressField.text = alias?.address ?? ""
            aliasNameField.text = alias?.name ?? ""
            open()
        }
        title: editing ? qsTr("Edit %1").arg(editing.address) : qsTr("Add an address")
        body: editing ? "" : qsTr("Mail from this address goes through %1. Your provider must allow it.").arg(root.account.address)
        confirmText: editing ? qsTr("Save") : qsTr("Add address")
        fields: [
            TextField {
                id: addressField
                visible: !addressDialog.editing
                Layout.fillWidth: true
                label: qsTr("Address")
                placeholderText: "name@example.com"
            },
            TextField {
                id: aliasNameField
                Layout.fillWidth: true
                label: qsTr("Name")
                hint: qsTr("Shown to the people you write to.")
            }
        ]
        onOpened: (editing ? aliasNameField : addressField).input.forceActiveFocus(Qt.OtherFocusReason)
        onAccepted: {
            const address = editing ? editing.address : addressField.text.trim()
            if (address !== "") root.identitySaved(address, aliasNameField.text.trim())
        }
    }
}
