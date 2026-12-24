// env: HYPERBOX_CAPTURE_TZ=Europe/Berlin
import QtQuick
import QtTest
import Hyperbox
import "../../../ui/tests/support"

Item {
    id: test
    readonly property bool busy: driver.busy
    TestEvent { id: input }
    property real cardX: 0
    property real cardHeight: 0
    CalendarWeekPage { id: week; anchors.fill: parent; demoMode: true; weekModel: fake }
    QtObject {
        id: fake
        property string initialDate: "2026-11-12"
        property string weekJson: "{}"
        property string error: ""
        property bool onlineMode: false
        property var writes: []
        property int serial: 0
        signal calendarStatus(string key, string state, string message)
        signal openConsent(string url)
        signal refreshFinished(string key, string start, string state, string message, real retryAfterSeconds)
        signal meetCreationFailed()
        signal eventCreated(string requestId, string error, bool uncertain)
        signal writeConsentChanged(string requestId, bool waiting)
        property string waiting: ""
        function cancelConsent() {
            writeConsentChanged(waiting, false)
            eventCreated(waiting, "Calendar permission was cancelled.", false)
            waiting = ""
        }
        function newEventId() { return "fake-" + ++serial }
        function loadMonth(start, scope, hidden) {
            loadWeek(start, scope, hidden)
            const data = JSON.parse(weekJson)
            data.events = scope === "c:1" ? [] : [Object.assign({}, data.events[0], {day: 27, span: 2, allDay: true})]
            weekJson = JSON.stringify(data)
        }
        function loadWeek(start, scope, hidden) {
            const busyEvent = {key:"e:1",calendarKey:"c:2",calendar:"My events",account:"Work",
                title:"Existing event",day:2,startMinute:600,endMinute:660,startMs:Date.UTC(2026,10,11,10),
                endMs:Date.UTC(2026,10,11,11),startDate:"2026-11-11",endDate:"2026-11-11",
                column:0,columns:1,tone:1,shade:2,editable:true,span:1,allDay:false,pending:false,cancelled:false,guests:[],role:"viewer",response:"",location:"",notes:""}
            weekJson = JSON.stringify({startDate: start, accounts: [
                {key:"a:1",name:"Work",tone:1,calendars:[
                    {key:"c:1",name:"Read only",shade:1,writable:false},
                    {key:"c:2",name:"My events",shade:2,writable:true,primary:true}]}], events:[busyEvent]})
        }
        function createEvent(key, title, from, until, id, guests, meet) {
            writes = writes.concat([{key, title, from, until, id, guests, meet}])
            eventCreated(id, "", false)
        }
        function createAllDayEvent(key, title, startDate, endDate, id, guests, meet, recurrence) {
            writes = writes.concat([{key, title, startDate, endDate, id, guests, meet, recurrence, allDay: true}])
            eventCreated(id, "", false)
        }
    }

    // A day of the mini month on the screen.
    function dayButton(d, m) {
        const side = find(week, item => item.objectName === "calendarWeekSidebar")
        return find(side, item => item.visible && item.dateValue?.getDate() === d && item.dateValue.getMonth() === m)
    }
    function find(item, match) {
        if (!item) return null
        if (match(item)) return item
        for (const child of item.children) {
            const hit = find(child, match)
            if (hit) return hit
        }
        return null
    }
    function picker() { return card().datePicker }
    function click(item) { input.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1) }
    function cell(n) { return find(picker().contentItem, i => i.outside === false && i.date?.getDate() === n) }
    function apply() { click(find(picker().contentItem, i => i.clicked !== undefined && i.text === "Apply")) }
    function ymd(d) { return Qt.formatDate(d, "yyyy-MM-dd") }
    function save() { click(inCard("calendarDraftSave")) }
    function lastWrite() { return fake.writes[fake.writes.length - 1] }
    function newAllDayDraft() {
        input.mouseClick(plane(), slotX(), slotY(), Qt.LeftButton, Qt.NoModifier, -1)
    }
    // A stored draft that starts on `day`, as the workspace restores it.
    function restored(day, extraDays) {
        week.draftDay = week.parseDate(day)
        const fields = card().draftFields()
        fields.allDay = true
        fields.extraDays = extraDays
        card().restoreFields(fields)
    }
    // A failed check stops the test, as the rest of a step builds on it.
    function check(ok, text) {
        if (!ok) throw new Error(text)
    }
    function plane() { return find(week, item => item.objectName === "calendarSlotInput") }
    function card() { return find(week, item => item.item?.objectName === "calendarQuickCreate")?.item }
    function inCard(name) { return find(card().contentItem, item => item.objectName === name) }
    // The slot at 10:00 on the first day.
    function slotX() { return plane().width / 14 }
    function slotY() { return 10 * week.hourHeight }

    StepDriver {
        id: driver
        interval: 50
        timeout: 30000
        steps: [
            { what: "click a free slot", until: () => test.plane()?.enabled,
              then: () => input.mouseClick(test.plane(), test.slotX(), test.slotY(), Qt.LeftButton, Qt.NoModifier, -1) },
            { what: "turn on All day by its label", until: () => test.card()?.opened,
              then: () => {
                  for (const c of "offsite") input.keyClickChar(c, Qt.NoModifier, -1)
                  const toggle = test.inCard("calendarDraftAllDay")
                  test.check(toggle?.visible && !toggle.checked && test.inCard("calendarDraftStart").visible, "the times show while All day is off")
                  // The label, at the control's right end, toggles the box too.
                  input.mouseClick(toggle, toggle.width - 4, toggle.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
                  test.check(test.card().allDay && toggle.checked, "a click on the label turns All day on")
                  test.check(!test.inCard("calendarDraftStart").visible, "All day hides the times")
              } },
            { what: "Space turns it off and on again",
              then: () => {
                  const toggle = test.inCard("calendarDraftAllDay")
                  toggle.forceActiveFocus(Qt.TabFocusReason)
                  input.keyClick(Qt.Key_Space, Qt.NoModifier, -1)
                  test.check(!test.card().allDay && test.inCard("calendarDraftStart").visible, "Space turns All day off")
                  input.mouseClick(toggle, 7, toggle.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
                  test.check(test.card().allDay, "a click on the box turns All day on")
                  input.mouseClick(test.inCard("calendarDraftSave"), 8, 8, Qt.LeftButton, Qt.NoModifier, -1)
              } },
            { what: "the save sends the day, not times", until: () => !test.card().visible,
              then: () => {
                  const w = fake.writes[0]
                  test.check(fake.writes.length === 1 && w.allDay && w.title === "offsite" && w.key === "c:2"
                             && w.startDate === "2026-11-09" && w.endDate === "2026-11-10" && w.recurrence === "",
                             "all-day save: " + JSON.stringify(w))
              } },
            { what: "a new draft starts with All day off",
              then: () => input.mouseClick(test.plane(), test.slotX(), test.slotY(), Qt.LeftButton, Qt.NoModifier, -1) },
            { what: "check and close", until: () => test.card()?.opened,
              then: () => {
                  test.check(!test.card().allDay && test.inCard("calendarDraftStart").visible, "All day resets for a new event")
                  input.keyClick(Qt.Key_Escape, Qt.NoModifier, -1)
              } },
            { what: "a draft for a range", until: () => !test.card().visible, then: () => test.newAllDayDraft() },
            { what: "All day shows both days", until: () => test.card()?.opened,
              then: () => {
                  for (const c of "trip") input.keyClickChar(c, Qt.NoModifier, -1)
                  test.click(test.inCard("calendarDraftAllDay"))
              } },
            { what: "open the end day", until: () => test.inCard("calendarDraftEndDate")?.visible,
              then: () => {
                  test.check(test.inCard("calendarDraftStartDate").visible, "the start day shows")
                  test.click(test.inCard("calendarDraftEndDate"))
              } },
            { what: "days before the start are blocked", until: () => test.picker()?.opened,
              then: () => {
                  test.check(!test.cell(8).enabled && test.cell(9).enabled, "the 8th is blocked, the start day is not")
                  test.click(test.cell(11))
                  test.apply()
              } },
            { what: "open the start day", until: () => !test.picker().visible,
              then: () => {
                  test.check(test.card().extraDays === 2 && test.card().visible, "three days: " + test.card().extraDays)
                  test.click(test.inCard("calendarDraftStartDate"))
              } },
            { what: "move the start", until: () => test.picker().opened,
              then: () => { test.click(test.cell(10)); test.apply() } },
            { what: "the length is kept and the block moves", until: () => !test.picker().visible,
              then: () => {
                  test.check(test.ymd(test.card().day) === "2026-11-10" && test.card().extraDays === 2, "start moved, length kept")
                  test.check(week.draftColumn === 1, "the draft block follows: " + week.draftColumn)
                  test.save()
              } },
            { what: "the save sends the range", until: () => !test.card().visible,
              then: () => {
                  const w = test.lastWrite()
                  test.check(w.startDate === "2026-11-10" && w.endDate === "2026-11-13", "range: " + JSON.stringify(w))
                  test.newAllDayDraft()
              } },
            { what: "a new draft is one day again", until: () => test.card()?.opened,
              then: () => {
                  test.check(test.card().extraDays === 0, "one day")
                  for (const c of "new year") input.keyClickChar(c, Qt.NoModifier, -1)
                  test.restored("2026-12-31", 1)
              } },
            { what: "over the new year", until: () => test.card().opened,
              then: () => {
                  test.check(test.card().extraDays === 1, "a restored draft keeps its length")
                  test.save()
              } },
            { what: "year boundary is right", until: () => !test.card().visible,
              then: () => {
                  const w = test.lastWrite()
                  test.check(w.startDate === "2026-12-31" && w.endDate === "2027-01-02", "year: " + JSON.stringify(w))
                  test.newAllDayDraft()
              } },
            { what: "over a clock change", until: () => test.card()?.opened,
              then: () => {
                  for (const c of "dst") input.keyClickChar(c, Qt.NoModifier, -1)
                  test.restored("2027-03-27", 2)
                  test.save()
              } },
            { what: "no day is lost", until: () => !test.card().visible,
              then: () => {
                  const w = test.lastWrite()
                  test.check(w.startDate === "2027-03-27" && w.endDate === "2027-03-30", "dst: " + JSON.stringify(w))
                  test.newAllDayDraft()
              } },
            { what: "back over the autumn clock change", until: () => test.card()?.opened,
              then: () => {
                  for (const c of "autumn") input.keyClickChar(c, Qt.NoModifier, -1)
                  test.check(new Date(2027, 0, 1).getTimezoneOffset() !== new Date(2027, 6, 1).getTimezoneOffset(),
                             "the test runs in a zone with clock changes")
                  test.restored("2027-10-30", 2)
                  test.check(test.ymd(test.card().lastDay) === "2027-11-01", "last day: " + test.card().lastDay)
                  test.save()
              } },
            { what: "no day is lost in autumn", until: () => !test.card().visible,
              then: () => {
                  const w = test.lastWrite()
                  test.check(w.startDate === "2027-10-30" && w.endDate === "2027-11-02", "autumn: " + JSON.stringify(w))
                  test.newAllDayDraft()
              } },
            { what: "a broken range cannot save", until: () => test.card()?.opened,
              then: () => {
                  for (const c of "bad") input.keyClickChar(c, Qt.NoModifier, -1)
                  test.restored("2026-11-12", -1)
                  test.check(!test.card().canSave && test.card().validationText === "Choose an end date on or after the start date.",
                             "end before start: " + test.card().validationText)
                  test.restored("2026-11-09", 2)
                  const repeat = test.inCard("calendarDraftRecurrence")
                  repeat.preset = "DAILY"
                  test.check(repeat.overlaps && test.card().canSave, "a repeat shorter than the event warns but saves")
                  repeat.preset = "WEEKLY"
                  test.check(!repeat.overlaps, "weekly does not overlap")
                  repeat.preset = "custom"
                  repeat.ending = "until"
                  repeat.weekdays = [1]
                  week.draftDay = week.parseDate("2027-01-13")
                  test.check(repeat.weekdays.length === 1 && repeat.weekdays[0] === 3, "the weekday follows the start: " + repeat.weekdays)
                  test.check(test.ymd(repeat.until) === "2027-02-13" && !repeat.error, "the default end follows: " + repeat.until)
                  repeat.preset = "none"
                  test.click(test.inCard("calendarDraftAllDay"))
                  test.save()
              } },
            { what: "times are on the chosen start day", until: () => !test.card().visible,
              then: () => {
                  const w = test.lastWrite()
                  test.check(!w.allDay && test.ymd(new Date(w.from)) === "2027-01-13", "timed: " + JSON.stringify(w))
                  test.newAllDayDraft()
              } },
            { what: "All day once more", until: () => test.card()?.opened,
              then: () => test.click(test.inCard("calendarDraftAllDay")) },
            { what: "open a date", until: () => test.inCard("calendarDraftEndDate")?.visible,
              then: () => test.click(test.inCard("calendarDraftEndDate")) },
            { what: "the card is closed from outside", until: () => test.picker()?.opened,
              then: () => test.card().close() },
            { what: "the date picker goes with it", until: () => !test.card().visible,
              then: () => test.check(!test.picker().opened, "no date picker stays behind") },
            { what: "a draft in the middle of the week",
              then: () => input.mouseClick(test.plane(), test.slotX() * 7, test.slotY(), Qt.LeftButton, Qt.NoModifier, -1) },
            { what: "All day for it", until: () => test.card()?.opened,
              then: () => test.click(test.inCard("calendarDraftAllDay")) },
            { what: "start in an earlier week, with a taller card", until: () => test.inCard("calendarDraftStartDate")?.visible,
              then: () => {
                  test.cardX = test.card().x
                  test.cardHeight = test.card().height
                  test.card().dayEdited(new Date(2026, 10, 2, 12))
                  test.inCard("calendarDraftRecurrence").preset = "custom"
              } },
            { what: "the card keeps its place", until: () => test.card().height > test.cardHeight,
              then: () => {
                  test.check(test.card().x === test.cardX, "earlier week: " + test.cardX + " -> " + test.card().x)
                  test.cardHeight = test.card().height
                  test.card().dayEdited(new Date(2026, 10, 28, 12))
                  test.inCard("calendarDraftRecurrence").preset = "none"
              } },
            { what: "also for a later week", until: () => test.card().height < test.cardHeight,
              then: () => test.check(test.card().x === test.cardX, "later week: " + test.cardX + " -> " + test.card().x) },
            { what: "a custom week drops the old start's day",
              then: () => {
                  const repeat = test.inCard("calendarDraftRecurrence")
                  week.draftDay = week.parseDate("2026-11-14")
                  repeat.reset()
                  repeat.preset = "custom"
                  repeat.weekdays = [6, 1]
                  week.draftDay = week.parseDate("2026-11-17")
                  test.check(String([...repeat.weekdays].sort()) === "1,2", "Saturday goes: " + repeat.weekdays)
                  // A day the person chose stays, also after it was the start for a while.
                  week.draftDay = week.parseDate("2026-11-16")
                  week.draftDay = week.parseDate("2026-11-19")
                  test.check(String([...repeat.weekdays].sort()) === "1,4", "Monday stays: " + repeat.weekdays)
              } }
        ]
    }
}
