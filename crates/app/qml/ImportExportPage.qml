import QtCore
import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import Hyperbox
import Hyperbox.Ui

// Settings › Import and export (artboard SettingsLayout, views io-*; docs/adr/0030). Export: the
// parts that go into one Hyperbox file, its password, and under them what the export does or did.
// Import: a Hyperbox file (FileImport) or the accounts of other mail apps (AddAccount), and the
// mail that goes back in the background after an import.
//     ImportExportPage { accounts: …; settings: () => moved.all(); onFileRequested: …;
//                        onAccountsRequested: …; onNotice: (text, action, run) => … }
SettingsPage {
    id: root

    // The accounts here: [{ id, name }].
    property var accounts: []
    // Every setting now, as JSON (MovedSettings.all).
    property var settings: () => "{}"
    // Migrate's answer (AddAccount.mailApps), or null until it comes.
    property var mailApps: null
    // Seams for tests: the bridge, and the system's file dialog.
    property QtObject file: HyperboxFile
    property var openDialog: d => d.open()

    signal fileRequested()
    signal accountsRequested()
    signal notice(string text, string action, var run)

    title: qsTr("Import and export")
    lede: qsTr("Move your Hyperbox to another computer, or keep a copy of it.")

    readonly property var exporting: JSON.parse(file.exportState)
    readonly property var restoring: JSON.parse(file.restoreState)
    readonly property bool importing: ["running", "done"].includes(JSON.parse(file.importState).state)
    readonly property string exported: exporting.state ?? ""
    readonly property bool working: exported === "running"

    // ---- What goes into the file ----

    property bool withAccounts: true
    property bool withSettings: true
    property bool withEvents: false
    property bool withSignIns: false
    // The accounts whose mail goes in, by id.
    property var mailOf: []
    property bool lockChosen: false
    readonly property var mailIds: accounts.map(a => a.id).filter(id => mailOf.includes(id))
    readonly property bool withMail: mailIds.length > 0
    readonly property bool anything: withAccounts || withSettings || withEvents || withSignIns || withMail
    // A file with sign-ins always has a password.
    readonly property bool locked: withSignIns || lockChosen
    readonly property bool passwordReady: !locked || (password.text !== "" && password.text === repeat.text)
    readonly property bool passwordsDiffer: repeat.text !== "" && password.text !== repeat.text
        && !(repeat.input.activeFocus && password.text.startsWith(repeat.text))

    // A new choice: what the last export said is about another file.
    function choose(change) {
        if (working) return
        change()
        if (exported !== "") file.closeExport()
    }
    function toggleMail() {
        mailOf = withMail ? [] : accounts.map(a => a.id)
    }
    function toggleMailOf(id) {
        mailOf = mailIds.includes(id) ? mailIds.filter(i => i !== id) : mailIds.concat([id])
    }
    function exportTo(url) {
        file.exportFile(JSON.stringify({ accounts: withAccounts, settings: withSettings, events: withEvents,
            signIns: withSignIns, mail: mailIds, password: locked ? password.text : "", file: String(url) }), settings())
    }
    onExportedChanged: {
        if (exported !== "done") return
        password.text = ""
        repeat.text = ""
        const path = exporting.file
        notice(qsTr("Exported to %1").arg(path.split(/[\\/]/).pop()), qsTr("Show in folder"), () => file.showInFolder(path))
    }

    FileDialog {
        id: dialog
        title: qsTr("Export your Hyperbox")
        fileMode: FileDialog.SaveFile
        defaultSuffix: "hyperbox"
        nameFilters: [qsTr("Hyperbox file (*.hyperbox)")]
        currentFolder: StandardPaths.writableLocation(StandardPaths.DocumentsLocation)
        onAccepted: root.exportTo(selectedFile)
    }
    function chooseTarget() {
        const folder = StandardPaths.writableLocation(StandardPaths.DocumentsLocation)
        dialog.selectedFile = folder + "/" + encodeURIComponent("Hyperbox " + Qt.formatDate(new Date(), "yyyy-MM-dd") + ".hyperbox")
        openDialog(dialog)
    }

    // ---- The words under the parts ----

    function timeLeft(seconds) {
        if (!seconds) return ""
        if (seconds < 90) return qsTr("about 1 minute left")
        const minutes = Math.round(seconds / 60)
        if (minutes < 90) return qsTr("about %1 minutes left").arg(minutes)
        return qsTr("about %1 hours left").arg(Math.round(minutes / 60))
    }
    function progress(p) {
        const parts = p.total > 0 ? [qsTr("%1 of %2").arg(Format.exactCount(p.done)).arg(Format.exactCount(p.total)), timeLeft(p.seconds)] : []
        return parts.filter(t => t !== "").join(" · ")
    }
    readonly property string exportWork: {
        switch (exporting.phase ?? "") {
        case "mail": return qsTr("Downloading mail from %1").arg(exporting.name)
        case "events": return qsTr("Reading events")
        case "write": return qsTr("Writing the file")
        }
        return exporting.name ? qsTr("Looking at the mail in %1").arg(exporting.name) : qsTr("Getting ready")
    }
    function missingText(e) {
        const m = e.missing[0]
        const why = m.reason === "offline" ? qsTr("%1 was offline.").arg(m.name)
            : m.reason === "auth" ? qsTr("%1 needs you to sign in again.").arg(m.name)
            : qsTr("%1 did not answer.").arg(m.name)
        if (e.missing.length > 1)
            return qsTr("The file is ready, but some mail from %1 did not download.").arg(e.missing.map(m => m.name).join(", "))
        const what = m.count === null ? qsTr("the mail from %1 did not download.").arg(m.name)
            : m.count === 1 ? qsTr("1 message from %1 did not download.").arg(m.name)
            : qsTr("%1 messages from %2 did not download.").arg(Format.exactCount(m.count)).arg(m.name)
        return qsTr("The file is ready, but %1").arg(what) + " " + why
    }
    // The line under the parts: { tone: "" | ok | warning | danger, text }.
    readonly property var status: {
        const e = exporting
        switch (exported) {
        case "done": {
            if (e.missing.length > 0) return { tone: "warning", text: missingText(e) }
            if (e.eventsLeftOut > 0)
                return { tone: "warning", text: e.eventsLeftOut === 1 ? qsTr("The file is ready, but 1 event stays out: only its server can repeat it.")
                    : qsTr("The file is ready, but %1 events stay out: only their server can repeat them.").arg(Format.exactCount(e.eventsLeftOut)) }
            const at = new Date(e.at)
            const today = Format.startOfDay(at) === Format.startOfDay(new Date())
            const day = today ? qsTr("today") : qsTr("on %1").arg(Format.monthDay(at, false))
            const time = at.toLocaleTimeString(Format.locale, Locale.ShortFormat)
            return { tone: "ok", text: qsTr("Exported %1 at %2 to %3").arg(day).arg(time).arg(e.folder) }
        }
        case "full":
            return { tone: "danger", text: e.needs > 0
                ? qsTr("The file needs %1 and the disk has %2 free. Free some space or leave out mail.").arg(Format.size(e.needs)).arg(Format.size(e.free))
                : qsTr("The disk is full. Free some space or leave out mail.") }
        case "failed": return { tone: "danger", text: qsTr("Hyperbox could not write the file. Choose another folder, then export again.") }
        }
        if (!anything) return { tone: "", text: qsTr("Choose at least one part") }
        if (withMail) return { tone: "", text: qsTr("The size depends on the mail in your accounts.") }
        if (withEvents) return { tone: "", text: qsTr("The size depends on the events in your accounts.") }
        return { tone: "", text: qsTr("About 60 KB") }
    }

    // ---- Other mail apps ----

    readonly property var offered: (mailApps ?? []).map(app => ({ name: app.name,
        addresses: app.accounts.filter(a => !a.added && a.kind !== "pop").map(a => a.address.toLowerCase()) })).filter(a => a.addresses.length > 0)
    readonly property int offeredCount: new Set(offered.reduce((all, a) => all.concat(a.addresses), [])).size
    readonly property string appsText: {
        if (mailApps === null) return qsTr("Looking for other mail apps on this computer")
        if (mailApps.length === 0) return qsTr("No other mail apps found on this computer")
        if (offeredCount === 0) return qsTr("Every account of your other mail apps is here already")
        const names = offered.map(a => a.name).filter((n, i, all) => all.indexOf(n) === i)
        const last = names.pop()
        const who = names.length > 0 ? qsTr("%1 and %2").arg(names.join(", ")).arg(last) : last
        return offeredCount === 1 ? qsTr("%1: 1 account you can add").arg(who) : qsTr("%1: %2 accounts you can add").arg(who).arg(offeredCount)
    }
    readonly property bool restores: restoring.running === true
    readonly property string restoreWork: {
        if (restoring.paused) return qsTr("Paused")
        switch (restoring.phase) {
        case "events": return qsTr("Adding events to %1").arg(restoring.name)
        case "mail": return qsTr("Adding mail to %1").arg(restoring.name)
        case "wait": return qsTr("Hyperbox goes on when your accounts connect")
        }
        return qsTr("Looking for what is missing in %1").arg(restoring.name)
    }

    // For tests.
    readonly property alias passwordField: password
    readonly property alias repeatField: repeat
    readonly property alias lockSwitch: lockSwitch
    readonly property alias exportButton: exportButton
    readonly property alias statusLabel: statusLabel
    readonly property alias fileButton: fileButton
    readonly property alias pauseButton: pauseButton
    readonly property alias appsButton: appsButton
    function part(name) {
        return { accounts: accountsPart, settings: settingsPart, events: eventsPart, mail: mailPart, signIns: signInsPart }[name] ?? mailRows.itemAt(name)
    }

    // ---- Parts ----

    // One part of the file (.io-part): its box, its name, what it is, and a count on the right.
    component Part: Item {
        id: part
        property string name
        property string description
        property string meta
        property bool on: false
        property bool mixed: false
        // An account under Mail.
        property bool sub: false
        property bool divider: !sub
        readonly property alias box: box
        signal toggled()

        Layout.fillWidth: true
        implicitHeight: line.implicitHeight + (sub ? 8 : 24)
        Rectangle {
            visible: part.divider
            anchors { top: parent.top; left: parent.left; right: parent.right; leftMargin: 16; rightMargin: 16 }
            height: 1
            color: Theme.lineStrong
        }
        TapHandler {
            enabled: !root.working
            gesturePolicy: TapHandler.ReleaseWithinBounds
            onTapped: part.toggled()
        }
        HoverHandler { id: partHover; enabled: !root.working; cursorShape: Qt.PointingHandCursor }
        RowLayout {
            id: line
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: part.sub ? 44 : 16; rightMargin: 16 }
            spacing: 12
            Item {
                Layout.alignment: Qt.AlignTop
                Layout.preferredWidth: 14
                Layout.preferredHeight: 20
                Checkbox {
                    id: box
                    anchors.centerIn: parent
                    checkable: false
                    checked: part.on
                    mixed: part.mixed
                    enabled: !root.working
                    forceState: partHover.hovered && !hovered ? "hover" : ""
                    text: part.name
                    Accessible.description: part.description
                    onClicked: part.toggled()
                }
            }
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 2
                Label {
                    Layout.fillWidth: true
                    style: part.sub ? Theme.text.row : Theme.text.heading
                    font.weight: part.sub ? 400 : 500
                    lineHeight: Theme.px(20)
                    color: root.working ? Theme.fgMuted : Theme.fg
                    elide: Text.ElideRight
                    text: part.name
                }
                Label {
                    visible: text !== ""
                    Layout.fillWidth: true
                    style: Theme.text.row
                    color: Theme.fgSubtle
                    wrapMode: Text.WordWrap
                    text: part.description
                }
            }
            Label {
                visible: text !== ""
                Layout.alignment: Qt.AlignTop
                style: Theme.text.caption
                lineHeight: Theme.px(20)
                color: Theme.fgMuted
                text: part.meta
            }
        }
    }
    // Work that goes on: what it is, how far, and a line (.io-bar).
    component Work: ColumnLayout {
        id: work
        property string label
        property string count
        property real value: -1
        Layout.fillWidth: true
        spacing: 6
        RowLayout {
            Layout.fillWidth: true
            spacing: 12
            Label {
                Layout.fillWidth: true
                style: Theme.text.caption
                color: Theme.fgMuted
                elide: Text.ElideRight
                text: work.label
            }
            Label {
                style: Theme.text.caption
                color: Theme.fgMuted
                font.features: ({ "tnum": 1 })
                text: work.count
            }
        }
        ProgressLine {
            Layout.fillWidth: true
            value: work.value
            Accessible.name: work.label
        }
    }

    SettingGroup {
        title: qsTr("Export")
        subtitle: qsTr("Choose what goes into the file. One file holds all of it.")
        SettingCard {
            Part {
                id: accountsPart
                divider: false
                name: qsTr("Accounts")
                description: qsTr("Servers, names, colors and signatures")
                meta: root.accounts.length === 1 ? qsTr("1 account") : qsTr("%1 accounts").arg(root.accounts.length)
                on: root.withAccounts
                onToggled: root.choose(() => {
                    root.withAccounts = !root.withAccounts
                    if (!root.withAccounts) root.withSignIns = false
                })
            }
            Part {
                id: settingsPart
                name: qsTr("Settings")
                description: qsTr("Appearance, keyboard, notifications, privacy and your themes")
                on: root.withSettings
                onToggled: root.choose(() => root.withSettings = !root.withSettings)
            }
            Part {
                id: eventsPart
                name: qsTr("Events")
                description: qsTr("Every calendar in your accounts")
                on: root.withEvents
                onToggled: root.choose(() => root.withEvents = !root.withEvents)
            }
            Part {
                id: mailPart
                name: qsTr("Mail")
                description: qsTr("Every folder, with attachments. Hyperbox downloads the messages from your accounts first.")
                on: root.withMail
                mixed: root.withMail && root.mailIds.length < root.accounts.length
                onToggled: root.choose(() => root.toggleMail())
            }
            Repeater {
                id: mailRows
                model: root.withMail && root.accounts.length > 1 ? root.accounts : []
                delegate: Part {
                    required property var modelData
                    required property int index
                    sub: true
                    Layout.bottomMargin: index === root.accounts.length - 1 ? 10 : 0
                    name: modelData.name
                    on: root.mailIds.includes(modelData.id)
                    onToggled: root.choose(() => root.toggleMailOf(modelData.id))
                }
            }
            Part {
                id: signInsPart
                name: qsTr("Passwords and sign-ins")
                description: qsTr("You do not sign in again on the other computer.")
                on: root.withSignIns
                // A sign-in is nothing without its account.
                onToggled: root.choose(() => {
                    root.withSignIns = !root.withSignIns
                    if (root.withSignIns) root.withAccounts = true
                })
            }
            SettingRow {
                title: qsTr("Lock the file with a password")
                description: root.withSignIns
                    ? qsTr("Always on for a file with passwords and sign-ins. Hyperbox cannot recover a lost password.")
                    : qsTr("Nobody can open the file without it. Hyperbox cannot recover a lost password.")
                Switch {
                    id: lockSwitch
                    text: qsTr("Lock the file with a password")
                    hideLabel: true
                    enabled: !root.withSignIns && !root.working
                    checked: root.locked
                    onToggled: {
                        const on = checked
                        root.choose(() => root.lockChosen = on)
                        checked = Qt.binding(() => root.locked)
                    }
                }
            }
            GridLayout {
                visible: root.locked && !root.working
                Layout.fillWidth: true
                Layout.leftMargin: 16
                Layout.rightMargin: 16
                Layout.bottomMargin: 14
                columns: root.narrow ? 1 : 2
                uniformCellWidths: true
                columnSpacing: 12
                rowSpacing: 12
                TextField {
                    id: password
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignTop
                    label: qsTr("Password")
                    icon: "lock"
                    echoMode: TextInput.Password
                }
                TextField {
                    id: repeat
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignTop
                    label: qsTr("Repeat the password")
                    icon: "lock"
                    echoMode: TextInput.Password
                    error: root.passwordsDiffer ? qsTr("The two passwords are different.") : ""
                }
            }

            // What the export does or did, and its one button (.io-foot).
            Item {
                Layout.fillWidth: true
                implicitHeight: Math.max(56, foot.implicitHeight + 24)
                Rectangle {
                    anchors { top: parent.top; left: parent.left; right: parent.right; leftMargin: 16; rightMargin: 16 }
                    height: 1
                    color: Theme.lineStrong
                }
                RowLayout {
                    id: foot
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 16; rightMargin: 16 }
                    spacing: 24
                    Work {
                        visible: root.working
                        label: root.exportWork
                        count: root.progress(root.exporting)
                        value: root.exporting.total > 0 ? root.exporting.done / root.exporting.total : -1
                    }
                    RowLayout {
                        visible: !root.working
                        Layout.fillWidth: true
                        spacing: 6
                        Icon {
                            visible: root.status.tone !== ""
                            Layout.alignment: Qt.AlignTop
                            Layout.topMargin: 1
                            name: root.status.tone === "ok" ? "check" : "alert"
                            size: 14
                            color: statusLabel.color
                        }
                        Label {
                            id: statusLabel
                            Layout.fillWidth: true
                            style: Theme.text.caption
                            color: ({ warning: Theme.warning, danger: Theme.danger })[root.status.tone] ?? Theme.fgMuted
                            wrapMode: Text.WordWrap
                            text: root.status.text
                            Accessible.role: Accessible.StatusBar
                            Accessible.name: text
                        }
                    }
                    Button {
                        id: exportButton
                        readonly property bool again: root.exported === "done" && root.exporting.missing.length > 0
                        variant: root.working || again ? "secondary" : "primary"
                        enabled: root.working || again || (root.anything && root.passwordReady)
                        text: root.working ? qsTr("Cancel") : again ? qsTr("Try them again") : qsTr("Export…")
                        onClicked: root.working ? root.file.stopExport() : again ? root.file.exportAgain() : root.chooseTarget()
                    }
                }
            }
        }
    }

    SettingGroup {
        title: qsTr("Import")
        SettingCard {
            SettingRow {
                visible: !root.restores
                title: qsTr("Hyperbox file")
                description: qsTr("A file that Hyperbox exported on this or another computer")
                Button {
                    id: fileButton
                    text: root.importing ? qsTr("Show the import") : qsTr("Choose file…")
                    onClicked: root.fileRequested()
                }
            }
            // Events and mail of the last import go back in the background.
            SettingRow {
                visible: root.restores
                title: qsTr("Hyperbox file")
                details: Work {
                    label: root.restoreWork
                    count: root.restoring.phase === "wait" ? "" : root.progress(root.restoring)
                    value: root.restoring.total > 0 ? root.restoring.done / root.restoring.total : root.restoring.paused || root.restoring.phase === "wait" ? 0 : -1
                }
                Button {
                    id: pauseButton
                    text: root.restoring.paused ? qsTr("Resume") : qsTr("Pause")
                    onClicked: root.file.pauseRestore(!root.restoring.paused)
                }
            }
            SettingRow {
                title: qsTr("Other mail apps")
                description: root.appsText
                Button {
                    id: appsButton
                    text: qsTr("Add accounts…")
                    enabled: root.offeredCount > 0
                    onClicked: root.accountsRequested()
                }
            }
        }
    }
}
