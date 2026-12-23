import QtCore
import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Aliases in the real window, in the demo mail. One state per run:
//   HYPERBOX_DEMO_ALIASES=on hyperbox-capture file://$PWD/crates/app/tests/capture/AliasesApp.qml <dir>/<state>-dark-1440x900.png 1440 900
// Before the first alias (no HYPERBOX_DEMO_ALIASES): menu, menuNoTo, intro, introNoTo, introReply,
// check, yours, slow, lost, offline, problem, ready, readyReply, pending, stopped, stoppedOffline,
// replyMenu, account (Settings), accountIntro.
// With aliases: list, name, taken, short, failed, off, chosen, accountList, new, rename, down.
Item {
    id: test
    readonly property bool busy: true
    readonly property var args: Qt.application.arguments.filter(a => !a.startsWith("-qmljsdebugger="))
    readonly property var parts: String(args[2]).split("/").pop().replace(/\.png$/, "").match(/^(\w+)-(dark|light)-(\d+)x(\d+)$/)
    readonly property string state: parts[1]
    readonly property bool settings: /^(account|new|rename|down)/.test(state)
    readonly property bool reply: /[rR]eply/.test(state)
    readonly property bool inSetup: /^(intro|check|yours|slow|lost|offline|problem|ready|accountIntro)/.test(state)
    Settings { id: look; location: AppInfo.settingsFile; category: "appearance" }
    Settings { id: placement; location: AppInfo.settingsFile; category: "window" }
    Component.onCompleted: {
        look.setValue("mode", test.parts[2])
        look.setValue("theme", "hyperbox")
        placement.setValue("normalBounds", Qt.rect(0, 0, Number(test.parts[3]), Number(test.parts[4])))
        placement.setValue("maximized", false)
        look.sync()
        loader.active = true
    }
    Loader { id: loader; active: false; sourceComponent: Main { width: Number(test.parts[3]); height: Number(test.parts[4]) } }
    readonly property var main: loader.item
    function find(item, match) {
        if (!item || !item.visible) return null
        if (match(item)) return item
        for (const c of item.children ?? []) { const hit = find(c, match); if (hit) return hit }
        return null
    }
    function shell() { return find(main.contentItem, i => i.compose !== undefined && i.go !== undefined) }
    function pages() { return find(main.contentItem, i => i.sectionPages !== undefined && i.openAccount !== undefined) }
    function gmail() { return JSON.parse(MailService.accountsJson).find(a => a.address === "sam@example.com") }
    function form() { return reply ? shell().compose.replyEditor : shell().compose.sheet }
    property var flow: null
    property var setup: null

    function openSetup() {
        const page = state.replace(/NoTo|Reply|^account/g, "").toLowerCase()
        setup = settings ? pages().accountPage.aliases.setup : null
        if (settings) { pages().accountPage.aliases.setUp(); setup = setup.item }
        else { form().aliasAsked("open", ""); form().aliasAsked("setup", ""); setup = flow.aliasSetup() }
        if (page === "intro") return
        const next = setup.view.next?.address ?? "sleepy.otter42@alias.example"
        setup.planned = true
        setup.view = { ready: false, step: page, address: next, next: null }
    }
    function act() {
        const f = settings ? null : form()
        const aliases = settings ? pages().accountPage.aliases : null
        if (inSetup) return openSetup()
        switch (state) {
        case "accountList": return pages().accountPage.clearToast(aliases)
        case "account": return
        case "new": return aliases.make()
        case "rename": aliases.make(); return
        case "down": Aliases.useDemo("offline"); aliases.refresh(); return pages().accountPage.clearToast(aliases)
        case "chosen": return f.fromChanged("lucky.maple31@alias.example")
        case "failed": case "off":
            f.aliasOffer = Object.assign({}, f.aliasOffer, { error: state === "off" ? "offline" : "server" })
            return f.fromSelect.openList()
        case "pending": case "stopped": case "stoppedOffline": {
            const own = f.fromAddress
            f.accounts = [{ address: own, name: "", tone: 1, hosted: null },
                { address: "sleepy.otter42@alias.example", name: "", tone: 1, hosted: { id: 0, note: "City Flats", enabled: true, used: false, pending: true } }]
            f.fromAddress = "sleepy.otter42@alias.example"
            f.aliasOffer = { ready: false, reply: false, known: true, next: null, error: "", step: { pending: "check", stopped: "lost", stoppedOffline: "offline" }[state] }
            return
        }
        default: f.fromSelect.openList()
        }
    }
    function after() {
        if (state === "rename") pages().accountPage.aliases.edit(pages().accountPage.aliases.aliases[0].address)
        if (!["name", "taken", "short"].includes(state)) return
        form().fromField.edit("new")
        if (state === "name") return
        form().aliasOffer = Object.assign({}, form().aliasOffer, { nameError: state })
    }
    property double mark: 0
    function since(ms) { return Date.now() - mark > ms }
    StepDriver {
        windows: test.main ? [test.main] : []
        timeout: 20000
        steps: [
            { what: "the window is open", until: () => !!test.main && test.main.visible,
              then: () => {
                  test.main.width = Number(test.parts[3])
                  test.main.height = Number(test.parts[4])
              } },
            { what: "the mail is there", until: () => !!test.shell() && !!test.shell().thread && !!test.gmail(),
              then: () => {
                  test.flow = test.shell().compose
                  test.mark = Date.now()
                  if (test.settings) {
                      test.main.openSettingsSection(qsTr("Accounts"))
                      Qt.callLater(() => test.pages().openAccount(test.gmail().id))
                  } else if (test.reply) test.flow.reply(false)
                  else test.flow.newMessage()
              } },
            { what: "the page is open", until: () => test.since(600) && (test.settings ? !!test.pages()?.accountPage.visible : test.reply ? test.flow.replying : test.flow.sheet.opened),
              then: () => {
                  test.mark = Date.now()
                  if (test.settings) return
                  if (test.reply) return test.flow.replyEditor.editor.insert(0, "Yes, the address is correct. Thank you!")
                  if (!test.state.includes("NoTo")) test.flow.editRecipients(false, [{ name: "City Flats", email: "rentals@cityflats.example", invalid: false }], "to")
                  test.flow.sheet.subject = "Two-room flat on Mill Street"
                  test.flow.sheet.bodyEditor.insert(0, "Hello,\n\nIs the flat still free? I would like to see it this week.")
                  test.flow.chooseFrom(false, "sam@example.com")
              } },
            { what: "ready to act", until: () => test.since(700), then: () => { test.mark = Date.now(); test.act() } },
            { what: "the first change", until: () => test.since(900), then: () => { test.mark = Date.now(); test.after() } },
            { what: "settled", until: () => test.since(1300),
              then: () => test.main.contentItem.Window.window.contentItem.grabToImage(r => { r.saveToFile(test.args[2]); Qt.quit() }) }
        ]
    }
}
