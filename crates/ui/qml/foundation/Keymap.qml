pragma Singleton
import QtQuick
import Hyperbox.Ui

// The keymap: every action's keys, the built-in ones and the person's own (hyperbox-keymap,
// through KeymapEngine). The only place the app reads a key:
//     KeyAction { action: "mail.archive"; enabled: …; onActivated: … }   // a shortcut
//     Kbd { keys: Keymap.hint("mail.archive") }                          // its first key, for a hint
//     if (Keymap.matches("compose.send", event)) …                       // a control that reads keys
// An action id is `<area>.<action>` (crates/keymap/src/actions.rs); a key written anywhere else
// fails `tests/qml_literals.rs` there.
QtObject {
    // { <action>: { hints, keys, scopes, steps } }, parsed once per change.
    readonly property var actions: JSON.parse(KeymapEngine.table).actions

    // Every key of `action` as Qt's Shortcut takes it, from its key `from` on (a key with Enter is
    // two: Return and the keypad's Enter).
    function sequences(action, from = 0) {
        return [].concat(...(actions[action]?.keys ?? []).slice(from).map(key => key.sequences))
    }
    // The first key of `action` as the design writes it ("Ctrl Shift L", "G I"): its key hint.
    function hint(action) {
        return actions[action]?.hints[0] ?? ""
    }
    // Every key of `action` as the design writes it.
    function hints(action) {
        return actions[action]?.hints ?? []
    }
    // A key event is one of `action`'s one-step keys.
    function matches(action, event) {
        return KeymapEngine.matches(action, event.key, event.modifiers)
    }
}
