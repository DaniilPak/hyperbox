import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"
import "../../../ui/tests/support/reveal.js" as Scroll

// Run by crates/app/tests/qml.rs. Settings › Import and export (artboard SettingsLayout, views
// io-*) and the pages of a Hyperbox file that comes in (MoveIn, file-*), on a bridge with no
// service. Real clicks on each part, the lock, Export, Cancel, and on each row and
// button of the import; what the bridge is asked is checked.
Item {
    id: test
    readonly property bool busy: driver.busy
    width: 900
    height: 1300
    property var asked: []
    property int dialogs: 0
    readonly property var plan: ({ state: "open", exportedAt: 1798000000, accounts: 3, known: 0,
        parts: { accounts: true, signIns: true, settings: true } })
    readonly property var result: ({ state: "done", added: 3, name: "Work", askSignIn: 0, failed: [], why: "", settings: {}, words: [] })

    function check(ok, what) { if (!ok) driver.fail(what) }
    function same(got, want, what) {
        check(JSON.stringify(got) === JSON.stringify(want), what + ", got " + JSON.stringify(got))
    }
    function click(item) {
        check(item && item.visible && item.enabled, "clickable: " + (item ? item.text || item.name : "null"))
        Scroll.reveal(item)
        events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
    }

    TestEvent { id: events }
    FakeHyperboxFile { id: fake }

    ImportExportPage {
        id: page
        anchors.fill: parent
        visible: !into.shown
        file: fake
        accounts: [{ id: 1, name: "Gmail" }, { id: 2, name: "Work" }]
        settings: () => '{"appearance/mode":"dark"}'
        openDialog: d => { test.dialogs += 1; page.exportTo(d.selectedFile) }
        onNotice: (text, action, run) => { test.asked.push(text); run() }
        onFileRequested: test.asked.push("file")
        onAccountsRequested: test.asked.push("accounts")
    }
    FileImport {
        id: into
        anchors.fill: parent
        file: fake
        settings: () => '{"appearance/mode":"dark"}'
        openDialog: () => test.dialogs += 1
        onClosed: test.asked.push("closed")
        onFinished: name => test.asked.push("finished " + name)
        onUpdatesRequested: test.asked.push("updates")
    }

    StepDriver {
        id: driver
        steps: [
            { what: "the page: accounts and settings are on", then: () => {
                check(test.dialogs === 1 && !into.shown, "the import asks for a file, and shows nothing before it has one")
                test.dialogs = 0
                check(page.part("accounts").on && page.part("settings").on && !page.part("signIns").on
                    && !page.lockSwitch.checked, "the first choice")
                check(page.exportButton.enabled, "Export is ready")
                click(page.part("accounts").box)
                click(page.part("settings"))
            } },
            { what: "nothing is chosen", until: () => !page.anything, then: () => {
                check(!page.exportButton.enabled && page.statusLabel.text === "Choose at least one part", "no export of nothing")
                click(page.part("signIns").box)
            } },
            { what: "sign-ins need the accounts and a password", until: () => page.withSignIns, then: () => {
                check(page.withAccounts && page.lockSwitch.checked && !page.lockSwitch.enabled, "accounts on, the lock is forced")
                check(page.passwordField.visible && !page.exportButton.enabled, "no export with no password")
                page.passwordField.text = "correct horse"
                page.repeatField.text = "correct hose"
            } },
            { what: "two passwords that differ", then: () => {
                check(page.repeatField.error !== "" && !page.exportButton.enabled, "it says so")
                page.repeatField.text = "correct horse"
            } },
            { what: "Export", until: () => page.exportButton.enabled, then: () => {
                click(page.exportButton)
                const [name, choice, settings] = fake.last
                check(name === "exportFile" && test.dialogs === 1, "it asks where, then exports")
                check(/\/Hyperbox \d{4}-\d\d-\d\d\.hyperbox$/.test(choice.file), "the file's name, got " + choice.file)
                delete choice.file
                same(choice, { accounts: true, settings: false, signIns: true, password: "correct horse" }, "the choice")
                same(settings, { "appearance/mode": "dark" }, "the settings")
                fake.exports({ state: "running" })
            } },
            { what: "it runs: no choice changes", until: () => page.working, then: () => {
                check(!page.part("settings").box.enabled && !page.passwordField.visible, "the parts are off")
                events.mouseClick(page.part("settings"), 200, 20, Qt.LeftButton, Qt.NoModifier, -1)
                check(!page.withSettings, "a click on a row changes nothing")
                click(page.exportButton)
                check(fake.last[0] === "stopExport", "Cancel stops it")
                fake.exports({ state: "done", at: Date.now(), file: "/tmp/Hyperbox.hyperbox", folder: "tmp", size: 9 })
            } },
            { what: "the file is ready", until: () => page.exported === "done", then: () => {
                check(test.asked.pop() === "Exported to Hyperbox.hyperbox" && fake.last[0] === "showInFolder", "the toast and its action")
                check(page.passwordField.text === "" && page.repeatField.text === "", "the password is gone")
                check(page.status.tone === "ok" && /^Exported today at .* to tmp$/.test(page.statusLabel.text), "got " + page.statusLabel.text)
                click(page.part("settings"))
                check(fake.last[0] === "closeExport" && page.exported === "", "a new choice clears the result")
                fake.exports({ state: "full" })
                check(page.status.tone === "danger" && page.statusLabel.text === "The disk is full. Free some space, then export again.", "got " + page.statusLabel.text)
                page.mailApps = [{ name: "Thunderbird", accounts: [{ address: "a@example.com", kind: "imap" }, { address: "b@example.com", kind: "pop" }] },
                                 { name: "Geary", accounts: [{ address: "A@example.com", kind: "imap" }] }]
                click(page.fileButton)
                click(page.appsButton)
                same(test.asked.splice(0), ["file", "accounts"], "the two ways in")
                check(page.appsText === "Thunderbird and Geary: 1 account you can add", "one address is one account, got " + page.appsText)
                page.mailApps = []
                check(!page.appsButton.enabled, "no app: off")
                // The file: a password first.
                into.open("file:///tmp/a.hyperbox")
                same(fake.last, ["openFile", "file:///tmp/a.hyperbox", ""], "no password at first")
                fake.imports({ state: "locked", wrong: false })
            } },
            { what: "the file has a password", until: () => into.shownView === "locked", then: () => {
                check(!into.primaryButton.enabled, "Unlock waits for it")
                into.passwordField.text = "wrong"
                click(into.primaryButton)
                same(fake.last, ["openFile", "file:///tmp/a.hyperbox", "wrong"], "Unlock")
                fake.imports({ state: "opening" })
                check(into.view === "locked" && into.primaryButton.loading, "the page stays while it opens")
                fake.imports({ state: "locked", wrong: true })
                check(into.passwordField.error !== "", "the wrong password")
                into.passwordField.text = "right"
                check(into.passwordField.error === "", "a new one is not wrong yet")
                into.unlock()
                fake.imports(Object.assign({}, test.plan, { known: 2 }))
            } },
            { what: "a Hyperbox with accounts: nothing here changes unless the person says so", until: () => into.shownView === "choose", then: () => {
                same(into.take, { accounts: true, signIns: true, settings: false }, "the first choice")
                check(into.row("accounts").detail === "1 new, 2 already here", "got " + into.row("accounts").detail)
                check(into.row("settings").detail === "Replaces the settings here", "got " + into.row("settings").detail)
                click(into.row("accounts").box)
                check(!into.take.signIns && into.row("signIns").off, "no accounts, no sign-ins")
                check(!into.primaryButton.enabled, "nothing is chosen")
                click(into.row("accounts"))
                click(into.row("settings").box)
                click(into.primaryButton)
                same(fake.last, ["importFile", { accounts: true, signIns: true, settings: true }, { "appearance/mode": "dark" }], "Import")
                fake.imports({ state: "running" })
            } },
            { what: "it runs", until: () => into.shownView === "running", then: () => {
                same(into.steps.map(s => s.state), ["run", "wait"], "the steps")
                click(into.primaryButton)
                check(fake.last[0] === "stopImport", "Cancel")
                fake.imports(test.result)
            } },
            { what: "the summary", until: () => into.shownView === "summary", then: () => {
                same(into.steps.map(s => [s.state, s.label, s.meta]), [["done", "Accounts", "3 added"], ["done", "Settings", null]], "what came in")
                click(into.primaryButton)
                same(test.asked.splice(0), ["finished Work"], "Open the inbox")
                check(fake.last[0] === "closeFile" && !into.shown, "the file closes")
                into.firstRun = true
                fake.imports(test.plan)
            } },
            { what: "the first start takes the settings too", until: () => into.shownView === "choose", then: () => {
                check(into.take.settings, "settings are on")
                click(into.primaryButton)
                fake.imports({ state: "failed", why: "x" })
            } },
            { what: "it did not finish", until: () => into.shownView === "ended", then: () => {
                click(into.primaryButton)
                same(fake.last, ["openFile", "file:///tmp/a.hyperbox", "right"], "Import again opens the same file")
                fake.imports({ state: "full" })
            } },
            { what: "no space to unlock the file", until: () => into.shownView === "room", then: () => {
                click(into.primaryButton)
                same(fake.last, ["openFile", "file:///tmp/a.hyperbox", "right"], "Try again")
                fake.imports({ state: "damaged" })
            } },
            { what: "a damaged file", until: () => into.shownView === "damaged", then: () => {
                const before = test.dialogs
                click(into.primaryButton)
                check(test.dialogs === before + 1, "Choose another file")
                into.firstRun = false
                fake.imports({ state: "newer" })
            } },
            { what: "a file of a newer Hyperbox", until: () => into.shownView === "newer", then: () => {
                click(into.primaryButton)
                same(test.asked.splice(0), ["closed", "updates"], "Check for updates")
                fake.imports({ state: "unreadable" })
            } },
            { what: "Back", until: () => into.shownView === "unreadable", then: () => {
                click(into.secondaryButton)
                same(test.asked.splice(0), ["closed"], "Back")
            } }
        ]
    }
}
