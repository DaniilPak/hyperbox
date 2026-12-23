import QtCore
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A whole Hyperbox file on the real window and the real bridge, in
// the demo: Settings › Import and export writes the settings to a file with a password; the person
// changes them; the file opens with its password and its settings come back at once, live. The
// accounts here stay as they are.
Item {
    id: test
    readonly property bool busy: driver.busy
    onBusyChanged: if (!busy) app.close()
    BookingHarness { id: app }
    readonly property string target: StandardPaths.writableLocation(StandardPaths.TempLocation) + "/flow.hyperbox"
    property string accounts
    function check(ok, what) { app.check(ok, what) }
    function pages() { return app.find(i => i.sectionPages !== undefined && i.openAgent !== undefined) }
    function page() { return pages().importExportPage }
    function into() { return pages().fileImport.item }

    StepDriver {
        id: driver
        windows: app.main ? [app.main] : []
        timeout: 15000
        steps: [
            { what: "the app is up", until: () => !!app.main && !!app.shell(), then: () => app.main.openSettingsSection(qsTr("Import and export")) },
            { what: "the page", until: () => !!page().visible && app.settled(page().exportButton), then: () => {
                test.accounts = MailService.accountsJson
                pages().appearance.density = "comfortable"
                pages().privacy.gravatar = true
                page().openDialog = () => page().exportTo(test.target)
                pages().openFileDialog = () => into().open(test.target)
                app.click(page().lockSwitch)
            } },
            { what: "a password", until: () => page().passwordField.visible, then: () => {
                page().passwordField.text = page().repeatField.text = "correct horse"
                app.click(page().exportButton)
            } },
            { what: "the file is there", until: () => page().exported === "done", then: () => {
                check(page().exporting.size > 0 && pages().toast.action === "Show in folder", "the toast")
                pages().appearance.density = "compact"
                pages().privacy.gravatar = false
                app.click(page().fileButton)
            } },
            { what: "it is locked", until: () => into()?.shownView === "locked", then: () => {
                check(!pages().stack.visible, "in place of the section")
                into().passwordField.text = "wrong"
                into().unlock()
            } },
            { what: "a wrong password", until: () => into().passwordField.error !== "", then: () => {
                into().passwordField.text = "correct horse"
                app.click(into().primaryButton)
            } },
            { what: "what is in it", until: () => into().shownView === "choose" && app.settled(into().primaryButton), then: () => {
                check(into().plan.known === into().plan.accounts && into().row("accounts").detail === "All are here already", "every account is here")
                app.click(into().row("accounts").box)
                app.click(into().row("settings").box)
                app.click(into().primaryButton)
            } },
            { what: "the settings are back, at once", until: () => into().shownView === "summary" && app.settled(into().primaryButton), then: () => {
                check(pages().appearance.density === "comfortable" && pages().privacy.gravatar, "both settings")
                check(MailService.accountsJson === test.accounts, "the accounts are as they were")
                app.click(into().primaryButton)
            } },
            { what: "the mail", until: () => !app.main.settingsOpen }
        ]
    }
}
