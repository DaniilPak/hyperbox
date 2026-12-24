import QtQuick
import QtTest
import Hyperbox
import "../../../ui/tests/support"

// A card's dot has the calendar's color, not the account's.
Item {
    id: test
    readonly property bool busy: driver.busy
    TestEvent { id: input }
    CalendarWeekPage { id: week; anchors.fill: parent; demoMode: true; weekModel: fake }
    readonly property color own: "#cc2233"
    QtObject {
        id: fake
        property string initialDate: "2026-11-12"
        property string weekJson: "{}"
        property string error: ""
        property bool onlineMode: false
        signal calendarStatus(string key, string state, string message)
        signal openConsent(string url)
        signal refreshFinished(string key, string start, string state, string message, real retryAfterSeconds)
        signal meetCreationFailed()
        signal eventCreated(string requestId, string error, bool uncertain)
        signal writeConsentChanged(string requestId, bool waiting)
        function newEventId() { return "fake" }
        function loadMonth(start, scope, hidden) { loadWeek(start, scope, hidden) }
        function loadWeek(start, scope, hidden) {
            const color = String(test.own)
            const colors = {fill:color,hover:color,bar:color,ink:"#000000",onBar:"#ffffff",past:color,pastInk:"#000000"}
            const event = {key:"e:1",calendarKey:"c:2",calendar:"Family",account:"Work",accountId:1,
                title:"Existing event",day:2,startMinute:600,endMinute:720,startMs:Date.UTC(2026,10,11,10),
                endMs:Date.UTC(2026,10,11,12),startDate:"2026-11-11",endDate:"2026-11-11",
                column:0,columns:1,tone:1,shade:2,editable:true,span:1,allDay:false,pending:false,cancelled:false,guests:[],role:"organizer",response:"",location:"",notes:""}
            weekJson = JSON.stringify({startDate: start, accounts: [
                {key:"a:1",name:"Work",tone:1,calendars:[
                    {key:"c:2",name:"Family",shade:2,writable:true,primary:true,colors:colors}]}], events:[event]})
        }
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
    function click(item) { input.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1) }
    function popup(name) { return find(week, item => item.item?.objectName === name)?.item }
    function block() { return find(week, item => item.occurrence?.key === "e:1" && item.visible && item.width > 0) }
    function mark(card) { return find(card?.contentItem, item => item.dotSize !== undefined && item.tint !== undefined) }
    function check(ok, text) {
        if (!ok) throw new Error(text)
    }
    function details() { return find(week, item => item.item?.event !== undefined && item.item?.bookingFor !== undefined)?.item }
    function editor() { return find(week, item => item.item?.occurrence !== undefined && item.item?.ownAddress !== undefined)?.item }

    StepDriver {
        id: driver
        interval: 50
        steps: [
            { what: "open the event", until: () => test.block(), then: () => test.click(test.block()) },
            { what: "the details dot has the calendar's color", until: () => test.details()?.opened,
              then: () => {
                  const tint = test.mark(test.details()).tint
                  test.check(Qt.colorEqual(tint, test.own), "details: " + tint)
                  test.details().editRequested(test.details().event)
              } },
            { what: "the editor dot too", until: () => test.editor()?.opened,
              then: () => {
                  const tint = test.mark(test.editor()).tint
                  test.check(Qt.colorEqual(tint, test.own), "editor: " + tint)
              } }
        ]
    }
}
