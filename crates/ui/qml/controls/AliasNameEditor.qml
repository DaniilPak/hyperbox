import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// The name of an alias, in the composer's From list and in an account's settings: the name in a
// field with its domain under it, another name from Hyperbox, and the button that takes it.
//     AliasNameEditor { name: "sleepy.otter42"; domain: "alias.example"; confirmText: qsTr("Save"); onConfirmed: name => … }
// The field starts with its name selected. Enter confirms and Esc leaves (`left`). `error` is the
// service's word (taken, reserved, offline, …) and goes with the next edit.
RowLayout {
    id: root

    property string name
    property string domain
    property string confirmText
    property bool busy: false
    property string error

    // The owner's name changed on "Another name": the field takes it.
    onNameChanged: {
        field.text = name
        field.input.selectAll()
    }

    signal confirmed(string name)
    signal anotherAsked()
    signal edited()
    // Esc, with no change.
    signal dismissed()

    readonly property alias field: field
    readonly property alias another: another
    readonly property alias confirm: confirm
    readonly property string typed: field.text.trim().toLowerCase()
    // What the service would refuse, before it is asked.
    readonly property string problem: typed === "" ? "empty"
        : !/^[a-z0-9]([a-z0-9._-]*[a-z0-9])?$/.test(typed) ? "characters"
        : typed.length < 4 ? "short" : ""
    // The person sees a problem in what they typed, not in a name that they still type.
    property bool touched: false
    readonly property string shown: error !== "" ? error : touched ? problem : ""

    function message(word) {
        switch (word) {
        case "": return ""
        case "empty": return qsTr("Type a name, or let Hyperbox suggest one.")
        case "characters": return qsTr("Use letters, numbers, dots and hyphens.")
        case "short": return qsTr("Use 4 characters or more.")
        case "taken": return qsTr("Someone else has this name.")
        case "yours": return qsTr("You already have this alias.")
        case "reserved": return qsTr("Hyperbox keeps this name for itself.")
        case "used": return qsTr("People have this address. Its name stays.")
        case "offline": return qsTr("You are offline. Try again later.")
        default: return qsTr("Hyperbox could not save the name.")
        }
    }
    function take() {
        touched = true
        if (busy || problem !== "") return
        confirmed(typed)
    }

    spacing: 4
    Component.onCompleted: {
        field.text = name
        // The list that holds it is ready after this turn.
        Qt.callLater(begin)
    }
    function begin() {
        field.input.selectAll()
        field.input.forceActiveFocus(Qt.PopupFocusReason)
    }
    Keys.onShortcutOverride: event => event.accepted = event.key === Qt.Key_Escape
    Keys.onEscapePressed: root.dismissed()

    TextField {
        id: field
        Layout.fillWidth: true
        Layout.alignment: Qt.AlignTop
        Layout.rightMargin: 4
        label: qsTr("Alias name")
        hideLabel: true
        hint: "@" + root.domain
        error: root.message(root.shown)
        input.inputMethodHints: Qt.ImhLowercaseOnly | Qt.ImhNoPredictiveText
        Connections {
            target: field.input
            function onTextEdited() {
                root.touched = true
                root.edited()
            }
            function onAccepted() { root.take() }
        }
    }
    IconButton {
        id: another
        Layout.alignment: Qt.AlignTop
        Layout.topMargin: 3
        size: "sm"
        onCard: true
        enabled: !root.busy
        icon.name: "refresh"
        text: qsTr("Another name")
        onClicked: {
            root.touched = false
            root.anotherAsked()
        }
    }
    Button {
        id: confirm
        Layout.alignment: Qt.AlignTop
        variant: "primary"
        // A name that the service refused stays refused.
        enabled: root.problem === "" && !["taken", "reserved", "yours", "used"].includes(root.error)
        loading: root.busy
        text: root.error !== "" && enabled ? qsTr("Try again") : root.confirmText
        onClicked: root.take()
    }
}
