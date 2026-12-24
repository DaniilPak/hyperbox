import QtQuick
import QtQuick.Templates as T
import QtQuick.Layouts
import Hyperbox
import Hyperbox.Ui

CalendarQuickCard {
    id: editor
    objectName: "calendarEventEditor"
    bodyHeight: form.implicitHeight
    blockDismissal: saving || (picker.item?.visible ?? false) || startTime.open || endTime.open
    property bool addMeet: false
    // Your own address: on the event already, so never a new guest.
    property string ownAddress
    readonly property bool sameDay: dayText(startValue) === dayText(endValue)
    readonly property bool allDay: occurrence?.allDay ?? false
    onOpened: title.forceActiveFocus(Qt.PopupFocusReason)
    onClosed: {
        if (anchorItem?.visible && anchorItem.occurrence?.key === occurrence?.key)
            anchorItem.forceActiveFocus(Qt.PopupFocusReason)
        anchorItem = null
        anchorPoint = null
    }
    required property var model
    property date startValue
    property date endValue
    readonly property string clockFormat: MailService.nowMs > 0 ? "h:mm AP" : Format.locale.timeFormat(Locale.ShortFormat)
    property var occurrence
    // The calendar\'s color; without one, the account\'s.
    property color markColor: "transparent"
    readonly property var guests: guestField.guests
    property string requestId
    property string failure
    property bool saving
    property bool waiting
    property bool uncertain
    property bool locked: saving || uncertain
    function shiftDay(date,offset) {
        const value=new Date(date+"T12:00:00")
        value.setDate(value.getDate()+offset)
        return dayText(value)
    }
    function dayText(ms) { return Qt.formatDate(new Date(ms),"yyyy-MM-dd") }
    function boundaryText(value) {
        const date = Format.locale.toString(value, "ddd, MMM d, yyyy")
        return occurrence?.allDay ? date : qsTr("%1 · %2").arg(date).arg(Format.locale.toString(value, clockFormat))
    }
    function draftFields() {
        return { occurrence, requestId, title: title.text, startMs: startValue.getTime(), endMs: endValue.getTime(),
            guests, address: guestField.text, addMeet, uncertain: uncertain || saving, failure }
    }
    function restoreFields(fields) {
        occurrence = fields.occurrence; requestId = fields.requestId; title.text = fields.title
        startValue = new Date(fields.startMs); endValue = new Date(fields.endMs)
        guestField.reset(fields.guests); guestField.text = fields.address; guestField.adding = !!fields.address
        addMeet = fields.addMeet; uncertain = fields.uncertain; failure = fields.failure
        place(); open()
    }
    function begin(e, anchor = null, point = null) {
        anchorPoint = point
        anchorItem = anchor
        occurrence=e; title.text=e.title
        startValue = e.allDay ? new Date(e.startDate + "T12:00:00") : new Date(e.startMs)
        endValue = e.allDay ? new Date(shiftDay(e.endDate, -1) + "T12:00:00") : new Date(e.endMs)
        guestField.reset((e.guests || []).map(g => ({email:g.email || (g.name.includes("@") ? g.name : ""),name:g.name,organizer:g.status==="organizer"})))
        addMeet=false; failure=""; saving=false;waiting=false;uncertain=false
        requestId=model.newEventId();place();open()
    }
    function submit() {
        if (saving || !title.text.trim()) return
        if (!guestField.commit()) { guestField.open(); return }
        const e=occurrence
        const data={key:e.key,etag:e.etag ?? "",title:title.text.trim(),addMeet:addMeet,guests:guestField.emails}
        const retained = new Set(data.guests.map(email => email.toLowerCase()))
        data.removedGuests = (e.guests || []).filter(g => g.status !== "organizer" && g.email && !retained.has(g.email.toLowerCase())).map(g => g.email)
        if (isNaN(startValue.getTime()) || isNaN(endValue.getTime()) || (e.allDay ? endValue < startValue : endValue <= startValue)) {
            failure=qsTr("Choose an end after the start.");return
        }
        if (e.allDay) {
            const from = dayText(startValue), until = shiftDay(dayText(endValue), 1)
            if (from !== e.startDate || until !== e.endDate) { data.startDate = from; data.endDate = until }
        } else if (startValue.getTime() !== e.startMs || endValue.getTime() !== e.endMs) {
            data.startMs = startValue.getTime()
            data.endMs = endValue.getTime()
        }
        Analytics.count("event_edit", "calendar")
        saving=true; failure="";model.updateEvent(JSON.stringify(data),requestId)
    }
    Connections {
        target: editor.model
        ignoreUnknownSignals: true
        function onWriteConsentChanged(id, waiting) { if (id===editor.requestId) editor.waiting=waiting }
        function onEventCreated(id,error,uncertain) {
            if (id!==editor.requestId) return
            editor.waiting=false;editor.saving=false;editor.failure=error;editor.uncertain=uncertain === true
            if (!error) editor.close()
        }
    }
    readonly property var schedulePicker: picker.item
    onAboutToHide: if (picker.item?.visible) picker.item.close()
    // The date line, an all-day event's days and an end on another day: the date picker. The date
    // line picks a day only: the event moves there and keeps its times.
    function chooseDate(button, pickingStart, dayOnly) {
        picker.active = true
        picker.item.anchor = button
        picker.item.pickingStart = pickingStart
        picker.item.dayOnly = dayOnly
        picker.item.openAt(pickingStart ? startValue : endValue)
    }
    // The length a new start keeps. An end already before the start has no length to keep: the
    // event's own is used.
    function keptLength() {
        const e = occurrence
        const shown = endValue.getTime() - startValue.getTime()
        return shown > 0 || e.allDay && shown === 0 ? shown
            : e.allDay ? (new Date(e.endDate + "T12:00:00") - new Date(e.startDate + "T12:00:00")) - 86400000
            : e.endMs - e.startMs
    }
    function moveStart(value) {
        const length = keptLength()
        startValue = value
        endValue = new Date(value.getTime() + length)
        failure = ""
    }
    function minuteOf(date) { return date.getHours() * 60 + date.getMinutes() }
    // `minute` on the start's day; the event's own instant when it is that minute (its seconds kept,
    // so a turn and a turn back, or Esc on the wheel, change nothing).
    function onStartDay(minute, own) {
        const value = new Date(startValue.getFullYear(), startValue.getMonth(), startValue.getDate(), 0, minute)
        return own && dayText(own) === dayText(value) && minuteOf(own) === minute ? own : value
    }
    Loader {
        id: picker
        active: false
        sourceComponent: DateTimePicker {
            objectName: "eventSchedulePicker"
            property bool pickingStart: true
            property bool dayOnly: false
            anchor: startDay
            allowPast: true
            dateOnly: dayOnly || (editor.occurrence?.allDay ?? false)
            confirmText: qsTr("Apply")
            showSendSummary: false
            label: pickingStart ? qsTr("Choose start") : qsTr("Choose end")
            clockFormat: editor.clockFormat
            onAccepted: value => {
                // A new start keeps the event's length, so moving it to another day moves its end too.
                const start = editor.startValue
                if (dayOnly && !editor.allDay)
                    value = new Date(value.getFullYear(), value.getMonth(), value.getDate(), start.getHours(), start.getMinutes(), start.getSeconds(), start.getMilliseconds())
                if (pickingStart) editor.moveStart(value)
                else {
                    editor.endValue = value
                    editor.failure = ""
                }
            }
        }
    }
    component Boundary: T.Button {
        id: control
        enabled: !editor.locked
        property bool isStart
        readonly property date instant: isStart ? editor.startValue : editor.endValue
        Accessible.name: (isStart ? qsTr("Change start, %1") : qsTr("Change end, %1")).arg(editor.boundaryText(instant))
        onClicked: editor.chooseDate(control, isStart, dateHeading)
        hoverEnabled: true
        leftPadding: 0; rightPadding: 0
        leftInset: -2; rightInset: -2
        property bool dateHeading: false
        implicitWidth: Math.ceil(implicitContentWidth) + 2; implicitHeight: Theme.controlMd
        contentItem: Label {
            style: control.dateHeading ? Theme.text.label : Theme.text.control
            // .event-range: tabular digits, so a new time does not move the end and the length.
            font.features: control.dateHeading ? ({}) : { "tnum": 1 }
            text: control.text
            verticalAlignment: Text.AlignVCenter; elide: Text.ElideRight
            color: Theme.fg
        }
        background: Rectangle {
            radius: Theme.radiusSm; color: control.hovered ? Theme.surfaceRaisedHover : "transparent"
            FocusRing { visible: control.visualFocus; radius: parent.radius }
        }
    }

    contentItem: Flickable {
        id: scroll
        boundsBehavior: Flickable.StopAtBounds; clip: true
        contentWidth: width; contentHeight: form.implicitHeight + editor.verticalInset * 2
        ColumnLayout {
            id: form
            anchors { left: parent.left; right: parent.right; top: parent.top
                      leftMargin: editor.formInset; rightMargin: editor.formInset; topMargin: editor.verticalInset }
            spacing: 0
            RowLayout {
                Layout.fillWidth: true; spacing: Theme.space2
                Layout.preferredHeight: Theme.controlMd
                AccountMark { tone: editor.occurrence?.tone ?? 1; color: editor.markColor; dotSize: 8 }
                Label {
                    Layout.fillWidth: true; style: Theme.text.control; elide: Text.ElideRight
                    text: [editor.occurrence?.calendar, editor.occurrence?.account]
                            .filter((name, i, names) => name && (i === 0 || name.trim().toLowerCase() !== (names[0] || "").trim().toLowerCase())).join(" · ")
                }
                IconButton {
                    icon.name: "x"; text: qsTr("Close event editor"); kbd: "Esc"; size: "sm"
                    enabled: !editor.saving; onClicked: editor.close()
                }
            }
            CalendarTitleInput {
                id: title; objectName: "editEventTitle"; readOnly: editor.locked
                onAccepted: if (!inputMethodComposing) editor.submit()
            }
            Label {
                visible: !!editor.occurrence && editor.occurrence.recurringInstance !== false
                Layout.fillWidth: true; wrapMode: Text.WordWrap
                style: Theme.text.caption; color: Theme.fgMuted
                text: editor.occurrence?.recurringInstance ? qsTr("Changes apply only to this occurrence.")
                                                          : qsTr("Changes apply only to this event.")
            }
            CalendarFormRow {
                Layout.topMargin: Theme.space2
                iconName: "calendar"
                Boundary {
                    objectName: "editEventDate"; dateHeading: true; isStart: true; Layout.fillWidth: true
                    text: Format.locale.toString(editor.startValue, "dddd, MMMM d, yyyy")
                }
            }
            CalendarFormRow {
                // EventTimeStart, EventTimeEnd: a time opens the wheel over itself. A new start keeps
                // the length; an end on the start's day runs to midnight, each row with its length.
                Boundary {
                    id: startDay; objectName: "editEventStartDay"; isStart: true; visible: editor.allDay
                    text: Format.locale.toString(instant, "MMM d")
                }
                TimeButton {
                    id: startTime; objectName: "editEventStart"; visible: !editor.allDay; enabled: !editor.locked
                    label: qsTr("Start time"); minute: editor.minuteOf(editor.startValue)
                    clock: m => Format.locale.toString(new Date(2000, 0, 1, 0, m), editor.clockFormat)
                    onTurned: m => editor.moveStart(editor.onStartDay(m, new Date(editor.occurrence.startMs)))
                }
                Label { style: Theme.text.control; text: "–"; color: Theme.fgMuted }
                Boundary {
                    id: endDay; objectName: "editEventEndDay"; isStart: false; Layout.maximumWidth: 175
                    visible: editor.allDay || !editor.sameDay
                    text: editor.allDay ? Format.locale.toString(instant, "MMM d")
                        : Format.locale.toString(instant, "MMM d") + " · " + Format.locale.toString(instant, editor.clockFormat)
                }
                TimeButton {
                    id: endTime; objectName: "editEventEnd"; visible: !endDay.visible; enabled: !editor.locked
                    label: qsTr("End time"); minute: editor.minuteOf(editor.endValue)
                    first: startTime.minute + 15; last: 1440; lengthFrom: startTime.minute
                    clock: startTime.clock
                    onTurned: m => { editor.endValue = editor.onStartDay(m, new Date(editor.occurrence.endMs)); editor.failure = "" }
                }
                Label {
                    Layout.fillWidth: true; elide: Text.ElideRight; style: Theme.text.caption; color: Theme.fgMuted
                    font.features: { "tnum": 1 }
                    text: editor.allDay ? qsTr("All day") : editor.endValue > editor.startValue
                          ? Format.eventLength(Math.round((editor.endValue - editor.startValue) / 60000)) : ""
                }
            }
            Rectangle { Layout.fillWidth: true; Layout.topMargin: Theme.space2; Layout.bottomMargin: Theme.space2; implicitHeight: 1; color: Theme.line }
            CalendarFormRow {
                iconName: "mail"
                CalendarGuestInput {
                    id: guestField
                    objectName: "editGuestAddress"
                    readOnly: editor.locked
                    organizerEmails: [editor.ownAddress].filter(Boolean)
                }
            }
            CalendarMeetButton {
                visible: !editor.occurrence?.joinUrl && !editor.occurrence?.meetPending
                added: editor.addMeet
                enabled: !editor.locked
                onClicked: editor.addMeet = !editor.addMeet
            }
            CalendarFormRow {
                visible: !!editor.occurrence?.joinUrl || !!editor.occurrence?.meetPending
                iconName: "check"
                Label {
                    Layout.fillWidth: true; wrapMode: Text.WordWrap
                    style: Theme.text.control; color: Theme.fgMuted
                    text: editor.occurrence?.meetPending ? qsTr("Creating Google Meet link…") : qsTr("%1 meeting attached").arg(editor.occurrence?.meetingProvider || qsTr("Video"))
                }
            }
            RowLayout {
                visible: editor.waiting; Layout.fillWidth: true
                Label { Layout.fillWidth: true; text: qsTr("Waiting for Google…"); color: Theme.fgMuted }
                Button { size: "sm"; variant: "ghost"; text: qsTr("Cancel sign-in"); onClicked: editor.model.cancelConsent() }
            }
            Label { visible: !!text; text: editor.failure || guestField.error; Layout.fillWidth: true; wrapMode: Text.WordWrap; color: Theme.danger }
            Rectangle { Layout.fillWidth: true; Layout.topMargin: Theme.space2; implicitHeight: 1; color: Theme.line }
            RowLayout {
                Layout.fillWidth: true; Layout.topMargin: Theme.space3
                Item { Layout.fillWidth: true }
                Button {
                    objectName: "saveEditedEvent"; variant: "primary"
                    text: editor.uncertain ? qsTr("Retry save") : editor.guests.some(g => !g.organizer) || editor.occurrence?.guests?.some(g => g.status !== "organizer") || guestField.pending ? qsTr("Save & send updates") : qsTr("Save")
                    enabled: !!title.text.trim() && !editor.saving
                    loading: editor.saving; loadingLabel: qsTr("Saving…"); onClicked: editor.submit()
                }
            }
        }
        WheelScroller { flickable: scroll; enabled: scroll.contentHeight > scroll.height }
    }
}
