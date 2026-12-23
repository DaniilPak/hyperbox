import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import Hyperbox
import Hyperbox.Ui

// A Hyperbox file comes in (artboard MoveIn, screens file-*; docs/adr/0030): its password when it
// has one, what to take from it, the import, and what came in. At first start and in Settings ›
// Import and export, on the page of the account setup.
//     FileImport { firstRun: true; settings: () => moved.all(); onClosed: …; onFinished: name => … }
// It opens the file dialog itself and stays hidden (`shown`) until a file is chosen: the page
// under it shows on. An import that runs already shows at once. HyperboxFile does the work, and
// goes on when this page is gone; Main.qml writes the settings that came in.
Rectangle {
    id: root

    // No account is here yet: the settings of the file come in too, unless the person says no.
    property bool firstRun: false
    // Every setting now, as JSON (MovedSettings.all).
    property var settings: () => "{}"
    // Seams for tests: the bridge, and the system's file dialog.
    property QtObject file: HyperboxFile
    property var openDialog: d => d.open()

    // Nothing came in, or the person goes back.
    signal closed()
    // "Open the inbox": `name` is the first new account ("": none is new).
    signal finished(string name)
    // "Check for updates", for a file of a newer Hyperbox.
    signal updatesRequested()

    readonly property bool shown: view !== ""
    // Accounts came in, or can at any moment: the first start does not end under this page.
    readonly property bool busy: ["running", "summary"].includes(view)

    // ---- The state ----

    readonly property var answer: JSON.parse(file.importState)
    readonly property var restoring: JSON.parse(file.restoreState)
    readonly property string answered: answer.state ?? ""
    // The file's path and password, to open it again. Only here, and gone with this page.
    property string path: ""
    property string password: ""
    // What is in the file, and what the person takes.
    property var plan: null
    property var take: ({})
    // The person goes on while events still come in.
    property bool goesOn: false
    // The person gave a password: its page stays while the file opens.
    property bool unlocking: false
    // "Back" from a full disk: the choice again.
    property bool chooses: false

    readonly property bool eventsComeIn: answered === "done" && answer.restores && take.events === true && !goesOn
        && (restoring.phase === undefined || (restoring.running && ["", "events"].includes(restoring.phase)))
    // "" | opening | locked | newer | damaged | unreadable | room (no space to open it) | choose |
    // running | summary | full | ended
    readonly property string view: {
        switch (answered) {
        case "": return ""
        case "open": return "choose"
        case "full": return plan === null ? "room" : chooses ? "choose" : "full"
        case "running": return "running"
        case "done": return eventsComeIn ? "running" : "summary"
        case "stopped":
        case "failed": return "ended"
        case "opening": return unlocking ? "locked" : "opening"
        }
        return answered
    }
    onAnsweredChanged: settle()
    Component.onCompleted: {
        if (["done", "stopped", "failed"].includes(answered)) file.closeFile()
        settle()
        swap()
        if (view === "") openDialog(dialog)
    }
    function settle() {
        if (answered !== "open") return
        const p = answer.parts
        plan = answer
        chooses = false
        goesOn = false
        take = { accounts: p.accounts, signIns: p.accounts && p.signIns, settings: p.settings && firstRun, events: false, mail: false }
    }

    function open(url) {
        path = url
        password = ""
        unlocking = false
        plan = null
        passwordField.text = ""
        file.openFile(path, "")
    }
    function unlock() {
        if (passwordField.text === "" || answered === "opening") return
        password = passwordField.text
        unlocking = true
        file.openFile(path, password)
    }
    function again() {
        if (path === "") return openDialog(dialog)
        plan = null
        unlocking = false
        file.openFile(path, password)
    }
    function close() {
        file.closeFile()
        closed()
    }
    function back() {
        if (view === "running") return
        if (view === "summary") return done()
        if (view === "full") chooses = true
        else close()
    }
    function done() {
        const name = answer.name ?? ""
        file.closeFile()
        finished(name)
    }
    function start() {
        if (primaryButton.enabled) file.importFile(JSON.stringify(take), settings())
    }
    // Sign-ins come with their accounts. Events and mail go into accounts that are here, or that
    // come in now.
    function toggle(part) {
        const next = Object.assign({}, take, { [part]: !take[part] })
        if (part === "accounts") next.signIns = next.accounts && plan.parts.signIns
        if (!next.accounts && plan.known === 0) next.events = next.mail = false
        take = next
    }
    function primary() {
        switch (shownView) {
        case "locked": return unlock()
        case "newer":
            if (firstRun) return Qt.openUrlExternally("https://hyperbox.email")
            close()
            return updatesRequested()
        case "damaged":
        case "unreadable": return openDialog(dialog)
        case "room":
        case "ended": return again()
        case "choose": return start()
        case "full": return back()
        case "running":
            if (answered === "running") file.stopImport()
            else goesOn = true
            return
        case "summary": return done()
        }
    }

    FileDialog {
        id: dialog
        title: qsTr("Choose a Hyperbox file")
        nameFilters: [qsTr("Hyperbox file (*.hyperbox)"), qsTr("All files (*)")]
        onAccepted: root.open(String(selectedFile))
        onRejected: if (!root.shown) root.closed()
    }

    // ---- The words ----

    readonly property var words: {
        const from = plan ? qsTr("Exported on %1").arg(Format.locale.toString(new Date(plan.exportedAt * 1000), "d MMMM yyyy")) : ""
        const name = answer.file ?? ""
        switch (shownView) {
        case "opening": return [qsTr("Opening the file"), name]
        case "locked": return [qsTr("This file has a password"), name]
        case "newer": return [qsTr("This file needs a newer Hyperbox"),
            qsTr("A newer version of Hyperbox exported it. Update Hyperbox, then import the file again.")]
        case "damaged": return [qsTr("Hyperbox could not read this file"),
            qsTr("The file is damaged or not complete. Copy it again from the other computer, or export a new one. Nothing changed here.")]
        case "unreadable": return [qsTr("Hyperbox could not read this file"),
            qsTr("The file is gone, or this computer does not let Hyperbox open it. Nothing changed here.")]
        case "room": return [qsTr("There is not enough free space"),
            qsTr("Hyperbox needs space to unlock the file. Free some space, then try again. Nothing changed here.")]
        case "full": return [qsTr("There is not enough free space"),
            qsTr("The mail in this file needs %1 and the disk has %2 free. Free some space or leave out mail. Nothing changed here.")
                .arg(Format.size(answer.needs ?? 0)).arg(Format.size(answer.free ?? 0))]
        case "choose": return [qsTr("Import from Hyperbox"), from]
        case "running": return [qsTr("Importing"), from]
        case "summary": return [firstRun || (answer.added ?? 0) > 0 ? qsTr("Your Hyperbox is here") : qsTr("The import is done"),
            qsTr("New mail syncs from your accounts now.")]
        case "ended": return [qsTr("The import did not finish"),
            qsTr("What came in stays. Import the file again to add the rest: nothing comes in twice.")]
        }
        return ["", ""]
    }
    readonly property int newAccounts: plan ? plan.accounts - plan.known : 0
    // The parts in the file: [{ part, name, detail, meta, off }].
    readonly property var parts: {
        if (!plan) return []
        const has = plan.parts
        const homeless = !take.accounts && plan.known === 0
        const count = (n, one, many) => n === 1 ? one : many.arg(Format.exactCount(n))
        return [
            { part: "accounts", name: qsTr("Accounts"), off: false,
              detail: plan.known === 0 ? count(plan.accounts, qsTr("1 account"), qsTr("%1 accounts"))
                  : newAccounts === 0 ? qsTr("All are here already")
                  : qsTr("%1 new, %2 already here").arg(newAccounts).arg(plan.known), meta: "" },
            { part: "signIns", name: qsTr("Passwords and sign-ins"), off: !take.accounts, detail: qsTr("No new sign-in"), meta: "" },
            { part: "settings", name: qsTr("Settings"), off: false,
              detail: firstRun ? qsTr("Appearance, keyboard and more") : qsTr("Replaces the settings here"), meta: "" },
            { part: "events", name: qsTr("Events"), off: homeless, detail: qsTr("Only the missing ones"),
              meta: count(plan.events, qsTr("1 event"), qsTr("%1 events")) },
            { part: "mail", name: qsTr("Mail"), off: homeless, detail: qsTr("Only the missing ones"),
              meta: count(plan.mail, qsTr("1 message"), qsTr("%1 messages")) }
        ].filter(p => has[p.part])
    }
    // Their names alone, for the rows: a new choice keeps each row and its focus.
    readonly property string partNames: plan ? ["accounts", "signIns", "settings", "events", "mail"].filter(p => plan.parts[p]).join(" ") : ""
    readonly property string note: {
        if (!plan) return ""
        if (firstRun) return plan.parts.events || plan.parts.mail
            ? qsTr("Your mail and events also come from your accounts. Import them only to put back what is no longer there.") : ""
        const safe = qsTr("Hyperbox never deletes mail, events or accounts when it imports.")
        return plan.parts.signIns || newAccounts === 0 ? safe
            : safe + " " + (newAccounts === 1 ? qsTr("This file has no passwords, so you sign in to the new account.")
                                              : qsTr("This file has no passwords, so you sign in to the new accounts."))
    }
    function ofTotal(done, total) {
        return total > 0 ? qsTr("%1 of %2").arg(Format.exactCount(done)).arg(Format.exactCount(total)) : ""
    }
    readonly property var steps: {
        const list = []
        const phase = answered === "running" ? answer.phase ?? "accounts" : "done"
        const at = ["accounts", "settings", "copy", "done"].indexOf(phase)
        const state = step => step < at ? "done" : step === at ? "run" : "wait"
        const ended = shownView === "summary"
        if (take.accounts) {
            const failed = answer.failed ?? []
            list.push({ state: state(0), label: qsTr("Accounts"),
                meta: phase === "accounts" ? ofTotal(answer.done ?? 0, answer.total ?? 0)
                    : phase !== "done" ? "" : answer.added > 0 ? qsTr("%1 added").arg(answer.added) : qsTr("nothing new") })
            if (ended && failed.length > 0)
                list.push({ state: "warn", label: failed.length === 1 ? qsTr("1 account did not come in") : qsTr("%1 accounts did not come in").arg(failed.length),
                            detail: failed.join(", ") + (answer.why ? "\n" + answer.why : "") })
            if (ended && answer.askSignIn > 0)
                list.push({ state: "info", label: answer.askSignIn === 1 ? qsTr("Sign in to 1 account") : qsTr("Sign in to %1 accounts").arg(answer.askSignIn),
                            detail: qsTr("The file has no sign-in for it. Open Settings › Accounts.") })
        }
        if (take.settings) list.push({ state: state(1), label: qsTr("Settings") })
        const r = restoring
        const waits = r.running === true && !["check", "events", "mail"].includes(r.phase)
        if (take.events) {
            const runs = phase === "done" && answer.restores && r.running === true && r.phase === "events"
            list.push({ state: phase === "copy" || runs || eventsComeIn ? "run" : phase === "done" ? (waits ? "wait" : "done") : "wait",
                label: qsTr("Events"),
                meta: runs ? ofTotal(r.done, r.total) : phase !== "done" || eventsComeIn ? ""
                    : waits ? qsTr("later") : r.events > 0 && answer.restores ? qsTr("%1 put back").arg(Format.exactCount(r.events)) : qsTr("nothing was missing") })
        }
        if (take.mail) {
            const goes = phase === "done" && answer.restores && (r.running === true || r.phase === undefined)
            list.push({ state: goes && ended ? (waits ? "wait" : "run") : ended ? "done" : "wait", label: qsTr("Mail"),
                meta: !ended ? qsTr("in the background") : waits ? qsTr("later")
                    : goes ? (r.phase === "mail" ? ofTotal(r.done, r.total) : qsTr("looking for what is missing"))
                    : r.mail > 0 && answer.restores ? qsTr("%1 put back").arg(Format.exactCount(r.mail)) : qsTr("nothing was missing"),
                detail: goes && ended ? (waits ? qsTr("Hyperbox goes on when your accounts connect.") : qsTr("You can use Hyperbox while this goes on.")) : "" })
        }
        const left = (answer.mailLeftOut ?? 0) + (answer.restores ? r.refused ?? 0 : 0)
        if (ended && left > 0)
            list.push({ state: "warn", label: left === 1 ? qsTr("1 message or event cannot go back") : qsTr("%1 messages or events cannot go back").arg(Format.exactCount(left)),
                        detail: qsTr("Their account does not take them, or it would invite the guests again.") })
        return list
    }

    // ---- The page ----

    // The view on show: it follows `view` in the middle of the page's fade.
    property string shownView: ""
    onViewChanged: {
        if (view === shownView) return
        if (view === "" || shownView === "") swap()
        else page.changeStep()
    }
    function swap() {
        shownView = view
        page.contentY = 0
        Qt.callLater(focusStep)
    }
    function focusStep() {
        if (!visible) return
        if (shownView === "locked") passwordField.input.forceActiveFocus(Qt.OtherFocusReason)
        else if (primaryButton.visible) primaryButton.forceActiveFocus(Qt.OtherFocusReason)
        else root.forceActiveFocus()
    }

    // For tests.
    readonly property alias primaryButton: primaryButton
    readonly property alias secondaryButton: secondaryButton
    readonly property alias passwordField: passwordField
    readonly property alias stepList: stepList
    readonly property alias title: words.title
    function row(part) {
        for (let i = 0; i < rows.count; i++) if (rows.itemAt(i).modelData === part) return rows.itemAt(i)
        return null
    }

    visible: shown
    readonly property bool islands: Theme.islands && width >= Theme.widthMedium
    color: islands ? Theme.navGround : Theme.canvas
    Rectangle {
        visible: root.islands
        anchors { fill: parent; margins: 6 }
        radius: Theme.radiusMd
        color: Theme.island
    }

    Keys.onEscapePressed: back()
    Keys.onReturnPressed: primary()
    Keys.onEnterPressed: primary()

    // A quick look at a small file shows no page of its own.
    property bool openingShown: false
    onAnswerChanged: if (answered !== "opening") openingShown = false
    Timer {
        running: root.answered === "opening" && !root.openingShown
        interval: Theme.timing.delaySpinner
        onTriggered: root.openingShown = true
    }

    OnboardPage {
        id: page
        anchors.fill: parent
        visible: root.shownView !== "opening" || root.openingShown
        columnWidth: root.shownView === "choose" ? 440 : 380
        step: stepColumn
        onStepSwapped: root.swap()

        readonly property int sceneSize: root.shownView === "choose" ? 120 : 200
        OnboardScene {
            Layout.alignment: Qt.AlignHCenter
            Layout.preferredWidth: page.sceneSize
            Layout.preferredHeight: Math.round(page.sceneSize * 182 / 160)
            kind: "mail"
            size: page.sceneSize
            ground: root.islands ? Theme.island : Theme.canvas
            mode: root.shownView === "running" ? "syncing" : root.shownView === "opening" ? "waiting" : "rest"
        }
        ColumnLayout {
            id: stepColumn
            Layout.fillWidth: true
            spacing: 0

            OnboardWords {
                id: words
                title: root.words[0]
                body: root.words[1]
            }
            // The slot (.ob-form, 320 px; the choice is wide).
            ColumnLayout {
                Layout.alignment: Qt.AlignHCenter
                Layout.fillWidth: false
                Layout.preferredWidth: root.shownView === "choose" ? 440 : 320
                Layout.topMargin: 24
                spacing: 14

                TextField {
                    id: passwordField
                    visible: root.shownView === "locked"
                    Layout.fillWidth: true
                    label: qsTr("Password")
                    icon: "lock"
                    echoMode: TextInput.Password
                    readOnly: root.answered === "opening"
                    error: root.answer.wrong === true && text === root.password
                        ? qsTr("This password does not open the file. Try again.") : ""
                }
                ColumnLayout {
                    visible: root.shownView === "choose"
                    Layout.fillWidth: true
                    spacing: 2
                    Accessible.role: Accessible.List
                    Accessible.name: inFile.text
                    Label {
                        id: inFile
                        Layout.fillWidth: true
                        Layout.bottomMargin: 2
                        style: Theme.text.caption
                        font.weight: Font.Medium
                        color: Theme.fgMuted
                        text: qsTr("In this file")
                    }
                    Repeater {
                        id: rows
                        model: root.partNames ? root.partNames.split(" ") : []
                        delegate: ImportRow {
                            required property string modelData
                            required property int index
                            readonly property var part: root.parts.find(p => p.part === modelData) ?? null
                            divider: index > 0
                            name: part?.name ?? ""
                            detail: part?.detail ?? ""
                            meta: part?.meta ?? ""
                            off: part?.off ?? false
                            on: root.take[modelData] === true
                            onToggled: root.toggle(modelData)
                        }
                    }
                }
                Label {
                    visible: root.shownView === "choose" && text !== ""
                    Layout.fillWidth: true
                    style: Theme.text.caption
                    color: Theme.fgMuted
                    wrapMode: Text.WordWrap
                    text: root.note
                }
                SetupSteps {
                    id: stepList
                    visible: ["running", "summary"].includes(root.shownView) && root.steps.length > 0
                    Layout.fillWidth: true
                    steps: root.steps
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.topMargin: 4
                    spacing: 6
                    Button {
                        id: primaryButton
                        visible: root.shownView !== "opening"
                        Layout.fillWidth: true
                        variant: root.shownView === "running" ? "secondary" : "primary"
                        size: "lg"
                        enabled: root.shownView === "locked" ? passwordField.text !== ""
                            : root.shownView !== "choose" || Object.values(root.take).some(on => on)
                        loading: root.shownView === "locked" && root.answered === "opening"
                        loadingLabel: qsTr("Unlocking…")
                        text: ({
                            locked: qsTr("Unlock"),
                            newer: root.firstRun ? qsTr("Open hyperbox.email") : qsTr("Check for updates"),
                            damaged: qsTr("Choose another file"),
                            unreadable: qsTr("Choose another file"),
                            room: qsTr("Try again"),
                            choose: qsTr("Import"),
                            full: qsTr("Change the choice"),
                            running: root.answered === "running" ? qsTr("Cancel") : qsTr("Continue in the background"),
                            summary: qsTr("Open the inbox"),
                            ended: qsTr("Import again")
                        })[root.shownView] ?? ""
                        onClicked: root.primary()
                    }
                    Button {
                        id: secondaryButton
                        // Another file, or the page before.
                        readonly property bool other: ["locked", "newer"].includes(root.shownView)
                        visible: !["running", "summary"].includes(root.shownView)
                        Layout.fillWidth: true
                        variant: "ghost"
                        size: "lg"
                        text: other ? qsTr("Choose another file") : root.shownView === "opening" ? qsTr("Cancel") : qsTr("Back")
                        onClicked: other ? root.openDialog(dialog) : root.close()
                    }
                }
            }
        }
    }
}
