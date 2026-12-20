import QtQuick
import Hyperbox
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. The person chose that closing the window quits (Settings ›
// General): a close of the main window is the explicit quit, as Ctrl Q is, even with a tray to
// run in. With mail in the Outbox it asks first and the window stays; with a compose window open
// its draft is saved, and Hyperbox ends.
Item {
    id: test
    readonly property bool busy: driver.busy
    property var shell
    property bool quitAsked: false
    property int cancels: 0
    property string id
    readonly property var main: mainWindow.item
    readonly property var compose: shell?.compose ?? null
    readonly property var drafts: JSON.parse(Composer.draftsJson || "[]")

    Loader { id: mainWindow; source: "qrc:/qt/qml/Hyperbox/qml/Main.qml" }
    Connections {
        target: test.compose
        function onQuitCancelled() { test.cancels++ }
    }

    function shellOf(item) {
        if (item.compose && item.listPane) return item
        for (const child of item.children) {
            const found = shellOf(child)
            if (found) return found
        }
        return null
    }
    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }

    StepDriver {
        id: driver
        windows: [mainWindow.item].concat(test.compose?.windows ?? [])
        steps: [
            { what: "the window shows its accounts",
              until: () => main?.visible && (test.shell = test.shellOf(main.contentItem))?.nav.accounts.length,
              then: () => {
                  main.runsInBackground = () => true
                  main.closeQuits = () => true
                  main.quitApp = () => { test.quitAsked = true }
                  compose.newMessageTo("lina@example.com")
              } },
            { what: "the sheet opens", until: () => compose.sheet.opened, then: () => {
                test.id = compose.sheetState.draftId
                compose.sheet.bodyEditor.insert(0, "kept")
                compose.popOut(compose.sheet)
            } },
            { what: "the compose window opens", until: () => compose.windows.length === 1 && compose.windows[0].visible, then: () => {
                compose.outbox = [{ id: 1, state: "queued", subject: "Waiting" }]
                main.close()
            } },
            { what: "mail in the Outbox: the close asks first, as Ctrl Q does", until: () => compose.quitDialog.opened, then: () => {
                check(main.visible && !compose.quitting && !test.quitAsked, "the window stays, and nothing quits yet")
                check(compose.windows.length === 1 && compose.windows[0].visible, "the compose window stays")
                compose.quitDialog.reject()
            } },
            { what: "Cancel keeps Hyperbox open", until: () => !compose.quitDialog.visible, then: () => {
                check(main.visible && !compose.quitting && !test.quitAsked, "the window stays open")
                check(test.cancels === 1, "the quit is cancelled once, got " + test.cancels)
                compose.outbox = []
                compose.windows[0].form.bodyEditor.insert(compose.windows[0].form.bodyEditor.length, "-closed")
                main.close()
            } },
            // The last step quits the app; the driver ends the test on that quit.
            { what: "the close quits, with the compose window's draft saved",
              until: () => test.quitAsked && String(test.drafts.find(d => d.id === test.id)?.snippet ?? "").replace(/\s/g, "").includes("kept-closed"),
              then: () => {
                  check(compose.quitting && !main.visible, "the quit flow ran and the window went")
                  Qt.quit()
              } },
        ]
    }
}
