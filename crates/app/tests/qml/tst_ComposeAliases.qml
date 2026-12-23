// env: HYPERBOX_DEMO_ALIASES=on
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. An account that has aliases (docs/adr/0030), on the demo's alias
// service with real clicks and keys: the next alias is one click in From, with Undo. A name of the
// person's own; a name that is taken. A setup that fails keeps the message: Send goes to "Try
// again", and only "Use my real address" shows the real one.
Item {
    id: test
    readonly property bool busy: driver.busy

    readonly property var compose: shell.compose
    readonly property var sheet: compose.sheet
    readonly property var from: sheet.fromField
    readonly property var toast: compose.toast
    readonly property var setup: compose.aliasSetup()
    readonly property var gmail: account("sam@example.com")
    readonly property var fastmail: account("sam@example.net")
    property string alias
    property int had: 0

    function account(address) { return JSON.parse(MailService.accountsJson).find(a => a.address === address) ?? null }
    function aliases(a) { return (a?.addresses ?? []).filter(s => s.hosted) }
    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function key(k, modifiers) { events.keyClick(k, modifiers ?? Qt.NoModifier, -1) }
    function type(text) { for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1) }
    function click(item) { events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1) }
    function find(item, match) {
        if (!item || !item.visible) return null
        if (match(item)) return item
        for (const c of item.children ?? []) { const hit = find(c, match); if (hit) return hit }
        return null
    }
    function editor() { return find(from.select.list?.contentItem, i => i.anotherAsked !== undefined) }
    function row(value) {
        const item = from.select.list?.contentItem.itemAtIndex(from.select.options.findIndex(o => o.value === value))
        return item?.actionClicked !== undefined ? item : null
    }
    // A new message to `person`, with its body.
    function write(person, subject) {
        sheet.recipientText = person
        sheet.toInput.forceActiveFocus()
        key(Qt.Key_Comma)
        sheet.subject = subject
        sheet.bodyEditor.insert(0, "Hello!")
    }
    TestEvent { id: events }

    Item {
        width: 1280
        height: 800
        AppShell { id: shell; anchors.fill: parent }
    }
    QtObject {
        id: fakeWindow
        signal closing(var close)
        function close() {}
    }
    Component.onCompleted: shell.compose.window = fakeWindow

    StepDriver {
        id: driver
        timeout: 8000
        steps: [
            { what: "the first thread opens", until: () => shell.thread && test.aliases(test.gmail).length > 0,
              then: () => {
                  test.had = test.aliases(test.gmail).length
                  key(Qt.Key_C)
              } },
            { what: "a new message", until: () => sheet.opened,
              then: () => {
                  compose.chooseFrom(false, "sam@example.com")
                  write("shop@example.org", "An order")
                  click(from.select.trigger)
              } },
            { what: "now From offers an alias by name", until: () => from.select.list.opened && row("make")?.detail.endsWith("@alias.example"),
              then: () => {
                  test.alias = row("make").detail
                  click(row("make"))
              } },
            { what: "one click made it", until: () => sheet.fromAddress === test.alias && !from.select.list.visible,
              then: () => {
                  check(!setup.visible, "no setup again")
                  check(toast.visible && toast.message === "Made an alias for shop@example.org" && toast.action === "Undo", "the toast: " + toast.message)
                  toast.actionClicked()
              } },
            { what: "Undo takes it back", until: () => sheet.fromAddress === "sam@example.com" && test.aliases(test.gmail).length === test.had,
              then: () => click(from.select.trigger) },
            { what: "the pencil opens the name", until: () => from.select.list.opened && row("make")?.actionButton, then: () => click(row("make").actionButton) },
            { what: "a name of the person's own", until: () => editor()?.field.input.activeFocus,
              then: () => {
                  type("taken")
                  key(Qt.Key_Return)
              } },
            { what: "a name that is taken says so", until: () => editor()?.field.error === "Someone else has this name.",
              then: () => {
                  check(sheet.fromAddress === "sam@example.com", "nothing is made")
                  type(".by.sam")
                  key(Qt.Key_Return)
              } },
            { what: "another one is made", until: () => sheet.fromAddress === "taken.by.sam@alias.example",
              then: () => {
                  // Another account's first alias, and a service that stops half-way.
                  Aliases.useDemo("slow")
                  compose.chooseFrom(false, "sam@example.net")
                  sheet.fromField.aliasAsked("setup", "")
              } },
            { what: "the person knows aliases: the setup starts with the check", until: () => setup.opened && setup.page === "check" && from.pending,
              then: () => {
                  Aliases.useDemo("broken")
                  from.aliasAsked("retry", "")
              } },
            { what: "it fails", until: () => setup.page === "problem",
              then: () => {
                  check(setup.titleLabel.text === "Hyperbox could not make the alias", setup.titleLabel.text)
                  key(Qt.Key_Escape)
              } },
            { what: "the line under From says so", until: () => !setup.visible && from.notice.visible,
              then: () => {
                  key(Qt.Key_Return, Qt.ControlModifier)
                  check(sheet.opened && JSON.parse(Composer.outboxJson).length === 0, "Send keeps the message here")
              } },
            { what: "only the person shows the real address", until: () => from.notice.visible, then: () => from.notice.secondaryActionClicked() },
            { what: "the real address is back", until: () => sheet.fromAddress === "sam@example.net" && !from.notice.visible && test.aliases(test.fastmail).length === 0,
              then: () => {
                  Aliases.useDemo("online")
                  Aliases.useDemo("fast")
              } }
        ]
    }
}
