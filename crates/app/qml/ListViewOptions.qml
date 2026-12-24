import QtCore
import QtQuick
import Hyperbox
import Hyperbox.Ui

// View options for the mailbox on screen (Hyperbox UI ViewOptions README,
// the reading spec's "View options"). Density and Previews are the app-wide Appearance
// settings (the shell asks Main.qml to change them); Group by and Show only belong to each
// mailbox, kept between runs. A search uses the view of the mailbox it searches.
Item {
    id: options

    required property Item shell
    required property var model
    required property Item pane
    property string density: "compact"
    property bool previews: true
    signal densityRequested(string value)
    signal previewsRequested(bool on)

    // The mailbox: one view each ("-1/inbox/", "3/folder/Travel").
    readonly property string key: [shell.scope, shell.mailbox, shell.folder].join("/")
    // A list of one account has no Account grouping.
    readonly property bool oneAccount: shell.scope >= 0 || shell.singleAccount
    // Sent and Drafts rows show recipients: Sender reads Recipient.
    readonly property bool recipients: shell.folder === "" && (shell.mailbox === "sent" || shell.mailbox === "drafts")
    readonly property string scopeName: [shell.mailboxTitle]
        .concat(shell.scopeAccount && !shell.singleAccount ? [shell.scopeAccount.name] : []).join(" · ")

    Settings {
        id: stored
        location: AppInfo.settingsFile
        category: "viewOptions"
        // { key: { group, only } } for the mailboxes that are not the default view.
        property string views: "{}"
    }
    // An import changed them (Main.qml).
    function showViews(json) { stored.views = json }
    readonly property var views: JSON.parse(stored.views || "{}")
    readonly property var view: views[key] ?? { group: "none", only: [] }
    readonly property string group: view.group === "account" && oneAccount ? "none" : view.group
    readonly property var only: view.only ?? []
    readonly property bool filtering: only.length > 0
    readonly property bool modified: group !== "none" || filtering
    readonly property bool opened: popover.opened
    readonly property alias popover: popover

    readonly property var labels: ({
        unread: qsTr("Unread"),
        starred: qsTr("Starred"),
        files: qsTr("Files"),
        people: qsTr("People")
    })
    readonly property var chips: ["unread", "starred", "files", "people"]
        .filter(n => only.includes(n))
        .map(n => ({ name: n, label: labels[n] }))
    // "Only unread threads show.", "Only threads from people show.", "Only starred threads from people with files show."
    readonly property string endLine: {
        if (!filtering) return ""
        const kinds = ["unread", "starred"].filter(n => only.includes(n))
            .map(n => n === "unread" ? qsTr("unread") : qsTr("starred"))
        let threads = kinds.length ? qsTr("%1 threads").arg(kinds.join(qsTr(", "))) : qsTr("threads")
        if (only.includes("people")) threads = qsTr("%1 from people").arg(threads)
        return only.includes("files") ? qsTr("Only %1 with files show.").arg(threads) : qsTr("Only %1 show.").arg(threads)
    }

    function save(change) {
        const all = Object.assign({}, views)
        const next = Object.assign({ group: "none", only: [] }, view, change)
        if (next.group === "none" && next.only.length === 0) delete all[key]
        else all[key] = next
        stored.views = JSON.stringify(all)
    }
    function setGroup(value) { save({ group: value }) }
    function setFilter(name, on) {
        pane.filterMotion = true
        settle.restart()
        save({ only: on ? only.concat([name]).filter((n, i, a) => a.indexOf(n) === i) : only.filter(n => n !== name) })
    }
    function showAll() {
        pane.filterMotion = true
        settle.restart()
        save({ only: [] })
    }
    function reset() {
        pane.filterMotion = true
        settle.restart()
        save({ group: "none", only: [] })
    }
    function toggle(keyboard = false) {
        if (popover.opened) return popover.close()
        // A press on the button closes the popover before its click: that click must not open it again.
        if (Date.now() - popover.closedAt < 250) return
        popover.keyboard = keyboard
        popover.open()
    }

    // Apply the mailbox's view; a new grouping keeps the cursor row where it is on screen.
    readonly property string display: group + "|" + only.join(",")
    onDisplayChanged: apply()
    Component.onCompleted: {
        dayStarts()
        apply()
    }
    function apply() {
        const v = pane.listView
        const row = v.currentItem
        const offset = row ? row.y - v.contentY : NaN
        const atTop = v.atYBeginning
        model.setDisplay(group, only.join(","))
        v.forceLayout()
        const moved = v.currentItem
        if (atTop || isNaN(offset) || !moved) return v.positionViewAtBeginning()
        // Never under the stuck group header: the row stays below it.
        const header = group !== "none" ? 28 : 0
        v.contentY = Math.max(v.originY - v.topMargin,
            Math.min(moved.y - Math.max(offset, header), v.originY + v.contentHeight + v.bottomMargin - v.height))
    }

    // The starts of today, yesterday, this week and last week, in the local calendar; weeks
    // start on the locale's first day (Monday in most). Again when the day changes.
    function dayStarts() {
        const now = new Date(Format.now ?? Format.clockMs)
        const day = (offset) => new Date(now.getFullYear(), now.getMonth(), now.getDate() - offset).getTime() / 1000
        const back = (now.getDay() - (Format.locale.firstDayOfWeek % 7) + 7) % 7
        model.setDayStarts(day(0), day(1), day(back), day(back + 7))
    }
    Connections {
        target: Format
        function onClockMsChanged() { options.dayStarts() }
        function onNowChanged() { options.dayStarts() }
        function onLocaleChanged() { options.dayStarts() }
    }

    // Filter motion (README "Motion") runs while the new rows arrive.
    Timer {
        id: settle
        interval: 800
        onTriggered: options.pane.filterMotion = false
    }

    KeyAction {
        action: "mail.viewOptions"
        enabled: options.shell.mailKeys && options.pane.viewOptions && options.pane.visible
        onActivated: options.toggle(true)
    }

    ViewOptions {
        id: popover
        property real closedAt: 0
        onClosed: closedAt = Date.now()
        anchor: options.pane.viewButton
        value: ({ density: options.density, previews: options.previews, group: options.group, only: options.only })
        scopeName: options.scopeName
        oneAccount: options.oneAccount
        recipients: options.recipients
        modified: options.modified
        onDensityChanged: v => options.densityRequested(v)
        onPreviewsChanged: on => options.previewsRequested(on)
        onGroupChanged: v => options.setGroup(v)
        onFilterToggled: (name, on) => options.setFilter(name, on)
        onViewReset: options.reset()
    }
}
