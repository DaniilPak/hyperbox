import QtQuick
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. With no tray and no permission to run in the background, a close
// of the main window ends Hyperbox with no quit flow. A selection that is archived just before
// that goes to the store too, while its rows still fade.
Item {
    id: test
    readonly property bool busy: driver.busy
    property var shell
    property var ids: []
    readonly property var main: mainWindow.item

    Loader { id: mainWindow; source: "qrc:/qt/qml/Hyperbox/qml/Main.qml" }

    function shellOf(item) {
        if (item.compose && item.listPane) return item
        for (const child of item.children) {
            const found = shellOf(child)
            if (found) return found
        }
        return null
    }
    function check(ok, what) { if (!ok) driver.fail(what) }

    StepDriver {
        id: driver
        windows: [mainWindow.item]
        steps: [
            { what: "the window shows its list",
              until: () => main?.visible && (test.shell = test.shellOf(main.contentItem))?.threads.threadCount > 3 && shell.currentThread >= 0,
              then: () => {
                  main.runsInBackground = () => false
                  main.closeQuits = () => false
                  Theme.motionScale = 1
                  test.ids = [0, 1].map(i => shell.threads.threadId(i))
                  for (const i of [0, 1]) shell.threads.toggleChecked(i)
              } },
            { what: "two threads are checked", until: () => shell.threads.checkedCount === 2, then: () => shell.archive() },
            // The last step closes the window, which ends the app; the driver ends the test on that quit.
            { what: "the rows fade", layout: false, until: () => shell.removal !== null,
              then: () => {
                  check(test.ids.every(id => shell.threads.rowOf(id) >= 0), "the rows are still in the list")
                  main.close()
                  check(!main.visible && !shell.compose.quitting, "the window closed with no quit flow")
                  check(shell.removal === null, "no action waits for a motion when the app ends")
                  check(test.ids.every(id => shell.threads.rowOf(id) < 0), "both threads went to the store as archived")
                  Qt.quit()
              } }
        ]
    }
}
