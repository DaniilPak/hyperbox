import QtQuick
import QtTest
import Hyperbox.Ui
import "support"

// Run by crates/app/tests/qml.rs. The From line (Hyperbox UI, ComposeSheet): the real addresses
// and the aliases in one list, "Make an alias" that keeps the list open until the alias is there,
// the name editor in the list (its pencil by click and by the Right key), what it says when the
// service refuses, "Hide my address" before the first alias, and the line for a setup that stopped.
Item {
    id: test
    width: 700
    height: 700
    readonly property bool busy: driver.busy
    property var asked: []
    property var chosen: []

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function click(item) { events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1) }
    function key(k) { events.keyClick(k, Qt.NoModifier, -1) }
    function type(text) { for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1) }
    function find(item, match) {
        if (!item || !item.visible) return null
        if (match(item)) return item
        for (const c of item.children ?? []) { const hit = find(c, match); if (hit) return hit }
        return null
    }
    function editor() { return find(field.select.list?.contentItem, i => i.anotherAsked !== undefined) }
    // The option of `value`, or null while it is not one (its editor shows, or the list is closed).
    function row(value) {
        const item = field.select.list?.contentItem.itemAtIndex(field.select.options.findIndex(o => o.value === value))
        return item?.actionClicked !== undefined ? item : null
    }
    function offer(change) { field.offer = Object.assign({}, field.offer, change) }
    TestEvent { id: events }

    readonly property var real: ({ name: "Sam Rivera", address: "sam@example.com", tone: 1, hosted: null })
    function hosted(address, change) {
        return { name: "", address, tone: 1, hosted: Object.assign({ id: 1, note: "City Flats", enabled: true, used: false, pending: false }, change) }
    }

    FromField {
        id: field
        x: 20
        y: 40
        width: 600
        senders: [test.real]
        address: "sam@example.com"
        offer: ({ ready: false, step: "none", next: null, person: "City Flats", real: "sam@example.com", reply: false,
                  known: false, busy: false, error: "", naming: false, nameError: "", renamed: false, setupOpen: false })
        onChosen: address => test.chosen.push(address)
        onAliasAsked: (what, value) => test.asked.push(what + ":" + value)
    }

    StepDriver {
        id: driver
        timeout: 3000
        steps: [
            { what: "open", until: () => true, then: () => click(field.select.trigger) },
            { what: "before the first alias, the list offers to hide the address", until: () => field.select.list?.opened && row("hide"),
              then: () => {
                  check(row("hide").detail === "Write to City Flats without showing sam@example.com.", "it says why: " + row("hide").detail)
                  check(test.asked.includes("open:"), "the owner hears that the list shows")
                  click(row("hide"))
              } },
            { what: "it asks for the setup and closes", until: () => test.asked.includes("setup:") && !field.select.list.visible,
              then: () => {
                  check(test.chosen.length === 0, "that is no address")
                  test.offer({ ready: true, next: { name: "sleepy.otter42", address: "sleepy.otter42@alias.example" } })
                  test.asked = []
                  click(field.select.trigger)
              } },
            { what: "then it offers an alias by name", until: () => field.select.list.opened && row("make"),
              then: () => {
                  check(row("make").text === "Make an alias for City Flats" && row("make").detail === "sleepy.otter42@alias.example",
                        "what it makes: " + row("make").text + " / " + row("make").detail)
                  key(Qt.Key_End); key(Qt.Key_Return)
              } },
            { what: "one key makes it", until: () => test.asked.includes("make:sleepy.otter42"),
              then: () => {
                  check(field.select.list.visible, "the list stays until the alias is there")
                  test.offer({ busy: true })
              } },
            { what: "a second press while it works does nothing", until: () => row("make")?.busy,
              then: () => {
                  test.asked = []
                  key(Qt.Key_Return)
                  check(!test.asked.some(a => a.startsWith("make")), "no second alias")
                  test.offer({ busy: false, error: "server" })
              } },
            { what: "a failure says what to do", until: () => row("make")?.detail === "Hyperbox could not make it. Click to try again.",
              then: () => {
                  test.offer({ error: "" })
              } },
            { what: "Right opens the name", until: () => row("make")?.actionIcon === "pencil", then: () => key(Qt.Key_Right) },
            { what: "the name is selected in its field", until: () => editor()?.field.input.activeFocus,
              then: () => {
                  check(editor().field.input.selectedText === "sleepy.otter42", "one key replaces it: " + editor().field.input.selectedText)
                  type("ab!")
              } },
            { what: "a name that cannot be says why", until: () => editor().field.error !== "",
              then: () => {
                  check(editor().field.error === "Use letters, numbers, dots and hyphens.", editor().field.error)
                  check(!editor().confirm.enabled, "Make waits for a name")
                  key(Qt.Key_Backspace); type("cd9")
                  test.asked = []
                  key(Qt.Key_Return)
              } },
            { what: "Enter makes the typed name", until: () => test.asked.includes("make:abcd9"), then: () => test.offer({ nameError: "taken" }) },
            { what: "the service can refuse it", until: () => editor()?.field.error === "Someone else has this name.",
              then: () => {
                  check(editor().field.text === "abcd9" && editor().field.input.activeFocus, "what the person typed stays: " + editor().field.text)
                  click(editor().another)
              } },
            { what: "another name is one click", until: () => test.asked.includes("another:"),
              then: () => test.offer({ nameError: "", next: { name: "brave.lynx17", address: "brave.lynx17@alias.example" } }) },
            { what: "the field takes it", until: () => editor()?.field.text === "brave.lynx17", then: () => key(Qt.Key_Escape) },
            { what: "Esc closes the editor, not the list", until: () => !editor(),
              then: () => {
                  check(field.select.list.visible, "the list stays")
                  field.senders = [test.real, test.hosted("brave.lynx17@alias.example", {}), test.hosted("old.fox11@alias.example", { id: 2, note: "Old shop", enabled: false })]
                  field.address = "brave.lynx17@alias.example"
              } },
            { what: "a new choice closes the list", until: () => !field.select.list.visible,
              then: () => {
                  test.offer({ known: true })
                  click(field.select.trigger)
              } },
            { what: "both groups show", until: () => field.select.list.opened && row("brave.lynx17@alias.example"),
              then: () => {
                  check(field.select.options.filter(o => o.heading).length === 2, "real addresses and aliases")
                  check(!row("old.fox11@alias.example") && !row("make"), "no switched off alias, and no second offer for this person")
                  key(Qt.Key_Right)
              } },
            { what: "an alias nobody used can change its name", until: () => editor()?.field.input.activeFocus,
              then: () => {
                  check(editor().field.text === "brave.lynx17", "with the name it has")
                  type("cityflats"); key(Qt.Key_Return)
              } },
            { what: "the new name goes to the owner", until: () => test.asked.includes("rename:cityflats"),
              then: () => { key(Qt.Key_Escape); key(Qt.Key_Home); key(Qt.Key_Return) } },
            { what: "a real address is one choice", until: () => test.chosen.includes("sam@example.com"),
              then: () => {
                  field.senders = [test.real, test.hosted("brave.lynx17@alias.example", { pending: true })]
                  test.offer({ step: "check" })
                  check(!field.notice.visible, "while it is made, no notice")
                  test.offer({ step: "lost" })
              } },
            { what: "a stopped setup says so", until: () => field.notice.visible,
              then: () => {
                  test.offer({ setupOpen: true })
                  check(!field.notice.visible, "not behind the setup")
                  test.offer({ setupOpen: false })
                  test.asked = []
                  field.notice.actionClicked()
                  field.notice.secondaryActionClicked()
                  check(test.asked.join() === "retry:,real:", "both ways out: " + test.asked)
              } },
        ]
    }
}
