// env: HYPERBOX_DATA_DIR=.
// env: QV4_GC_TIMELIMIT=0
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. The first start on an empty store (the test's own TMPDIR,
// offline: no keyring and no sync) with a Hyperbox file: "Import a Hyperbox file" on the first
// page, what is in the file, Back, the import on the real bridge, and "Open the inbox" with the
// account that came in. The file is the fixture of the format's version 1.
// The whole mail view is made in one go here, and Qt's incremental collector then drops parts of
// it in one run of six under load (QTBUG-152364, docs/agents/qml.md): it is off.
Item {
    id: test
    readonly property bool busy: driver.busy
    onBusyChanged: if (!busy) app.close()
    BookingHarness { id: app }
    readonly property string file: Qt.resolvedUrl("../../../migrate/tests/fixtures/file/v1.hyperbox")
    function check(ok, what) { app.check(ok, what) }
    function setup() { return app.find(i => i.fileImport !== undefined && i.chooseImports !== undefined) }
    function into() { return setup()?.fileImport.item ?? null }

    StepDriver {
        id: driver
        windows: app.main ? [app.main] : []
        timeout: 15000
        steps: [
            { what: "the first page", until: () => !!app.main && !!test.setup() && app.settled(setup().fileButton), then: () => {
                setup().openFileDialog = () => Qt.callLater(() => into().open(test.file))
                app.click(setup().fileButton)
            } },
            { what: "what is in the file", until: () => into()?.shownView === "choose" && app.settled(into().primaryButton), then: () => {
                check(into().plan.accounts === 1 && into().plan.known === 0 && into().take.accounts && !into().take.mail, "one new account, and no mail")
                app.click(into().secondaryButton)
            } },
            { what: "Back: the first page again", until: () => into() === null && app.settled(setup().fileButton), then: () => app.click(setup().fileButton) },
            { what: "the file again", until: () => into()?.shownView === "choose" && app.settled(into().primaryButton), then: () => app.click(into().primaryButton) },
            { what: "the account came in", until: () => into()?.shownView === "summary" && app.settled(into().primaryButton), then: () => {
                check(into().answer.added === 1 && into().answer.askSignIn === 1 && into().answer.name === "Work", "the summary, got " + HyperboxFile.importState)
                app.click(into().primaryButton)
            } },
            { what: "the inbox", until: () => !!app.shell() && !app.main.setupShown, then: () => {
                const accounts = JSON.parse(MailService.accountsJson)
                check(accounts.length === 1 && accounts[0].address === "ana@example.com" && accounts[0].name === "Work", "got " + MailService.accountsJson)
            } },
            // The shell is made while the page fades: the test ends when both are done.
            { what: "the first page is gone", until: () => setup() === null && app.shell().compose !== null && app.settled(app.shell()) }
        ]
    }
}
