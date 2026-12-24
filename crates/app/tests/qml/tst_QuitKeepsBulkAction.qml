import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. Two checked threads are archived with E, and the app quits while
// their rows still fade. The archive goes to the store before the app ends.
Item {
    id: test
    readonly property bool busy: driver.busy
    property var ids: []
    property bool quit: false
    readonly property var view: shell.listPane.listView
    TestEvent { id: input }
    QtObject { id: fakeWindow; signal closing(var event); function close() {} }
    Component.onCompleted: shell.compose.window = fakeWindow
    AppShell { id: shell; anchors.fill: parent }
    Connections {
        target: shell.compose
        // The app ends here.
        function onQuitRequested() {
            test.quit = true
            check(shell.removal === null, "no action waits for a motion when the app ends")
            check(test.ids.every(id => shell.threads.rowOf(id) < 0), "both threads went to the store as archived")
        }
    }
    function key(value, modifiers = Qt.NoModifier) { input.keyClick(value, modifiers, -1) }
    function check(ok, what) { if (!ok) driver.fail(what) }

    StepDriver {
        id: driver
        timeout: 5000
        steps: [
            { what: "the list shows", until: () => view.count > 8 && shell.currentThread >= 0 && shell.thread !== null,
              then: () => {
                  view.forceActiveFocus()
                  test.ids = [0, 1].map(i => shell.threads.threadId(view.currentIndex + i))
                  key(Qt.Key_X)
                  key(Qt.Key_J, Qt.ShiftModifier)
              } },
            { what: "two threads are checked", until: () => shell.threads.checkedCount === 2, then: () => key(Qt.Key_E) },
            { what: "the rows fade", layout: false, until: () => shell.removal !== null,
              then: () => {
                  check(test.ids.every(id => shell.threads.rowOf(id) >= 0), "the rows are still in the list")
                  shell.compose.quit()
                  check(test.quit, "the quit ran")
                  shell.compose.toast.dismiss()
              } },
            { what: "the toast goes", until: () => !shell.compose.toast.visible }
        ]
    }
}
