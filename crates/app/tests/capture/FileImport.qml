import QtQuick
import Hyperbox
import Hyperbox.Ui
import "../qml"

// Captures of a Hyperbox file that comes in (artboard MoveIn, screens file-*), with a bridge that
// has no service. The out file's name picks the screen: opening, locked, wrong, choose, again,
// running, events, summary, problems (accounts and mail that did not come in), newer, damaged,
// room, full, ended.
//   hyperbox-capture file://$PWD/crates/app/tests/capture/FileImport.qml /tmp/file/choose.png 1280 800 dark
Item {
    id: test
    property bool busy: true
    width: 1280
    height: 800
    readonly property string name: Qt.application.arguments.filter(a => !a.startsWith("-qmljsdebugger="))[2].replace(/^.*\//, "").replace(/[-.].*$/, "")
    readonly property var plan: ({ state: "open", exportedAt: 1798000000, accounts: 3, known: name === "again" ? 2 : 0, events: 1204, mail: 39870,
        parts: { accounts: true, signIns: name !== "again", settings: true, events: true, mail: true } })
    readonly property var result: ({ state: "done", added: 3, name: "Gmail", askSignIn: 0, failed: [], why: "", settings: {}, words: [], mailLeftOut: 0, restores: true })

    FakeHyperboxFile { id: fake }
    FileImport {
        id: page
        anchors.fill: parent
        file: fake
        firstRun: test.name !== "again"
        openDialog: () => {}
    }
    Timer {
        running: true
        interval: 100
        onTriggered: {
            const mail = { running: true, paused: false, phase: "mail", name: "Gmail", done: 3120, total: 4060, seconds: 120, mail: 3120, events: 12, refused: 0 }
            const only = { opening: { state: "opening" }, locked: { state: "locked", wrong: false }, wrong: { state: "locked", wrong: true },
                           newer: { state: "newer" }, damaged: { state: "damaged" }, room: { state: "full" } }[test.name]
            if (only) {
                if (test.name === "wrong") page.passwordField.text = page.password = "correct hose"
                fake.imports(only)
            } else {
                fake.imports(test.plan)
                page.take = Object.assign({}, page.take, ["choose", "again"].includes(test.name) ? {} : { events: true, mail: true })
                switch (test.name) {
                case "running": fake.imports({ state: "running", phase: "accounts", done: 1, total: 3 }); break
                case "events":
                    fake.imports(test.result)
                    fake.restores(Object.assign({}, mail, { phase: "events", done: 310, total: 1204 }))
                    break
                case "summary": fake.imports(test.result); fake.restores(mail); break
                case "problems":
                    fake.imports(Object.assign({}, test.result, { added: 2, askSignIn: 1, failed: ["ana@example.org"], why: "The keyring does not answer.", mailLeftOut: 214 }))
                    fake.restores(Object.assign({}, mail, { running: false }))
                    break
                case "full": fake.imports({ state: "full", needs: 2791728742, free: 1181116006 }); break
                case "ended": fake.imports({ state: "failed", why: "" }); break
                }
            }
            settle.start()
        }
    }
    Timer { id: settle; interval: 1500; onTriggered: test.busy = false }
}
