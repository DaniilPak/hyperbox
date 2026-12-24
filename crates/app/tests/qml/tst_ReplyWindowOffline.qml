// env: HYPERBOX_DEMO_STATE=body-offline
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A reply to a message whose body is not on this computer, offline.
// The reader's reply box has a note that the reply goes without the quote, and no toast says it
// again. A reply from a thread's own window opens in a window, which has no such note: its toast says it.
Item {
    id: test
    width: 1280
    height: 800
    readonly property bool busy: driver.busy
    readonly property var compose: shell.compose
    readonly property var window: compose.windows.find(w => w.visible && w.state) ?? null
    property int answers: 0

    AppShell { id: shell; anchors.fill: parent }
    TestEvent { id: events }
    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }
    function key(k) { events.keyClick(k, Qt.NoModifier, -1) }
    Connections {
        target: Composer
        function onOriginalFiles() { test.answers++ }
    }

    StepDriver {
        id: driver
        timeout: 12000
        steps: [
            { what: "rows, and the account offline", until: () => shell.threads.threadCount > 0
                  && JSON.parse(MailService.offlineJson).length > 0,
              then: () => shell.listPane.currentIndex = 0 },
            { what: "a thread opens without its body", until: () => shell.thread !== null && compose.message >= 0,
              then: () => {
                  shell.readerPane.flickable.forceActiveFocus()
                  key(Qt.Key_R)
              } },
            { what: "the reply box knows that the original did not come", until: () => compose.replying && compose.replyState.loading === "failed",
              then: () => {
                  check(compose.replyEditor.quoteMissing, "its note says it")
                  check(!compose.toast.visible, "no toast says it again, got " + compose.toast.message)
                  test.answers = 0
                  key(Qt.Key_Escape)
              } },
            { what: "Esc closes the box", until: () => !compose.replying,
              then: () => compose.openBeside({ thread: compose.threadId, account: compose.threadAccount }, "reply", compose.message) },
            { what: "a reply from a thread's own window opens in a window", until: () => test.window?.state.loading === "failed",
              then: () => {
                  const toast = test.window.toast
                  check(toast.visible && toast.message === "Hyperbox could not download the original message. The reply is sent without it.",
                        "the window's toast says it, got " + toast.message)
                  check(test.window.form.sendReason === "", "Send waits for nothing, got " + test.window.form.sendReason)
                  toast.close()
              } },
            { what: "the toast is closed", until: () => !test.window.toast.visible,
              then: () => test.window.form.discardClicked() },
            { what: "the window is gone", until: () => test.window === null,
              then: () => compose.toast.close() },
            { what: "no toast is open", until: () => !compose.toast.visible },
        ]
    }
}
