import QtQuick
import QtTest
import Hyperbox.Ui
import "support"

// Run by crates/app/tests/qml.rs. DateTimePicker in its Popover, on Wednesday, November 11,
// 2026 at 09:00, with real clicks and keys: the anchor opens it on tomorrow at 08:00 with the grid
// focused; arrows skip past days; Page Up and Down change the month (not before this one); Home and
// End; Enter and a click choose a day; the time field takes "2015" and Up adds 15 minutes; a past
// time is an error that disables Schedule; Enter outside the grid schedules (`accepted(date)`); Esc,
// Cancel and a click outside reject; the focus goes back to the anchor each time. The popover
// opens under its anchor when there is room, else above it.
Item {
    id: test
    readonly property bool busy: driver.busy

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function key(k, modifiers) {
        events.keyClick(k, modifiers ?? Qt.NoModifier, -1)
    }
    function type(text) {
        for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1)
    }
    function find(item, pred) {
        if (pred(item)) return item
        for (const child of item.children) {
            const found = find(child, pred)
            if (found) return found
        }
        return null
    }
    function cell(n) {
        return find(picker.contentItem, i => i.outside === false && i.date !== undefined && i.date.getDate() === n)
    }
    function button(text) {
        return find(picker.contentItem, i => i.clicked !== undefined && i.text === text)
    }
    function click(item) {
        events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
    }
    function focused() {
        return test.Window.activeFocusItem
    }
    TestEvent { id: events }

    property var log: []

    Button { id: sendLater; x: 40; y: 40; text: "Send later"; onClicked: picker.open() }
    Button { id: low; x: 40; y: 740; text: "Low" }

    DateTimePicker {
        id: picker
        anchor: sendLater
        now: new Date(2026, 10, 11, 9, 0)
        onAccepted: date => test.log.push("accepted " + date.getDate() + " " + date.getHours() + ":" + date.getMinutes())
        onRejected: test.log.push("rejected")
    }

    Component.onCompleted: sendLater.forceActiveFocus(Qt.TabFocusReason)

    StepDriver {
        id: driver
        timeout: 3000
        steps: [
            { what: "a click on Send later", until: () => sendLater.width > 0,
              then: () => test.click(sendLater) },
            { what: "the picker opens", until: () => picker.opened,
              then: () => {
                  check(picker.below && picker.y === sendLater.y + sendLater.height + 8, "under its anchor, 8 px away")
                  check(picker.width === 296, "296 px wide; got " + picker.width)
                  const grid = focused()
                  check(grid && grid.lead !== undefined, "the day grid has the focus")
                  check(picker.day.getDate() === 12 && picker.minutes === 480, "tomorrow at 08:00 is chosen; got " + picker.day + " " + picker.minutes + " focus " + focused())
                  check(find(picker.contentItem, i => i.text === "Sends Thursday, November 12 at 08:00.") !== null, "the line says what will happen")
                  check(!button("Previous month").enabled, "Previous month is disabled in this month")
                  test.key(Qt.Key_Right)
                  check(picker.focusDay.getDate() === 13, "Right moves the focused day")
                  test.key(Qt.Key_Left)
                  test.key(Qt.Key_Left)
                  test.key(Qt.Key_Left)
                  check(picker.focusDay.getDate() === 11, "Left stops at today: past days are skipped")
                  test.key(Qt.Key_Up)
                  check(picker.focusDay.getDate() === 11, "Up into the past does nothing")
                  test.key(Qt.Key_Down)
                  check(picker.focusDay.getDate() === 18, "Down goes a week on")
                  test.key(Qt.Key_PageDown)
                  check(picker.month.getMonth() === 11 && picker.focusDay.getDate() === 18, "Page Down: December, the same day number")
                  test.key(Qt.Key_PageUp)
                  test.key(Qt.Key_PageUp)
                  check(picker.month.getMonth() === 10, "Page Up stops at this month")
                  test.key(Qt.Key_End)
                  check(picker.focusDay.getDate() === 22, "End: the week's last day (the locale's week starts Monday)")
                  test.key(Qt.Key_Home)
                  check(picker.focusDay.getDate() === 16, "Home: the week's first day")
                  test.key(Qt.Key_Return)
                  check(picker.day.getDate() === 16 && picker.visible, "Enter in the grid chooses the day; it does not schedule")
                  test.click(test.cell(20))
                  check(picker.day.getDate() === 20, "a click chooses a day")
                  test.click(test.cell(10))
                  check(picker.day.getDate() === 20, "a click on a past day does nothing")
                  test.key(Qt.Key_Tab)
                  check(focused() && focused().inputMethodHints !== undefined && focused().text === "08:00", "Tab goes to the time field")
                  test.key(Qt.Key_A, Qt.ControlModifier)
                  test.type("2015")
                  check(picker.minutes === 20 * 60 + 15, "the field takes 2015 as 20:15")
                  test.key(Qt.Key_Up)
                  check(picker.minutes === 20 * 60 + 30 && focused().text === "20:30", "Up adds 15 minutes")
                  test.click(test.cell(11))
                  test.click(find(picker.contentItem, i => i.inputMethodHints !== undefined))
                  test.key(Qt.Key_A, Qt.ControlModifier)
                  test.type("7")
                  check(picker.error === "Pick a time later than now." && !button("Schedule").enabled, "a past time is an error and Schedule is disabled")
                  check(button("Schedule").tooltip === picker.error, "Schedule's tooltip gives the reason")
                  test.key(Qt.Key_Return)
                  check(picker.visible && test.log.length === 0, "Enter does not schedule a past time")
                  test.key(Qt.Key_A, Qt.ControlModifier)
                  test.type("10:00")
                  test.key(Qt.Key_Return)
              } },
            { what: "Enter in the time field schedules", until: () => !picker.visible,
              then: () => {
                  check(test.log.join() === "accepted 11 10:0", "accepted(today at 10:00); got " + test.log)
                  check(sendLater.activeFocus, "the focus is back on Send later")
                  picker.open()
              } },
            { what: "the picker opens again", until: () => picker.opened,
              then: () => test.key(Qt.Key_Escape) },
            { what: "Esc closes it", until: () => !picker.visible,
              then: () => {
                  check(test.log[1] === "rejected" && sendLater.activeFocus, "Esc rejects; the focus is back")
                  picker.open()
              } },
            { what: "it opens again", until: () => picker.opened,
              then: () => test.click(button("Cancel")) },
            { what: "Cancel closes it", until: () => !picker.visible,
              then: () => {
                  check(test.log[2] === "rejected", "Cancel rejects")
                  picker.open()
              } },
            { what: "it opens a last time", until: () => picker.opened,
              then: () => events.mouseClick(test, 900, 600, Qt.LeftButton, Qt.NoModifier, -1) },
            { what: "a click outside closes it", until: () => !picker.visible,
              then: () => {
                  check(test.log[3] === "rejected", "a click outside rejects")
                  picker.anchor = low
                  picker.open()
              } },
            { what: "it opens at a low anchor", until: () => picker.opened,
              then: () => {
                  check(!picker.below && picker.y + picker.height === low.y - 8, "above its anchor when there is no room under it")
                  picker.close()
              } },
            { what: "it closes", until: () => !picker.visible,
              then: () => {
                  picker.minimumDate = new Date(2026, 10, 20, 12)
                  picker.openAt(new Date(2026, 10, 23, 8, 0))
              } },
            { what: "a lower bound", until: () => picker.opened,
              then: () => {
                  check(!cell(19).enabled && cell(20).enabled, "days before the minimum are blocked")
                  check(!button("Previous month").enabled, "no month before the minimum")
                  for (let i = 0; i < 5; i++) test.key(Qt.Key_Left)
                  check(picker.focusDay.getDate() === 20, "Left stops at the minimum; got " + picker.focusDay)
                  picker.close()
              } },
        ]
    }
}
