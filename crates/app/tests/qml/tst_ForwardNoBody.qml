// env: HYPERBOX_DEMO_STATE=body-failed
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A message whose body the server does not give. A forward of it
// says so and never leaves, also with Send later. A reply to it can leave: it says that it goes
// without the original.
Item {
    id: test
    readonly property bool busy: driver.busy
    readonly property var compose: shell.compose
    readonly property var reply: compose.replyEditor
    readonly property var state: compose.replyState
    readonly property string subject: "Your receipt from Flyrail"
    readonly property var outbox: JSON.parse(Composer.outboxJson)
    readonly property string without: "Hyperbox could not download the original message. The reply is sent without it."
    property string error
    property int answers: 0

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
        function onOriginalFiles(message, json, error) {
            check(json === "", "no files came, got " + json)
            test.answers++
            test.error = error
        }
    }
    Item {
        width: 1280
        height: 800
        AppShell { id: shell; anchors.fill: parent }
    }

    StepDriver {
        id: driver
        timeout: 10000
        steps: [
            { what: "the receipt is listed", until: () => receiptRow() >= 0,
              then: () => shell.listPane.currentIndex = receiptRow() },
            { what: "it opens without its body", until: () => shell.thread?.subject === test.subject && compose.message >= 0,
              then: () => key(Qt.Key_F) },
            { what: "F opens the forward", until: () => compose.replying && reply.mode === "forward" && reply.recipientEditor.toInput.activeFocus,
              then: () => type("lina@example.com,") },
            { what: "the original does not come", until: () => test.state.recipients.length === 1 && test.state.loading === "failed",
              then: () => {
                  const why = "Hyperbox could not download the original message. It tries again."
                  check(test.error === why && reply.status === why, "the footer says why, got " + reply.status)
                  check(!reply.canSend, "Send and Send later wait")
                  check(reply.sendReason === why, "the tooltip of Send has all of it, got " + reply.sendReason)
                  key(Qt.Key_Return, Qt.ControlModifier)
                  compose.send(test.state, { at: new Date(Date.now() + 86400000), checked: true })
              } },
            { what: "nothing leaves, now or later", until: () => driver.waited > 300,
              then: () => {
                  check(test.outbox.length === 0 && compose.replying, "the forward stays in its box, got " + Composer.outboxJson)
                  compose.switchMode(reply, "reply")
              } },
            { what: "a reply to it can leave", until: () => test.state.kind === "reply" && reply.canSend,
              then: () => {
                  check(compose.fileStatus(test.state) === "", "a reply waits for nothing, got " + compose.fileStatus(test.state))
                  check(compose.toast.visible && compose.toast.message === test.without,
                        "Send is on only after the person knows that the reply goes without the original, got " + compose.toast.message)
                  compose.toast.close()
              } },
            { what: "the toast is closed", until: () => !compose.toast.visible,
              then: () => compose.loadOriginal(test.state) },
            { what: "a later try is quiet", until: () => test.answers > 2 && driver.waited > 300,
              then: () => check(!compose.toast.visible, "the person knows it already, got " + compose.toast.message) },
        ]
    }
}
