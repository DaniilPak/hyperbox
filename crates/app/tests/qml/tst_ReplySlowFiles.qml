// env: HYPERBOX_DEMO_STATE=body-slow
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A reply to a message whose body is still downloading (6 s in
// this demo state), with the keys alone. It waits for the text it quotes, and not for the PDF that
// it does not send, which takes 6 s more. The original downloads once, however often it is asked for.
Item {
    id: test
    readonly property bool busy: driver.busy
    readonly property int timeout: 60000
    readonly property var compose: shell.compose
    readonly property var reply: compose.replyEditor
    readonly property var state: compose.replyState
    readonly property string subject: "Your receipt from Flyrail"
    readonly property var outbox: JSON.parse(Composer.outboxJson)
    property int answers: 0
    property var sent: null

    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }
    TestEvent { id: events }
    function key(k, modifiers = Qt.NoModifier) { events.keyClick(k, modifiers, -1) }
    function receiptRow() {
        for (let i = 0; i < shell.threads.threadCount; i++)
            if (shell.threads.data(shell.threads.index(i, 0), 0x0102) === test.subject) return i
        return -1
    }

    Connections {
        target: Composer
        function onOriginalFiles() { test.answers++ }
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
              then: () => key(Qt.Key_R) },
            { what: "R opens the reply while the body downloads", until: () => compose.replying && compose.replyFocused,
              then: () => {
                  check(test.state.loading === "body" && !reply.canSend, "Send waits for the quoted text")
                  // As the retry timer does while a slow download runs.
                  compose.loadOriginal(test.state)
                  compose.loadOriginal(test.state)
              } },
            { what: "Send is on once the text is here", until: () => reply.canSend,
              then: () => {
                  check(test.answers === 0 && !test.state.originalFiles, "the PDF is still on its way")
                  check(compose.fileStatus(test.state) === "", "a reply does not wait for it, got " + compose.fileStatus(test.state))
                  key(Qt.Key_Return, Qt.ControlModifier)
              } },
            { what: "the reply is in the Outbox", until: () => test.outbox.length === 1,
              then: () => Composer.readOutbox(test.outbox[0].id) },
            { what: "it has the quote", until: () => test.sent !== null,
              then: () => {
                  // Ledgerly sends the receipts of Flyrail: the open message, and no other.
                  check(test.sent.text.includes("Ledgerly <no-reply@ledgerly.example.com> wrote:\n> $12.40 paid on Nov 9"), "the original's text, got " + JSON.stringify(test.sent.text.slice(0, 400)))
                  check(test.sent.files.length === 0, "no file, got " + JSON.stringify(test.sent.files))
              } },
            { what: "the original came", until: () => test.answers > 0 && driver.waited > 500,
              then: () => {
                  check(test.answers === 1, "one download at a time, got " + test.answers)
                  // The sync of this demo state never ends, so the mail stays in the Outbox and its toast stays too.
                  compose.toast.close()
              } },
            { what: "the toast is closed", until: () => !compose.toast.visible },
        ]
    }
}
