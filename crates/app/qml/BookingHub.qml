import QtCore
import QtQuick
import QtQuick.Layouts
import Hyperbox
import Hyperbox.Ui

// Settings › Booking while booking is on (Hyperbox Screens, page Settings: SettingsLayout, Booking,
// its loading and unreachable states): your link and its state, then Event types, Hours,
// Calendars, New bookings, a link to the booking notifications, and Turn off. A problem the host
// can fix is a warning row at the top of the link card, with its one-click fix.
SettingsPage {
    id: root
    objectName: "bookingHub"
    signal editEventType(string id)
    signal newEventType()
    signal editHours(string id)
    signal newHours()
    signal changeCalendars()
    signal editPage()
    signal openBookings()
    signal openNotifications()
    signal shareTimes()
    signal turnOffClicked()
    signal message(string text, string icon)

    title: qsTr("Booking")
    lede: qsTr("People use your link to book a time when you are free.")

    Component.onCompleted: BookingKit.loadAccounts()
    readonly property bool loading: !BookingKit.loaded
    readonly property var host: BookingKit.host ?? ({ name: "", slug: "", welcome: "", email: "", notifyEmail: true })
    readonly property var target: BookingKit.calendars.find(c => c.target) ?? null
    // The calendar access that stopped working, and its account.
    readonly property var broken: BookingKit.brokenConnection
    readonly property var brokenAccount: BookingKit.account(broken?.id)
    // "paused", "calError", "offline", "unreachable", "auth" or "".
    readonly property string problem: BookingKit.paused ? "paused"
        : broken ? "calError"
        : BookingKit.offline ? "offline"
        : BookingKit.reach === "unreachable" || BookingKit.reach === "busy" ? "unreachable"
        : BookingKit.reach === "auth" ? "auth" : ""
    // Paused: the account that held the calendar, and the calendar that can take bookings now.
    readonly property var lastTarget: BookingKit.snapshot.lastTarget ?? null
    readonly property string removedName: BookingKit.account(lastTarget?.connectionId)?.name ?? BookingKit.connections.find(c => c.id === lastTarget?.connectionId)?.account ?? ""
    readonly property var candidate: {
        for (const connection of BookingKit.connections.filter(c => c.status === "ok")) {
            const account = BookingKit.account(connection.id)
            const calendars = (account?.calendars ?? []).filter(c => c.writable)
            const calendar = calendars.find(c => c.primary) ?? calendars[0]
            if (calendar) return { account: account, calendar: calendar }
        }
        return null
    }
    readonly property int upcoming: BookingKit.bookings("upcoming").length
    readonly property int pending: BookingKit.bookings("pending").length
    // The booking notifications on this computer (Settings › Notifications).
    Settings {
        id: prefs
        location: AppInfo.settingsFile
        category: "booking"
        property bool notify: true
    }

    // Copy link shows "Copied" for 1.5 s.
    property string copied: ""
    Timer { id: copiedLater; interval: 1500; onTriggered: root.copied = "" }
    function copy(key, text) {
        BookingKit.copy(text)
        copied = key
        copiedLater.restart()
    }
    function edit(op, fields) { Booking.edit(JSON.stringify(Object.assign({ op: op }, fields))) }

    BookingCall {
        id: fix
        onFailed: (text, field, code) => { if (code !== "cancelled") root.message(text, "alert") }
    }
    BookingCall {
        id: singleUse
        onDone: answer => {
            BookingKit.copy(answer.url)
            root.message(qsTr("Single-use link copied. It works for one booking"), "link")
        }
        onFailed: text => root.message(text, "alert")
    }
    Connections {
        target: Booking
        function onOpenConsent(account, url) { Qt.openUrlExternally(url) }
        function onRefused(target, field, text) { if (target === "host" || target === "calendars") root.message(text, "alert") }
    }

    // A card's rows while the booking service answers: the loaded rows' height, so nothing moves.
    component SkeletonRow: Item {
        property list<int> lines: [40, 26]
        Layout.fillWidth: true
        implicitHeight: 64
        Skeleton {
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 16; rightMargin: 16 }
            lines: parent.lines
            barHeight: 8
            color: Theme.surfaceCardPressed
        }
    }

    SettingGroup {
        title: qsTr("Your link")
        SettingCard {
            objectName: "bookingLinkCard"
            SkeletonRow { visible: root.loading; lines: [34, 52] }

            // The problem the host can fix, with its fix.
            SettingRow {
                id: banner
                objectName: "bookingHubBanner"
                // The fix's label, for the tests.
                readonly property string action: problemAction.visible ? problemAction.text : ""
                visible: !root.loading && root.problem !== ""
                status: "warning"
                title: root.problem === "paused" ? qsTr("Booking is paused")
                    : root.problem === "calError" ? qsTr("Hyperbox cannot check your %1 calendar").arg(root.brokenAccount?.name ?? root.broken?.account ?? "")
                    : root.problem === "offline" ? qsTr("You are offline")
                    : root.problem === "auth" ? qsTr("Booking needs you to sign in again")
                    : qsTr("Hyperbox cannot reach the booking service")
                description: root.problem === "paused" ? root.pausedText()
                    : root.problem === "calError" ? qsTr("New bookings wait for your OK until you sign in again.")
                    : root.problem === "offline" ? qsTr("Your link still works. Changes upload when you are online.")
                    : root.problem === "auth" ? qsTr("Your link still works.")
                    : qsTr("Your link still works. Changes wait until the service answers.")
                Button {
                    objectName: "bookingChooseAnother"
                    visible: root.problem === "paused" && root.candidate !== null
                    variant: "ghost"
                    text: qsTr("Choose another")
                    onClicked: {
                        root.flickable.contentY = Math.max(0, Math.min(root.flickable.contentHeight - root.flickable.height, targetRow.mapToItem(root.flickable.contentItem, 0, 0).y - 40))
                        Qt.callLater(() => targetSelect.openList())
                    }
                }
                Button {
                    id: problemAction
                    visible: text !== ""
                    variant: root.problem === "paused" || root.problem === "calError" ? "primary" : "secondary"
                    icon.name: root.problem === "unreachable" ? "refresh" : ""
                    text: root.problem === "paused" && root.candidate ? qsTr("Use %1 in %2").arg(root.candidate.calendar.name).arg(root.candidate.account.name)
                        : root.problem === "calError" ? qsTr("Sign in again")
                        : root.problem === "unreachable" ? qsTr("Try again") : ""
                    loading: fix.busy
                    onClicked: {
                        if (root.problem === "paused")
                            fix.run("useTarget", { account: Number(root.candidate.account.id), remoteId: root.candidate.calendar.remoteId, name: root.candidate.calendar.name })
                        else if (root.problem === "calError")
                            fix.run("addAccess", { account: Number(root.broken.id) })
                        else Booking.reload()
                    }
                }
            }

            // The link, its state and its bookings; See bookings, Copy, Open, More.
            SettingRow {
                visible: !root.loading
                title: BookingKit.link
                details: RowLayout {
                    spacing: 0
                    Rectangle {
                        Layout.rightMargin: 6
                        implicitWidth: 7; implicitHeight: 7; radius: 4
                        color: root.problem === "paused" || root.problem === "calError" ? Theme.warning
                            : root.problem === "unreachable" || root.problem === "offline" ? Theme.fgSubtle : Theme.success
                    }
                    Label {
                        objectName: "bookingLinkState"
                        style: Theme.text.row
                        color: Theme.fgSubtle
                        text: root.problem === "paused" ? qsTr("Link is paused")
                            : root.problem === "calError" ? qsTr("Link is on · %1 needs sign-in").arg(root.brokenAccount?.name ?? "")
                            : root.problem === "unreachable" || root.problem === "offline" ? qsTr("Link is on · changes wait to upload")
                            : qsTr("Link is on")
                    }
                    Label {
                        objectName: "bookingLinkMeta"
                        style: Theme.text.row
                        color: Theme.fgSubtle
                        text: " · " + (root.upcoming + root.pending === 0 ? qsTr("No bookings yet")
                            : BookingKit.count(root.upcoming + root.pending, qsTr("1 upcoming"), qsTr("%1 upcoming")))
                            + (root.pending > 0 ? " · " : "")
                    }
                    Rectangle {
                        visible: root.pending > 0
                        Layout.leftMargin: 1
                        Layout.rightMargin: 5
                        implicitWidth: 6; implicitHeight: 6; radius: 3
                        color: Theme.accentSolid
                    }
                    Label {
                        objectName: "bookingLinkPending"
                        visible: root.pending > 0
                        style: Theme.text.row
                        color: Theme.fgMuted
                        text: BookingKit.count(root.pending, qsTr("1 needs approval"), qsTr("%1 need approval"))
                    }
                }
                Button {
                    objectName: "bookingSeeBookings"
                    visible: root.upcoming + root.pending > 0
                    text: qsTr("See bookings")
                    onClicked: root.openBookings()
                }
                Button {
                    objectName: "bookingCopyLink"
                    Layout.minimumWidth: 108
                    icon.name: root.copied === "link" ? "check" : "copy"
                    text: root.copied === "link" ? qsTr("Copied") : qsTr("Copy link")
                    onClicked: root.copy("link", BookingKit.url)
                }
                IconButton { icon.name: "external"; text: qsTr("Open your page in the browser"); onClicked: Qt.openUrlExternally(BookingKit.url) }
                IconButton {
                    id: linkMore
                    objectName: "bookingLinkMore"
                    icon.name: "more"
                    text: qsTr("More for your link")
                    active: linkMenu.item?.visible ?? false
                    onClicked: {
                        linkMenu.active = true
                        linkMenu.item.popup(linkMore, linkMore.width - linkMenu.item.width, linkMore.height + 4)
                    }
                }
            }
        }
        // Made while it shows: a popup makes its content when it is made.
        Loader {
            id: linkMenu
            active: false
            sourceComponent: Menu {
                objectName: "bookingLinkMenu"
                cardWidth: 272
                MenuItem {
                    objectName: "bookingSingleUse"
                    text: qsTr("Copy a single-use link")
                    icon.name: "link"
                    enabled: BookingKit.eventTypes.some(t => t.active)
                    onTriggered: singleUse.run("singleUse", { eventType: BookingKit.eventTypes.find(t => t.active).id })
                }
                MenuItem { text: qsTr("Share times in a message…"); icon.name: "calendar"; onTriggered: root.shareTimes() }
                MenuSeparator {}
                MenuItem { text: qsTr("Change the link name…"); icon.name: "pencil"; onTriggered: root.editPage() }
                MenuItem { objectName: "bookingEditPage"; text: qsTr("Edit your page…"); icon.name: "eye"; onTriggered: root.editPage() }
                MenuSeparator {}
                MenuText { note: true; text: qsTr("A single-use link works for one booking, then stops.") }
                onClosed: Qt.callLater(() => linkMenu.active = false)
            }
        }
    }

    SettingGroup {
        title: qsTr("Event types")
        subtitle: qsTr("People book these meetings, and each one has its own link.")
        SettingCard {
            Repeater {
                model: root.loading ? 3 : 0
                SkeletonRow {}
            }
            Repeater {
                model: root.loading ? [] : BookingKit.eventTypes
                // The color dot, the title with its tags and its line; Copy (on hover), the switch.
                delegate: SettingRow {
                    id: typeRow
                    required property var modelData
                    readonly property var et: modelData
                    objectName: "bookingEditType"
                    title: et.title
                    description: (et.active ? "" : qsTr("Off · ")) + BookingKit.typeMeta(et)
                    paused: !et.active
                    clickable: true
                    Accessible.name: qsTr("Edit %1").arg(et.title)
                    onClicked: root.editEventType(et.id)
                    leading: Rectangle {
                        anchors.centerIn: parent
                        width: 8; height: 8; radius: 4
                        color: BookingKit.color(typeRow.et.config.color)
                    }
                    tags: [
                        Badge { visible: typeRow.et.secret; icon: "lock"; text: qsTr("Link only") },
                        Badge { visible: typeRow.et.config.requiresApproval; icon: "check-square"; text: qsTr("Asks first") }
                    ]
                    IconButton {
                        id: copyType
                        objectName: "bookingCopyTypeLink"
                        size: "sm"
                        onCard: true
                        opacity: typeRow.hovered || activeFocus || root.copied === typeRow.et.id ? 1 : 0
                        icon.name: root.copied === typeRow.et.id ? "check" : "copy"
                        text: root.copied === typeRow.et.id ? qsTr("Copied") : qsTr("Copy the link to %1").arg(typeRow.et.title)
                        onClicked: root.copy(typeRow.et.id, typeRow.et.url)
                    }
                    Switch {
                        objectName: "bookingTypeActive"
                        hideLabel: true
                        text: qsTr("People can book %1").arg(typeRow.et.title)
                        checked: typeRow.et.active
                        onToggled: root.edit("putEventType", { eventType: Object.assign({}, typeRow.et, { active: checked }) })
                    }
                }
            }
            SettingAddRow {
                objectName: "bookingNewEventType"
                visible: !root.loading
                text: qsTr("New event type")
                onClicked: root.newEventType()
            }
        }
    }

    SettingGroup {
        title: qsTr("Hours")
        subtitle: qsTr("Each event type uses one set of hours.")
        SettingCard {
            Repeater {
                model: root.loading ? 2 : 0
                SkeletonRow { lines: [30, 52] }
            }
            Repeater {
                model: root.loading ? [] : BookingKit.schedules
                delegate: SettingRow {
                    id: hoursRow
                    required property var modelData
                    readonly property int used: BookingKit.eventTypes.filter(t => t.config.scheduleId === modelData.id).length
                    objectName: "bookingHoursRow"
                    title: modelData.name ?? ""
                    description: BookingKit.weekSum(modelData.weekly ?? []) + (BookingKit.schedules.length > 1 || used > 1
                        ? " · " + BookingKit.count(used, qsTr("1 event type"), qsTr("%1 event types")) : "")
                    clickable: true
                    onClicked: root.editHours(modelData.id)
                    leading: Icon { anchors.centerIn: parent; name: "clock"; size: 15; color: Theme.fgMuted }
                }
            }
            // The dates with other hours, of every schedule.
            SettingRow {
                readonly property var off: {
                    const out = []
                    for (const s of BookingKit.schedules)
                        for (const d of Object.keys(s.overrides ?? {}))
                            if (!(s.overrides[d] ?? []).length && !out.includes(d)) out.push(d)
                    return out.sort()
                }
                readonly property var names: off.map(d => Format.locale.toString(new Date(d + "T12:00:00"), "MMM d"))
                objectName: "bookingOtherDates"
                visible: !root.loading && off.length > 0
                title: qsTr("Dates with other hours")
                description: names.length === 1 ? qsTr("%1 is off").arg(names[0])
                    : qsTr("%1 are off").arg(names.slice(0, -1).join(", ") + qsTr(" and ") + names[names.length - 1])
                clickable: true
                onClicked: root.editHours((BookingKit.schedules.find(s => Object.keys(s.overrides ?? {}).includes(off[0])) ?? BookingKit.schedules[0]).id)
                leading: Icon { anchors.centerIn: parent; name: "calendar"; size: 15; color: Theme.fgMuted }
            }
            SettingAddRow {
                objectName: "bookingNewHours"
                visible: !root.loading
                text: qsTr("New hours")
                onClicked: root.newHours()
            }
        }
    }

    SettingGroup {
        visible: !root.loading
        title: qsTr("Calendars")
        subtitle: qsTr("Hyperbox never offers times that are busy in these calendars.")
        SettingCard {
            Repeater {
                model: BookingKit.connections
                delegate: SettingRow {
                    id: calendarRow
                    required property var modelData
                    readonly property var account: BookingKit.account(modelData.id)
                    readonly property int on: BookingKit.calendars.filter(c => c.connectionId === modelData.id && c.checkBusy).length
                    readonly property int all: account?.calendars.length ?? on
                    readonly property bool failed: modelData.status === "error"
                    objectName: "bookingChangeCalendars"
                    title: account?.name ?? modelData.account
                    status: failed ? "danger" : ""
                    description: failed ? qsTr("Sign-in expired, so Hyperbox cannot see busy times.")
                        : (all === 1 ? qsTr("%1 of 1 calendar").arg(on) : qsTr("%1 of %2 calendars").arg(on).arg(all)) + " · "
                            + (modelData.kind === "google" ? qsTr("Google sign-in") : qsTr("password"))
                    clickable: true
                    onClicked: root.changeCalendars()
                    leading: AccountAvatar { name: calendarRow.title; tone: calendarRow.account?.tone ?? 1 }
                    Button {
                        visible: calendarRow.failed
                        text: qsTr("Sign in again")
                        loading: fix.busy
                        onClicked: fix.run("addAccess", { account: Number(calendarRow.modelData.id) })
                    }
                }
            }
        }
    }

    SettingGroup {
        visible: !root.loading
        title: qsTr("New bookings")
        SettingCard {
            SettingRow {
                id: targetRow
                title: qsTr("Add bookings to")
                description: qsTr("Bookings become events in this calendar.")
                Select {
                    id: targetSelect
                    objectName: "bookingHubTarget"
                    Layout.preferredWidth: Theme.px(240)
                    label: qsTr("Add bookings to")
                    hideLabel: true
                    placeholder: qsTr("Choose a calendar")
                    error: BookingKit.paused && root.removedName ? qsTr("Choose a calendar. %1 was removed.").arg(root.removedName) : ""
                    options: BookingKit.calendars.filter(c => BookingKit.account(c.connectionId)?.calendars.find(x => x.remoteId === c.remoteId)?.writable ?? true).map(c => ({
                        value: c.connectionId + "/" + c.remoteId, label: c.name,
                        hint: BookingKit.account(c.connectionId)?.name ?? "", account: BookingKit.account(c.connectionId)?.tone ?? 0
                    }))
                    value: root.target ? root.target.connectionId + "/" + root.target.remoteId : undefined
                    onActivated: v => root.edit("putCalendars", { calendars: BookingKit.calendars.map(c => Object.assign({}, c, { target: c.connectionId + "/" + c.remoteId === v, checkBusy: c.checkBusy || c.connectionId + "/" + c.remoteId === v })) })
                }
            }
        }
    }

    SettingGroup {
        visible: !root.loading
        title: qsTr("Notifications")
        SettingCard {
            SettingRow {
                readonly property bool email: root.host.notifyEmail ?? true
                objectName: "bookingNotifications"
                title: qsTr("Booking notifications")
                description: prefs.notify && email ? qsTr("Desktop and email are on.")
                    : prefs.notify ? qsTr("Desktop is on, email is off.")
                    : email ? qsTr("Email is on, desktop is off.")
                    : qsTr("Desktop and email are off.")
                clickable: true
                onClicked: root.openNotifications()
            }
        }
    }

    SettingGroup {
        visible: !root.loading
        title: qsTr("Turn off")
        SettingCard {
            SettingRow {
                title: qsTr("Booking link")
                description: qsTr("The link stops working, and Hyperbox removes its calendar access.")
                Button {
                    objectName: "bookingTurnOff"
                    variant: "danger"
                    text: qsTr("Turn off booking")
                    onClicked: root.turnOffClicked()
                }
            }
        }
    }

    // "You removed Gmail, which held the calendar for new bookings. With Team in Fastmail, meetings
    // get a video link from the booking service instead of Google Meet."
    function pausedText() {
        let text = root.removedName
            ? qsTr("You removed %1, which held the calendar for new bookings.").arg(root.removedName)
            : qsTr("No calendar takes new bookings.")
        if (root.candidate) {
            const wasGoogle = BookingKit.account(root.lastTarget?.connectionId)?.kind === "google" || BookingKit.connections.find(c => c.id === root.lastTarget?.connectionId)?.kind === "google" || !BookingKit.account(root.lastTarget?.connectionId)
            text += " " + (root.candidate.account.kind !== "google" && wasGoogle
                ? qsTr("With %1 in %2, meetings get a video link from the booking service instead of Google Meet.").arg(root.candidate.calendar.name).arg(root.candidate.account.name)
                : qsTr("New bookings can go into %1 in %2.").arg(root.candidate.calendar.name).arg(root.candidate.account.name))
        }
        return text
    }
}
