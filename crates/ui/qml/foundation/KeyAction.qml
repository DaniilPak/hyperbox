import QtQuick
import Hyperbox.Ui

// A shortcut for a keymap action: every key the action has, built in and the person's own.
//     KeyAction { action: "mail.archive"; enabled: shell.mailKeys; onActivated: shell.archive() }
Shortcut {
    required property string action
    // A native menu bar item (macOS) takes the action's first key: this takes the others.
    property bool firstKeyInMenu: false
    sequences: Keymap.sequences(action, firstKeyInMenu ? 1 : 0)
}
