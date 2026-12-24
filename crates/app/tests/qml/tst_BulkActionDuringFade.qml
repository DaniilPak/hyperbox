import QtQuick
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. Two threads are archived together, and while their rows still
// fade the person checks a third one and archives again. All three go, and a second press for rows
// that are gone already does nothing.
Item {
    id: test
    readonly property bool busy: driver.busy
    property var ids: []
    property int count: 0
    function check(ok, what) { if (!ok) driver.fail(what) }
    function gone(id) { return shell.threads.rowOf(id) < 0 }

    AppShell { id: shell; anchors.fill: parent }

    StepDriver {
        id: driver
        timeout: 5000
        steps: [
            { what: "the list shows", until: () => shell.threads.threadCount > 5 && shell.currentThread >= 0 && shell.thread !== null,
              then: () => {
                  test.ids = [0, 1, 2].map(i => shell.threads.threadId(i))
                  for (const i of [0, 1]) shell.threads.toggleChecked(i)
              } },
            { what: "two threads are checked", until: () => shell.threads.checkedCount === 2, then: () => shell.archive() },
            { what: "the rows fade", layout: false, until: () => shell.removal !== null,
              then: () => {
                  check(test.ids.every(id => !gone(id)), "the rows are still in the list")
                  shell.threads.toggleChecked(2)
                  shell.archive()
              } },
            { what: "the third thread goes too", until: () => shell.removal === null && test.ids.every(gone),
              then: () => {
                  test.count = shell.threads.threadCount
                  shell.threads.toggleChecked(0)
                  shell.threads.toggleChecked(1)
              } },
            { what: "two more are checked", until: () => shell.threads.checkedCount === 2, then: () => shell.archive() },
            { what: "their rows fade", layout: false, until: () => shell.removal !== null, then: () => shell.archive() },
            { what: "a second press for the same rows ends the motion", until: () => shell.removal === null && shell.threads.checkedCount === 0,
              then: () => {
                  check(shell.threads.threadCount === test.count - 2, `only those two went: ${test.count} -> ${shell.threads.threadCount}`)
                  shell.compose.toast.dismiss()
              } },
            { what: "the toast goes", until: () => !shell.compose.toast.visible }
        ]
    }
}
