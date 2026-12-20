import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A self-hosted server that offers JMAP beside IMAP, on the
// real AccountSetup in the demo service (no network): the test sends AccountSetup's answers.
// Before the check, setup names the JMAP server found. After it, setup names what the check
// passed: when the server refused JMAP and IMAP passed, the cards show the IMAP and SMTP
// hosts and the save gets no JMAP session, so a card never says JMAP for an IMAP account.
Item {
    id: test
    readonly property bool busy: driver.busy
    readonly property string session: "https://mail.self.example/jmap/session"

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function click(item) {
        check(item && item.visible && item.enabled, "clickable: " + (item ? item.text || item.label : "null"))
        if (item) events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
    }
    function type(text) {
        for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1)
    }
    readonly property var settings: ({
        imap: { host: "mail.self.example", port: 993, security: "tls" },
        smtp: { host: "smtp.self.example", port: 465, security: "tls" },
        user: "ada@self.example", sent_copy: true
    })
    // The check passed, with an Archive folder missing so the limits page shows what passed.
    function checked(jmap) {
        AccountSetup.checked(JSON.stringify({ ok: true, can_move: true, has_archive: false,
            settings: test.settings, jmap: jmap }))
    }

    TestEvent { id: events }

    AddAccount {
        id: flow
        anchors.fill: parent
        googleSignIn: true
        firstRun: false
    }

    StepDriver {
        id: driver
        timeout: 3000
        steps: [
            { what: "the chooser shows", until: () => flow.settled && flow.step === "welcome",
              then: () => {
                  Theme.motionScale = 0
                  click(flow.otherButton)
              } },
            { what: "the address", until: () => flow.settled && flow.step === "address" && flow.addressField.input.activeFocus,
              then: () => {
                  type("ada@self.example")
                  AccountSetup.found(JSON.stringify({
                      address: "ada@self.example", duplicate: false, known: "", name: "self.example",
                      source: "autoconfig", from: "autoconfig", verified: true, calendar: false,
                      calendar_host: null, profile: "generic", fallback_user: null,
                      help: { app_password: null, settings: null, plans: null },
                      settings: test.settings, jmap: test.session
                  }))
              } },
            { what: "the JMAP server found", until: () => flow.settled && flow.result === "settings" && flow.passwordField.input.activeFocus,
              then: () => {
                  check(flow.jmapHost === "mail.self.example", "the JMAP host, got " + flow.jmapHost)
                  check(flow.foundCard.facts[0].value === "mail.self.example · JMAP",
                        "the card names JMAP, got " + JSON.stringify(flow.foundCard.facts))
                  check(flow.checkRequest().jmap === test.session, "the check tries JMAP first")
                  type("app-password")
                  // The server refused JMAP; IMAP and SMTP passed.
                  test.checked(undefined)
              } },
            { what: "IMAP passed: the limits page names IMAP and SMTP", until: () => flow.settled && flow.step === "limits",
              then: () => {
                  check(flow.jmapHost === "", "no JMAP host after an IMAP check, got " + flow.jmapHost)
                  check(flow.statusCard.detail === "mail.self.example · smtp.self.example",
                        "the passed servers, got " + flow.statusCard.detail)
                  check(flow.saveRequest().jmap === null, "the save makes an IMAP account")
                  // The same server again, this time JMAP passed.
                  test.checked(test.session)
              } },
            { what: "JMAP passed: the limits page names JMAP", until: () => flow.statusCard.detail === "mail.self.example · JMAP",
              then: () => check(flow.saveRequest().jmap === test.session, "the save makes a JMAP account") }
        ]
    }
}
