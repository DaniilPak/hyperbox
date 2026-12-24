// env: HYPERBOX_DEMO_STATE=body-slow
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A forward of a message whose body is still downloading (6 s in
// this demo state), with the keys alone: F at once, an address, Ctrl Enter. Nothing leaves before
// the original's text and its PDF are in the forward. Esc and F again in that time lose nothing,
// and the mail in the Outbox then has both.
Item {
    id: test
    readonly property bool busy: driver.busy
    // The body takes 6 s, and then its files take 6 s.
    readonly property int timeout: 60000
    readonly property var compose: shell.compose
    readonly property var reply: compose.replyEditor
    readonly property var state: compose.replyState
    readonly property string subject: "Your receipt from Flyrail"
    readonly property var outbox: JSON.parse(Composer.outboxJson)
    property var sent: null

    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }
    TestEvent { id: events }
    function key(k, modifiers = Qt.NoModifier) { events.keyClick(k, modifiers, -1) }
    function type(text) { for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1) }
    function receiptRow() {
        for (let i = 0; i < shell.threads.threadCount; i++)
            if (shell.threads.data(shell.threads.index(i, 0), 0x0102) === test.subject) return i
        return -1
    }

    Connections {
        target: Composer
        function onOutboxRead(outbox, json) { test.sent = JSON.parse(json) }
    }
    Item {
        width: 1280
        height: 800
        AppShell { id: shell; anchors.fill: parent }
    }

    StepDriver {
        id: driver
        timeout: 20000
        steps: [
            { what: "the receipt is listed", until: () => receiptRow() >= 0,
              then: () => shell.listPane.currentIndex = receiptRow() },
            { what: "it opens without its body", until: () => shell.thread?.subject === test.subject && compose.message >= 0,
              then: () => key(Qt.Key_F) },
            { what: "F opens the forward while the body downloads", until: () => compose.replying && reply.mode === "forward" && reply.recipientEditor.toInput.activeFocus,
              then: () => {
                  check(!test.state.originalFiles, "the original's files are not known yet")
                  type("lina@example.com,")
              } },
            { what: "the address is in", until: () => test.state.recipients.length === 1,
              then: () => {
                  check(compose.fileStatus(test.state) === "Downloading the original message…", "the footer says what Send waits for, got " + compose.fileStatus(test.state))
                  check(!reply.canSend, "Send waits")
                  check(reply.sendReason === "Downloading the original message…", "its tooltip says it too, got " + reply.sendReason)
                  key(Qt.Key_Return, Qt.ControlModifier)
              } },
            { what: "Ctrl Enter sends nothing", until: () => driver.waited > 300,
              then: () => {
                  check(test.outbox.length === 0 && compose.replying, "the forward stays in its box")
                  check(!test.state.originalFiles, "the body was still on its way: the check above says something")
                  key(Qt.Key_Escape)
              } },
            { what: "Esc closes the forward", until: () => !compose.replying,
              then: () => key(Qt.Key_F) },
            { what: "F brings it back, and the original comes", until: () => compose.replying && (test.state.attachments ?? []).length > 0,
              then: () => {
                  const files = test.state.attachments
                  check(files.length === 1 && files[0].forwarded && files[0].name === "receipt-2318-4471.pdf", "the PDF once, got " + JSON.stringify(files))
                  check(test.state.recipients.length === 1, "the address stayed")
              } },
            { what: "Send is on", until: () => reply.canSend,
              then: () => {
                  check(reply.sendReason === "", "nothing holds Send, got " + reply.sendReason)
                  reply.editor.forceActiveFocus()
                  key(Qt.Key_Return, Qt.ControlModifier)
              } },
            { what: "the forward is in the Outbox", until: () => test.outbox.length === 1,
              then: () => Composer.readOutbox(test.outbox[0].id) },
            { what: "it has the original's text and its PDF", until: () => test.sent !== null,
              then: () => {
                  check(test.sent.text.includes("Forwarded message") && test.sent.text.includes("Flyrail"), "the original's text, got " + JSON.stringify(test.sent.text.slice(0, 400)))
                  check(test.sent.files.some(f => f.name === "receipt-2318-4471.pdf" && f.size > 0), "the PDF, got " + JSON.stringify(test.sent.files))
                  // The sync of this demo state never ends, so the mail stays in the Outbox and its toast stays too.
                  compose.toast.close()
              } },
            { what: "the toast is closed", until: () => !compose.toast.visible },
        ]
    }
}
