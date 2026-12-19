import QtQuick
import QtTest
import Hyperbox.Ui
import "support"

// Run by crates/app/tests/qml.rs. The keymap (KeymapEngine, Keymap, KeyAction): a built-in key, a
// two-step key and a control's own key run their actions; a key of the person's own runs the
// action beside its built-in one, shows in the hints and is saved; a clash, a built-in key and a
// two-step key for a control are refused; a reset takes the person's keys away; a saved entry
// that does not load is listed and kept.
Item {
    id: test
    width: 400
    height: 200
    readonly property bool busy: driver.busy

    property var log: []
    property string saved: ""

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function key(k, modifiers) {
        events.keyClick(k, modifiers ?? Qt.NoModifier, -1)
    }
    // Presses `keys` and gives what ran.
    function ran(keys) {
        log = []
        keys()
        return log.join(",")
    }
    function answer(json) {
        return JSON.parse(json)
    }
    TestEvent { id: events }

    Connections {
        target: KeymapEngine
        function onSavedChanged() { test.saved = KeymapEngine.saved }
    }

    KeyAction { action: "mail.archive"; onActivated: test.log.push("archive") }
    KeyAction { action: "mail.star"; onActivated: test.log.push("star") }
    // An attachment claims its keys first: the mail's key of the same press waits.
    AttachmentTile {
        id: tile
        x: 100
        name: "plan.pdf"; size: "84 KB"; kind: "pdf"
        onSaveClicked: test.log.push("save")
    }
    KeyAction { action: "mail.goInbox"; onActivated: test.log.push("inbox") }
    // A control that reads its keys itself, as a composer does.
    Item {
        id: control
        focus: true
        Keys.onPressed: event => {
            if (Keymap.matches("compose.send", event)) {
                test.log.push("send")
                event.accepted = true
            }
        }
    }

    Component.onCompleted: {
        KeymapEngine.resetAll()
        control.forceActiveFocus()
    }

    StepDriver {
        id: driver
        timeout: 3000
        steps: [
            { what: "the built-in keys", until: () => test.Window.active, then: () => {
                  check(Keymap.hint("mail.archive") === "E", "the hint is the design's text, got " + Keymap.hint("mail.archive"))
                  check(Keymap.hint("mail.goInbox") === "G I", "a two-step hint, got " + Keymap.hint("mail.goInbox"))
                  check(Keymap.hint("compose.send") === "Ctrl Enter", "Enter as the design writes it")
                  check(ran(() => key(Qt.Key_E)) === "archive", "E archives")
                  check(ran(() => { key(Qt.Key_G); key(Qt.Key_I) }) === "inbox", "G then I goes to the inbox")
                  check(ran(() => key(Qt.Key_Return, Qt.ControlModifier)) === "send", "Ctrl Enter sends")
                  check(ran(() => key(Qt.Key_Enter, Qt.ControlModifier | Qt.KeypadModifier)) === "send", "so does the keypad's Enter")
                  check(ran(() => key(Qt.Key_Y)) === "", "Y does nothing yet")
              } },
            { what: "a key of one's own runs the action beside the built-in one", then: () => {
                  const added = answer(KeymapEngine.add("mail.archive", "y", false))
                  check(added.ok, "Y is added: " + JSON.stringify(added))
                  check(JSON.stringify(Keymap.hints("mail.archive")) === '["E","Y"]', "both keys are hints, built-in first: " + JSON.stringify(Keymap.hints("mail.archive")))
                  check(Keymap.hint("mail.archive") === "E", "the hint stays the built-in key")
                  check(test.saved === '[{"action":"mail.archive","keys":"Y"}]', "the key is saved, got " + test.saved)
                  check(answer(KeymapEngine.add("compose.send", "Alt+S", false)).ok, "a control's action takes a key too")
              } },
            { what: "the new keys work", then: () => {
                  check(ran(() => key(Qt.Key_Y)) === "archive", "Y archives")
                  check(ran(() => key(Qt.Key_E)) === "archive", "E still archives")
                  check(ran(() => key(Qt.Key_S, Qt.AltModifier)) === "send", "Alt S sends")
              } },
            { what: "clashes and built-in keys are refused", then: () => {
                  const clash = answer(KeymapEngine.add("mail.star", "E", true))
                  check(!clash.ok && clash.reason === "clash" && clash.clashes[0].action === "mail.archive" && clash.clashes[0].builtIn,
                        "a built-in key is never taken: " + JSON.stringify(clash))
                  const prefix = answer(KeymapEngine.add("mail.star", "G", false))
                  check(!prefix.ok && prefix.clashes.every(c => c.kind === "prefix"), "G would cut G I short")
                  check(answer(KeymapEngine.remove("mail.archive", "E")).reason === "built_in", "a built-in key stays")
                  check(answer(KeymapEngine.add("editor.bold", "G,B", false)).reason === "one_step_only", "a control reads one press")
                  check(answer(KeymapEngine.add("mail.star", "Esc", false)).reason === "reserved", "Esc is the controls'")
                  check(answer(KeymapEngine.add("editor.bold", "B", false)).reason === "types_text", "a letter in an editor types")
                  const shadow = JSON.parse(KeymapEngine.clashes("editor.link", "Ctrl+K"))
                  check(shadow.length === 1 && shadow[0].kind === "shadow" && shadow[0].narrower, "the editor's Ctrl K wins over the palette's")
              } },
            { what: "a reset takes one's own keys away", then: () => {
                  KeymapEngine.reset("mail.archive")
                  check(ran(() => key(Qt.Key_Y)) === "", "Y does nothing again")
                  check(JSON.stringify(Keymap.hints("mail.archive")) === '["E"]', "the built-in key stays")
                  check(test.saved === '[{"action":"compose.send","keys":"Alt+S"}]', "the save follows, got " + test.saved)
                  KeymapEngine.resetAll()
                  check(test.saved === "" && ran(() => key(Qt.Key_S, Qt.AltModifier)) === "", "a reset of all takes every key of one's own")
              } },
            { what: "a focused attachment takes its key before the mail's", then: () => {
                  const shadow = test.answer(KeymapEngine.add("mail.star", "Ctrl+S", false))
                  check(shadow.ok, "a shadowed key is allowed: " + JSON.stringify(shadow))
                  check(ran(() => key(Qt.Key_S, Qt.ControlModifier)) === "star", "with the list's focus, Ctrl S stars")
                  tile.forceActiveFocus()
                  check(ran(() => key(Qt.Key_S, Qt.ControlModifier)) === "save", "on the attachment, Ctrl S saves it (got " + test.log + ")")
                  control.forceActiveFocus()
                  KeymapEngine.resetAll()
              } },
            { what: "a load keeps what works and lists the rest", then: () => {
                  test.saved = "unchanged"
                  KeymapEngine.load(false, '[{"action":"mail.archive","keys":"Y"},{"action":"mail.later","keys":"Q"},{"action":"mail.star","keys":"E"}]')
                  check(test.saved === "unchanged", "a load writes nothing back")
                  const problems = JSON.parse(KeymapEngine.table).problems
                  check(problems.length === 2 && problems[0].reason === "unknown_action" && problems[1].reason === "clash",
                        "the entries that did not load: " + JSON.stringify(problems))
                  check(ran(() => key(Qt.Key_Y)) === "archive", "the good entry works")
                  check(KeymapEngine.saved.includes('"mail.later"'), "the others stay saved")
                  KeymapEngine.resetAll()
              } }
        ]
    }
}
