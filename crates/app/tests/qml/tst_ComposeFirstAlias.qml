import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. Aliases in a composition (docs/adr/0030), on the demo's alias
// service with real clicks and keys. The first alias: From › "Hide my address", Next, Esc while
// Hyperbox still waits for the code; the message goes to the Outbox and says that it waits for the
// alias, and leaves through it when the code comes.
Item {
    id: test
    readonly property bool busy: driver.busy

    readonly property var compose: shell.compose
    readonly property var sheet: compose.sheet
    readonly property var from: sheet.fromField
    readonly property var toast: compose.toast
    readonly property var setup: compose.aliasSetup()
    readonly property var gmail: account("sam@example.com")
    property string alias

    function account(address) { return JSON.parse(MailService.accountsJson).find(a => a.address === address) ?? null }
    function aliases(a) { return (a?.addresses ?? []).filter(s => s.hosted) }
    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function key(k, modifiers) { events.keyClick(k, modifiers ?? Qt.NoModifier, -1) }
    function click(item) { events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1) }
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
    Component.onCompleted: {
        shell.compose.window = fakeWindow
        Aliases.useDemo("slow")
    }

    StepDriver {
        id: driver
        timeout: 8000
        steps: [
            { what: "the first thread opens", until: () => shell.thread && test.gmail,
              then: () => {
                  Composer.setUndoWindow(0)
                  key(Qt.Key_C)
              } },
            { what: "a new message", until: () => sheet.opened,
              then: () => {
                  compose.chooseFrom(false, "sam@example.com")
                  click(from.select.trigger)
              } },
            { what: "From offers to hide the address", until: () => from.select.list?.opened && row("hide"), then: () => click(row("hide")) },
            { what: "the setup says what an alias is", until: () => setup.opened && setup.page === "intro" && setup.action.activeFocus,
              then: () => {
                  check(setup.titleLabel.text === "Hide your address", setup.titleLabel.text)
                  check(sheet.fromAddress === "sam@example.com", "nothing changed yet")
              } },
            { what: "a press for the page before does not count", until: () => { key(Qt.Key_Return); return setup.page === "check" },
              then: () => {} },
            { what: "Hyperbox checks the inbox, and the message has its alias", until: () => sheet.fromAddress.endsWith("@alias.example"),
              then: () => {
                  test.alias = sheet.fromAddress
                  check(setup.titleLabel.text === "Checking your inbox", setup.titleLabel.text)
                  key(Qt.Key_Escape)
              } },
            { what: "Esc leaves, and the check goes on", until: () => !setup.visible && from.pending,
              then: () => {
                  check(sheet.opened, "the message stays")
                  check(!from.notice.visible, "nothing is wrong")
                  // The alias was asked for before the person was known: Send names it.
                  write("rentals@cityflats.example", "The flat")
                  key(Qt.Key_Return, Qt.ControlModifier)
              } },
            { what: "the mail waits, and says for what", until: () => toast.visible && toast.message === "Hyperbox sends “The flat” when the alias is ready",
              then: () => {
                  const rows = JSON.parse(Composer.outboxJson)
                  check(rows.length === 1 && rows[0].state === "queued", "it is in the Outbox: " + JSON.stringify(rows))
                  Aliases.useDemo("fast")
              } },
            { what: "the code comes, and the mail leaves", until: () => JSON.parse(Composer.outboxJson).length === 0,
              then: () => {
                  const mine = test.aliases(test.gmail)
                  check(mine.length === 1 && mine[0].address === test.alias && !mine[0].hosted.pending, "the alias is made: " + JSON.stringify(mine))
                  check(mine[0].hosted.note === "rentals@cityflats.example", "it has the person's name: " + mine[0].hosted.note)
              } }
        ]
    }
}
