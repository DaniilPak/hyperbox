import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import Hyperbox
import Hyperbox.Ui

CalendarPopover {
    id: card
    objectName: "eventDetailsCard"
    property var event: null
    // The calendar's color; without one, the account's.
    property color markColor: "transparent"
    property bool guestsExpanded: true
    property bool gravatar: false
    property string senderFaces: "initials"
    property var openMeeting: url => Qt.openUrlExternally(url)
    property bool joinFailed: false
    property bool linkCopied: false
    signal editRequested(var occurrence)
    signal actionRequested(string action)
    // The person's choice on a conflict of this event.
    signal keepRequested()
    signal useProviderRequested()
    signal dismissed()
    // A booking (booking.md H-5): the page finds it for the event; its buttons open the
    // booking's detail with that action ("cancel", "reschedule", "ask", "").
    property var bookingFor: event => null
    readonly property var booking: bookingFor(event)
    signal bookingRequested(string id, string action)
    // A host action on the booking finished (or failed): its text, for a toast.
    signal bookingDone(string text)
    readonly property var conflict: event?.conflict ?? null
    // "" | "keep" | "theirs": the choice that runs. `refused`: the provider's reason for
    // refusing "Keep mine" (the conflict stays open). `askGuests`: "Keep mine" over a delete
    // asks first, as an edit with guests does.
    property string choosing: ""
    property string refused: ""
    property bool askGuests: false
    readonly property var guests: event?.guests ?? []
    readonly property bool cancelled: event?.cancelled === true
    property bool invitationExpanded: false
    readonly property string meeting: event?.joinUrl ?? ""
    readonly property bool hasMeeting: !cancelled && /^https:\/\/[^\s]+$/i.test(meeting)
    function launchMeeting(url) {
        linkCopied = false
        joinFailed = !openMeeting(url)
        return !joinFailed
    }
    function copyMeeting(url) {
        copyField.text = url
        copyField.selectAll()
        copyField.copy()
        copyField.clear()
        linkCopied = true
    }
    function showFor(anchor, occurrence, point = null) {
        anchorPoint = point
        anchorItem = anchor
        event = occurrence
        guestsExpanded = true
        invitationExpanded = false
        choosing = ""
        refused = ""
        askGuests = false
        joinFailed = false
        linkCopied = false
        if (bookingSection.item) bookingSection.item.mode = "view"
        body.contentY = 0
        place()
        open()
    }
    component ResponseMark: Item {
        id: mark
        required property string status
        property string person
        readonly property var info: {
            switch (status) {
            case "yes": case "accepted": return ["check", qsTr("Accepted"), Theme.success]
            case "maybe": case "tentative": return ["?", qsTr("Tentative"), Theme.warning]
            case "no": case "declined": return ["x", qsTr("Declined"), Theme.fgMuted]
            case "organizer": return ["star", qsTr("Organizer"), Theme.fgMuted]
            default: return ["clock", qsTr("Awaiting response"), Theme.fgSubtle]
            }
        }
        implicitWidth: 26; implicitHeight: 26
        activeFocusOnTab: true
        Accessible.role: Accessible.StaticText
        Accessible.name: person ? person + " · " + info[1] : info[1]
        Icon { anchors.centerIn: parent; visible:mark.info[0]!=="?"; size: 15; stroke: 2; name: visible ? mark.info[0] : ""; color: mark.info[2] }
        Rectangle {
            visible:mark.info[0]==="?"; anchors.centerIn:parent;width:14;height:14;radius:7
            color:"transparent";border.color:mark.info[2]
            Label {anchors.centerIn:parent;text:"?";style:Theme.text.micro;color:mark.info[2]}
        }
        FocusRing { visible: mark.activeFocus; radius: Theme.radiusSm }
        HoverHandler { id: statusHover }
        Tooltip { visible: statusHover.hovered || mark.activeFocus; text: mark.info[1] }
    }
    // A booking's time: "Friday, November 13 · 3:00 – 3:20 PM", today as "Today".
    function bookingWhen() {
        const start = new Date(card.booking.start)
        const today = BookingKit.today
        const day = start.toDateString() === today.toDateString() ? qsTr("Today") : BookingKit.dayLong(card.booking.start)
        return day + " · " + BookingKit.range(BookingKit.minutesOf(start), BookingKit.minutesOf(new Date(card.booking.end)))
    }
    function schedule(e) {
        if (!e) return ""
        const locale = Format.locale
        if (e.allDay) {
            const start = new Date(e.startDate + "T12:00:00")
            const last = new Date(e.endDate + "T12:00:00")
            last.setDate(last.getDate()-1)
            const dates = start.toLocaleDateString(locale, "dddd, MMMM d")
                + (last > start ? " – " + last.toLocaleDateString(locale, "MMM d") : "")
            return qsTr("%1 · All day").arg(dates)
        }
        const start = new Date(e.startMs), end = new Date(e.endMs)
        const endDay = start.toDateString() === end.toDateString() ? "" : end.toLocaleDateString(locale, "MMM d") + " "
        const format = MailService.nowMs > 0 ? "h:mm AP" : locale.timeFormat(Locale.ShortFormat)
        let from = locale.toString(start, format)
        const to = locale.toString(end, format)
        const suffix = to.match(/\s+(AM|PM)$/i)
        if (!endDay && suffix && from.endsWith(suffix[0])) from = from.slice(0, -suffix[0].length)
        return start.toLocaleDateString(locale, "dddd, MMMM d") + " · " + from + "–" + endDay + to
    }

    padding: 0
    width: Math.min(364, (parent?.width ?? 380) - 16)
    height: Math.min(column.implicitHeight + 30, (parent?.height ?? 800) - 16)
    // Keep the header under the pointer as a disclosure changes the card height.
    // Move only as far as the screen edge requires.
    focus: true
    modal: false
    closePolicy: Controls.Popup.CloseOnEscape | Controls.Popup.CloseOnPressOutside
    onOpened: closeButton.forceActiveFocus(Qt.PopupFocusReason)
    onClosed: {
        if (anchorItem && anchorItem.visible) anchorItem.forceActiveFocus(Qt.PopupFocusReason)
        anchorItem = null
        event = null
        dismissed()
    }
    KeyAction { action: "calendar.editEvent"; enabled: card.opened && !!card.event?.editable; onActivated: card.editRequested(card.event) }
    background: Surface {
        radius: Theme.radiusXl
        level: Theme.shadow.popover
        color: Theme.surfaceRaised
    }
    enter: Transition {
        ParallelAnimation {
            OpacityAnimator { from: 0; to: 1; duration: Theme.fade(Theme.duration.base); easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
            XAnimator { target: card.contentItem; from: card.leftOfAnchor ? 4 : -4; to: 0; duration: Theme.duration.base * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
        }
    }
    exit: Transition { OpacityAnimator { from: 1; to: 0; duration: Theme.fade(Theme.duration.exit); easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.exit } }
    contentItem: Flickable {
        id: body
        clip: true
        contentWidth: width
        contentHeight: column.implicitHeight + 30
        boundsBehavior: Flickable.StopAtBounds
        ColumnLayout {
            id: column
            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: 22; rightMargin: 22; topMargin: 14 }
            spacing: 7
            RowLayout {
                Layout.fillWidth: true
                AccountMark { tone: card.event?.tone ?? 1; color: card.markColor; dotSize: 8 }
                Label {
                    Layout.fillWidth: true
                    text: [card.event?.calendar, card.event?.account].filter((name, i, names) => name && names.indexOf(name) === i).join(" · ")
                    style: Theme.text.caption
                    elide: Text.ElideRight
                }
                IconButton {
                    visible: (card.event?.editable ?? false) && !card.booking
                    size: "sm"; icon.name: "pencil"; kbd: Keymap.hint("calendar.editEvent")
                    text: card.event?.recurringInstance ? qsTr("Edit this occurrence") : qsTr("Edit event")
                    onClicked: card.editRequested(card.event)
                }
                IconButton {
                    visible: (!!card.event?.editable || !!card.event?.canRemove) && !card.cancelled && !card.booking
                    size: "sm"; icon.name: "trash"
                    text: card.event?.editable ? qsTr("Delete event") : qsTr("Remove from my calendar")
                    onClicked: card.actionRequested(card.event?.editable ? "delete" : "remove")
                }
                IconButton {
                    id: closeButton
                    size: "sm"
                    text: qsTr("Close event details")
                    icon.name: "x"
                    kbd: "Esc"
                    onClicked: card.close()
                }
            }
            Label {
                Layout.fillWidth: true
                text: card.event?.title ?? ""
                style: Theme.text.title
                font.pixelSize: Theme.px(24)
                lineHeight: Theme.px(30)
                font.strikeout: card.cancelled
                wrapMode: Text.WordWrap
            }
            Label { visible: card.cancelled; text: qsTr("Cancelled"); font.weight: Font.DemiBold }
            Label { Layout.fillWidth: true; text: card.booking ? card.bookingWhen() : card.schedule(card.event); color: Theme.fgMuted; wrapMode: Text.WordWrap }
            // The booking behind the event (artboards BookAppCard…): who booked and how, the
            // answers, and the host's actions in the card. Made only for a booking.
            Loader {
                id: bookingSection
                active: !!card.booking
                visible: active
                Layout.fillWidth: true
                sourceComponent: BookingCardSection {
                    objectName: "bookingInset"
                    width: bookingSection.width
                    booking: card.booking ?? ({})
                    joinUrl: card.hasMeeting ? card.meeting : ""
                    onJoin: url => card.launchMeeting(url)
                    onFinished: text => { card.close(); card.bookingDone(text) }
                    onFailed: text => card.bookingDone(text)
                }
            }
            // One quiet inset under the date: what differs, then the two choices.
            Rectangle {
                id: conflictInset
                objectName: "conflictInset"
                visible: !!card.conflict
                Layout.fillWidth: true
                Layout.topMargin: 7
                implicitHeight: conflictColumn.implicitHeight + 24
                radius: Theme.radiusLg
                color: Theme.surface
                Accessible.role: Accessible.Grouping
                Accessible.name: card.conflict?.head ?? ""
                ColumnLayout {
                    id: conflictColumn
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                    spacing: 0
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        Icon { name: "alert"; size: 16; color: Theme.warning }
                        Label { Layout.fillWidth: true; text: card.conflict?.head ?? ""; style: Theme.text.heading; font.pixelSize: Theme.px(13); wrapMode: Text.WordWrap }
                    }
                    Label {
                        Layout.fillWidth: true; Layout.leftMargin: 24; Layout.topMargin: 2
                        text: card.conflict?.body ?? ""
                        style: Theme.text.caption; lineHeight: Theme.px(18); color: Theme.fgMuted; wrapMode: Text.WordWrap
                    }
                    GridLayout {
                        visible: (card.conflict?.rows ?? []).length > 0
                        Layout.fillWidth: true; Layout.leftMargin: 24; Layout.topMargin: 10
                        columns: 3; columnSpacing: 10; rowSpacing: 6
                        Accessible.role: Accessible.Table
                        Accessible.name: qsTr("What is different")
                        Item { Layout.preferredWidth: 48; Layout.minimumWidth: 48; Layout.maximumWidth: 48; implicitHeight: 1 }
                        Label { Layout.fillWidth: true; Layout.preferredWidth: 1; text: qsTr("Mine"); style: Theme.text.axis; font.weight: Font.Medium; color: Theme.fgMuted }
                        Label { Layout.fillWidth: true; Layout.preferredWidth: 1; text: qsTr("Theirs"); style: Theme.text.axis; font.weight: Font.Medium; color: Theme.fgMuted }
                        Repeater {
                            model: (card.conflict?.rows ?? []).reduce((cells, r) => cells.concat([
                                { text: r.label, note: "", muted: true, long: false },
                                { text: r.mine, note: r.mineNote, muted: false, long: r.long },
                                { text: r.theirs, note: r.theirsNote, muted: false, long: r.long }]), [])
                            delegate: ColumnLayout {
                                required property var modelData
                                required property int index
                                Layout.fillWidth: index % 3 !== 0
                                Layout.preferredWidth: index % 3 === 0 ? 48 : 1
                                Layout.alignment: Qt.AlignTop
                                spacing: 0
                                Label {
                                    Layout.fillWidth: true
                                    text: modelData.text
                                    style: Theme.text.caption
                                    color: modelData.muted ? Theme.fgMuted : Theme.fg
                                    wrapMode: Text.WordWrap
                                    maximumLineCount: modelData.long ? 3 : 100
                                    elide: Text.ElideRight
                                }
                                Label {
                                    visible: modelData.note !== ""
                                    Layout.fillWidth: true
                                    text: modelData.note
                                    style: Theme.text.caption; color: Theme.fgMuted; wrapMode: Text.WordWrap
                                }
                            }
                        }
                    }
                    RowLayout {
                        visible: card.refused !== ""
                        Layout.fillWidth: true; Layout.leftMargin: 24; Layout.topMargin: 6
                        spacing: 8
                        Accessible.role: Accessible.AlertMessage
                        Accessible.name: refusedLabel.text
                        Icon { Layout.alignment: Qt.AlignTop; Layout.topMargin: 1; name: "alert"; size: 14; color: Theme.danger }
                        Label {
                            id: refusedLabel
                            Layout.fillWidth: true
                            text: qsTr("%1 refused your version. Use theirs, or edit the event to make a new version.").arg(card.conflict?.provider ?? "")
                            style: Theme.text.caption; lineHeight: Theme.px(18); wrapMode: Text.WordWrap
                        }
                    }
                    Label {
                        visible: card.askGuests
                        Layout.fillWidth: true; Layout.leftMargin: 24; Layout.topMargin: 10
                        text: (card.conflict?.guests ?? 0) === 1 ? qsTr("Send to 1 guest?") : qsTr("Send to %1 guests?").arg(card.conflict?.guests ?? 0)
                        style: Theme.text.caption; lineHeight: Theme.px(18); wrapMode: Text.WordWrap
                    }
                    RowLayout {
                        Layout.leftMargin: 24; Layout.topMargin: 10
                        spacing: 8
                        Button {
                            id: keepButton
                            objectName: "conflictKeep"
                            size: "sm"; variant: "secondary"
                            text: card.askGuests ? qsTr("Send") : qsTr("Keep mine")
                            loading: card.choosing === "keep"
                            loadingLabel: qsTr("Keeping your version…")
                            enabled: card.choosing === "" && card.refused === ""
                            tooltip: card.refused !== "" ? card.refused : ""
                            onClicked: {
                                if (card.conflict?.kind === "deleted" && (card.conflict?.guests ?? 0) > 0 && !card.askGuests) {
                                    card.askGuests = true
                                    return
                                }
                                card.askGuests = false
                                card.choosing = "keep"
                                card.keepRequested()
                            }
                        }
                        Button {
                            objectName: "conflictTheirs"
                            size: "sm"; variant: "secondary"
                            text: card.askGuests ? qsTr("Cancel") : qsTr("Use %1’s").arg(card.conflict?.provider ?? "")
                            loading: card.choosing === "theirs"
                            loadingLabel: qsTr("Using their version…")
                            enabled: card.choosing === ""
                            onClicked: {
                                if (card.askGuests) {
                                    card.askGuests = false
                                    return
                                }
                                card.choosing = "theirs"
                                card.useProviderRequested()
                            }
                        }
                    }
                }
            }
            Label { visible: !!card.event?.meetFailed; Layout.fillWidth: true; wrapMode: Text.WordWrap; text: qsTr("Google could not create the Meet link."); color: Theme.warning }
            Label {visible:!!card.event?.meetPending;text:qsTr("Creating Google Meet link…");color:Theme.fgMuted}
            RowLayout {
                visible: (locationLabel.text.length > 0 || card.hasMeeting) && !card.booking
                Layout.fillWidth: true
                Layout.topMargin: 6
                spacing: 7
                Icon { visible: locationLabel.text.length > 0; name: "map-pin"; size: 15 }
                Label {
                    id: locationLabel
                    Layout.fillWidth: true
                    text: card.event?.location ?? ""
                    wrapMode: Text.WordWrap
                }
                Button {
                    visible: card.hasMeeting
                    size: "sm"; variant: "primary"; icon.name: "external"
                    text: card.event?.meetingProvider ? qsTr("Join %1").arg(card.event.meetingProvider) : qsTr("Join meeting")
                    onClicked: card.launchMeeting(card.meeting)
                }
            }
            RowLayout {
                visible: card.joinFailed && card.hasMeeting
                Layout.fillWidth: true
                Label { Layout.fillWidth: true; wrapMode: Text.WordWrap; color: Theme.fgMuted; text: card.linkCopied ? qsTr("Meeting link copied.") : qsTr("Could not open the meeting.") }
                Button {
                    text: qsTr("Copy link"); size: "sm"; variant: "ghost"
                    onClicked: card.copyMeeting(card.meeting)
                }
                TextEdit { id: copyField; visible: false }
            }
            Label {
                visible: text.length > 0
                Layout.fillWidth: true; wrapMode: Text.WordWrap; color: Theme.fgMuted
                text: card.event?.notes ?? ""
            }
            ColumnLayout {
                visible: (card.event?.invitationDetails ?? "") !== ""
                Layout.fillWidth: true
                spacing: 0
                Button {
                    objectName: "calendarInvitationToggle"
                    Layout.alignment: Qt.AlignLeft
                    variant: "ghost"; size: "sm"
                    text: qsTr("Invitation details")
                    icon.name: "chevron-right"
                    iconRotation: 90 * invitationBody.progress
                    Accessible.description: card.invitationExpanded ? qsTr("Expanded") : qsTr("Collapsed")
                    onClicked: card.invitationExpanded = !card.invitationExpanded
                }
                Disclosure {
                    id: invitationBody
                    objectName: "calendarInvitationBody"
                    Layout.fillWidth: true
                    expanded: card.invitationExpanded
                    animate: card.opened
                    topInset: 7
                    sourceComponent: Label {
                        wrapMode: Text.WordWrap
                        color: Theme.fgMuted
                        text: {
                            const details = card.event?.invitationDetails ?? ""
                            const summary = card.event?.notes ?? ""
                            return summary && details.startsWith(summary) ? details.slice(summary.length).trim() : details
                        }
                    }
                }
            }
            Rectangle { visible: card.guests.length > 0 && !card.booking; Layout.topMargin: 8; Layout.fillWidth: true; implicitHeight: 1; color: Theme.line }
            ColumnLayout {
                visible: card.guests.length > 0 && !card.booking
                Layout.fillWidth: true
                spacing: 0
                Button {
                    objectName: "calendarGuestsToggle"
                    variant: "ghost"; size: "sm"
                    text: card.guests.length === 1 ? qsTr("1 guest") : qsTr("%1 guests").arg(card.guests.length)
                    icon.name: "chevron-right"
                    iconRotation: 90 * guestsBody.progress
                    Accessible.description: card.guestsExpanded ? qsTr("Expanded") : qsTr("Collapsed")
                    onClicked: card.guestsExpanded = !card.guestsExpanded
                }
                Disclosure {
                    id: guestsBody
                    objectName: "calendarGuestsBody"
                    Layout.fillWidth: true
                    expanded: card.guestsExpanded && card.guests.length > 0
                    animate: card.opened
                    topInset: 7
                    sourceComponent: ColumnLayout {
                        spacing: 7
                        Repeater {
                            model: card.guests
                            delegate: RowLayout {
                                required property var modelData
                                Layout.fillWidth: true
                                spacing: 8
                                SenderPhoto {
                                    id: guestPhoto
                                    accountId: card.event?.accountId ?? -1
                                    email: modelData.email || (modelData.name.includes("@") ? modelData.name : "")
                                    gravatar: card.gravatar
                                    faces: card.senderFaces
                                }
                                Avatar { size: 22; name: modelData.name; photoSource: guestPhoto.source }
                                Label { Layout.fillWidth: true; text: modelData.isSelf ? qsTr("%1 (you)").arg(modelData.name) : modelData.name; elide: Text.ElideRight }
                                ResponseMark { status: modelData.status; person: modelData.name }
                            }
                        }
                    }
                }
            }
            RowLayout {
                visible: card.event?.role === "guest" && !card.cancelled
                Layout.topMargin: 6
                Layout.fillWidth: true
                Label { Layout.fillWidth: true; text: qsTr("Your response") }
                ResponseMark { visible: !card.event?.canRespond; status: card.event?.response ?? ""; person: qsTr("Your response") }
                Repeater {
                    model: card.event?.canRespond ? [{label:qsTr("Yes"), response:"yes", verb:"accepted"}, {label:qsTr("Maybe"), response:"maybe", verb:"tentative"}, {label:qsTr("No"), response:"no", verb:"declined"}] : []
                    Button {
                        required property var modelData
                        readonly property bool selected: card.event?.response === modelData.response
                        size: "sm"; variant: selected ? "secondary" : "ghost"
                        text: modelData.label; icon.name: selected ? "check" : ""
                        Accessible.name: qsTr("Respond %1").arg(text)
                        Accessible.checkable: true; Accessible.checked: selected
                        onClicked: if (!selected) card.actionRequested(modelData.verb)
                    }
                }
            }
        }
    }
}
