// env: HYPERBOX_DEMO_ALIASES=on
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"
import "../../../ui/tests/support/reveal.js" as Scroll

// Run by crates/app/tests/qml.rs. Settings › Accounts › an account, "Aliases" (docs/adr/0030), on
// the demo's alias service with real clicks and keys: "Make an alias" makes one, copies it and asks
// for a note; the pencil changes its name until somebody uses it; the switch stops its mail, with
// Undo, and goes back when the service fails; copy; offline, what needs the service is off.
Item {
    id: test
    readonly property bool busy: driver.busy
    width: 760
    height: 1500

    property var toasts: []
    property var failures: []
    readonly property var gmail: JSON.parse(MailService.accountsJson).find(a => a.address === "sam@example.com") ?? null
    readonly property var group: page.aliases
    readonly property var aliases: group.aliases
    property int had: 0
    property string made
    property string copied

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function row(address) {
        for (let i = 0; i < group.rows.count; i++)
            if (group.rows.itemAt(i)?.alias.address === address) return group.rows.itemAt(i)
        return null
    }
    function hosted(address) { return aliases.find(a => a.address === address)?.hosted ?? null }
    function last() { return toasts.length ? toasts[toasts.length - 1] : null }
    function click(item) {
        Scroll.reveal(item)
        events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
    }
    function key(k) { events.keyClick(k, Qt.NoModifier, -1) }
    function type(text) { for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1) }
    function pasted() {
        clipboard.clear()
        clipboard.paste()
        return clipboard.text
    }
    TextEdit { id: clipboard; visible: false }
    TestEvent { id: events }

    AccountPage {
        id: page
        anchors.fill: parent
        account: test.gmail
        accounts: test.gmail ? [test.gmail] : []
        onToasted: (message, undo) => test.toasts.push({ message, undo })
        onFailed: message => test.failures.push(message)
    }

    StepDriver {
        id: driver
        timeout: 5000
        steps: [
            { what: "the aliases show", until: () => test.aliases.length > 3 && test.group.rows.count === test.aliases.length && test.group.view.next,
              then: () => {
                  test.had = test.aliases.length
                  check(!!row("lucky.maple31@alias.example") && !row("lucky.maple31@alias.example").renameButton.visible, "a used alias keeps its name")
                  test.made = test.group.view.next.address
                  click(test.group.makeRow)
              } },
            { what: "one click makes one, and asks for a note", until: () => row(test.made)?.noteField.input.activeFocus,
              then: () => {
                  check(last().message === "Made and copied " + test.made.split("@")[0] && !!last().undo, "the toast: " + last().message)
                  check(test.pasted() === test.made, "the address is copied: " + clipboard.text)
                  row(test.made).noteField.input.forceActiveFocus()
                  type("Book shop")
                  key(Qt.Key_Return)
              } },
            { what: "Enter saves the note", until: () => hosted(test.made)?.note === "Book shop" && !row(test.made).noted,
              then: () => {
                  check(row(test.made).row.title === "Book shop" && row(test.made).row.description === test.made, "the row has both")
                  click(row(test.made).renameButton)
              } },
            { what: "the pencil opens the name", until: () => row(test.made)?.editor.item?.field.input.activeFocus,
              then: () => {
                  type("taken")
                  key(Qt.Key_Return)
              } },
            { what: "a taken name says so", until: () => row(test.made).editor.item.field.error === "Someone else has this name.",
              then: () => {
                  type(".books")
                  key(Qt.Key_Return)
              } },
            { what: "a free one is saved and copied", until: () => row("taken.books@alias.example")?.row.visible,
              then: () => {
                  check(!row(test.made), "the old name is gone")
                  test.made = "taken.books@alias.example"
                  check(last().message === "Saved and copied taken.books", last().message)
                  click(row(test.made).copyButton)
                  check(last().message === "Copied " + test.made && test.pasted() === test.made, "copy: " + last().message)
                  click(row(test.made).onSwitch)
              } },
            { what: "the switch stops its mail", until: () => hosted(test.made).enabled === false && last().message.includes("no longer"),
              then: () => {
                  check(last().message === "Mail to Book shop no longer reaches you" && !!last().undo, last().message)
                  check(row(test.made).row.paused, "the row is dim")
                  last().undo()
              } },
            { what: "Undo turns it on", until: () => hosted(test.made).enabled && row(test.made).onSwitch.checked,
              then: () => {
                  Aliases.useDemo("broken")
                  click(row(test.made).onSwitch)
                  check(!row(test.made).onSwitch.checked, "the switch answers at once")
              } },
            { what: "a change that fails goes back", until: () => test.failures.length === 1 && row(test.made).onSwitch.checked,
              then: () => {
                  check(test.failures[0] === "Hyperbox could not change your aliases. Try again", test.failures[0])
                  Aliases.useDemo("offline")
              } },
            { what: "offline says so", until: () => test.group.offline,
              then: () => {
                  check(!test.group.makeRow.enabled && !row(test.made).onSwitch.enabled && row(test.made).copyButton.enabled, "only copy works")
                  Aliases.useDemo("online")
                  test.group.refresh()
              } },
            { what: "and back", until: () => !test.group.offline && test.group.view.next, then: () => click(test.group.makeRow) },
            { what: "one more", until: () => test.aliases.length === test.had + 2, then: () => last().undo() },
            { what: "Undo removes it", until: () => test.aliases.length === test.had + 1 && test.group.rows.count === test.had + 1,
              then: () => check(test.group.noting === "", "no note to write") }
        ]
    }
}
