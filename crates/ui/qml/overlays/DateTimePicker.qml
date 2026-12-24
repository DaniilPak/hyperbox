import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// Send later's "Pick a time": a month grid and a time field in a Popover (.hb-dtp, 296 px).
//     DateTimePicker { anchor: sendLater; onAccepted: date => composer.sendAt(date) }
// It opens on tomorrow at 08:00 with the focus in the grid. Arrows move the focused day (past days
// are skipped; at a month's edge they go into the next or previous one); Page Up and Page Down
// change the month and keep the day number; Home and End go to the week's first and last day;
// Space, Enter or a click choose the day. The time field takes "8", "830", "8:30", "20:15" (and
// "8:30 PM"); Up and Down add or take 15 minutes. A time that has passed is an error, and Schedule
// is disabled with the same reason. Schedule, or Enter outside the grid: `accepted(date)`. Cancel,
// Esc or a click outside: `rejected()`.
Popover {
    id: control

    // Now, for the past days and the error; a test sets it.
    property date now: new Date()
    property bool allowPast: false
    property bool dateOnly: false
    // No day before this one can be chosen; unset: no bound.
    property date minimumDate: new Date(NaN)
    property string confirmText: qsTr("Schedule")
    property bool showSendSummary: true
    property string clockFormat: dateLocale.timeFormat(Locale.ShortFormat)
    property date initialInstant: new Date(NaN)
    // The chosen day (midnight) and the time in minutes after midnight (-1: not a time).
    property date day
    property int minutes: 8 * 60
    // The first day of the month that shows, and the day with the keyboard.
    property date month
    property date focusDay

    readonly property var dateLocale: Format.locale
    readonly property date when: {
        if (dateOnly) return new Date(day.getFullYear(), day.getMonth(), day.getDate(), 12)
        // Preserve a repeated local hour and sub-minute precision when that boundary is unchanged.
        if (sameDay(day, initialInstant) && minutes === initialInstant.getHours() * 60 + initialInstant.getMinutes())
            return initialInstant
        return new Date(day.getFullYear(), day.getMonth(), day.getDate(), Math.floor(minutes / 60), minutes % 60)
    }
    readonly property string error: !dateOnly && minutes < 0 ? qsTr("Enter a time, as 8:30.")
        : !dateOnly && (when.getHours() * 60 + when.getMinutes() !== minutes || !sameDay(when, day)) ? qsTr("This time does not exist on the selected day.")
        : !allowPast && when <= now ? qsTr("Pick a time later than now.") : ""
    readonly property date today: dayOf(now.getFullYear(), now.getMonth(), now.getDate())
    // The first day that can be chosen; invalid when every day can.
    readonly property date earliest: {
        const min = isNaN(minimumDate.getTime()) ? null
            : dayOf(minimumDate.getFullYear(), minimumDate.getMonth(), minimumDate.getDate())
        if (!allowPast && !(min > today)) return today
        return min ?? new Date(NaN)
    }

    function dayOf(y, m, d) { return new Date(y, m, d) }
    function sameDay(a, b) {
        return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate()
    }
    function timeText(mins) {
        return dateLocale.toString(new Date(2000, 0, 1, Math.floor(mins / 60), mins % 60), clockFormat)
    }
    // "8", "830", "8:30", "20:15", "8:30 PM": minutes after midnight, or -1.
    function parseTime(text) {
        const local = Date.fromLocaleTimeString(dateLocale, text.trim(), clockFormat)
        if (!isNaN(local.getTime())) return local.getHours() * 60 + local.getMinutes()
        const m = text.trim().toLowerCase().match(/^(\d{1,2})(?::?(\d{2}))?\s*([ap])?\.?m?\.?$/)
        if (!m) return -1
        let h = Number(m[1])
        const min = Number(m[2] ?? 0)
        if (m[3]) {
            if (h < 1 || h > 12) return -1
            h = h % 12 + (m[3] === "p" ? 12 : 0)
        }
        return h < 24 && min < 60 ? h * 60 + min : -1
    }
    function showMonth(date) {
        month = dayOf(date.getFullYear(), date.getMonth(), 1)
    }
    // Focus `date`, if it can be chosen, and show its month.
    function focusOn(date) {
        if (date < earliest) return false
        focusDay = date
        showMonth(date)
        return true
    }
    // Arrows: the next day by `step` days that can be chosen.
    function moveDays(step) {
        let d = focusDay
        for (let i = 0; i < 366; i++) {
            d = dayOf(d.getFullYear(), d.getMonth(), d.getDate() + step)
            if (focusOn(d)) return
            if (step < 0) return
        }
    }
    // Page Up, Page Down and the month buttons: the same day number, or the month's last day.
    function moveMonths(step) {
        const target = dayOf(month.getFullYear(), month.getMonth() + step, 1)
        if (target < dayOf(earliest.getFullYear(), earliest.getMonth(), 1)) return
        const last = dayOf(target.getFullYear(), target.getMonth() + 1, 0).getDate()
        const d = dayOf(target.getFullYear(), target.getMonth(), Math.min(focusDay.getDate(), last))
        focusDay = d < earliest ? earliest : d
        showMonth(target)
    }
    function schedule() {
        if (error === "") accept(when)
    }

    function setTime(mins) {
        minutes = mins
        timeField.text = timeText(mins)
    }
    // The first open: tomorrow at 08:00. Later opens keep the last choice.
    property bool started: false
    function openAt(instant) {
        started = true
        initialInstant = new Date(instant.getTime())
        day = dayOf(instant.getFullYear(), instant.getMonth(), instant.getDate())
        focusDay = day
        showMonth(day)
        setTime(instant.getHours() * 60 + instant.getMinutes())
        open()
    }
    onAboutToShow: {
        grid.keyed = false
        if (started) return
        started = true
        const tomorrow = dayOf(now.getFullYear(), now.getMonth(), now.getDate() + 1)
        day = tomorrow
        focusDay = tomorrow
        setTime(8 * 60)
        showMonth(tomorrow)
    }

    label: qsTr("Pick a time")
    initialFocus: grid
    submit: () => control.schedule()
    // .hb-dtp: 296 px; its body: padding 12px 12px 14px, gap 10px; its footer padding 10px 12px.
    cardWidth: 296
    bodySpacing: 10
    bodyPadding: [12, 12, 14, 12]
    footPadding: [10, 12]

    // .hb-dtp__head: the month, then Previous and Next month on the right.
    RowLayout {
        Layout.fillWidth: true
        Layout.leftMargin: 6
        spacing: 2
        Label {
            Layout.fillWidth: true
            style: Theme.text.label
            font.weight: 600
            text: control.dateLocale.standaloneMonthName(control.month.getMonth(), Locale.LongFormat) + " " + control.month.getFullYear()
            Accessible.role: Accessible.StaticText
            Accessible.name: text
        }
        IconButton {
            size: "sm"
            onCard: true
            icon.name: "chevron-left"
            text: qsTr("Previous month")
            kbd: "Page Up"
            enabled: !(control.earliest >= control.month)
            onClicked: control.moveMonths(-1)
        }
        IconButton {
            size: "sm"
            onCard: true
            icon.name: "chevron-right"
            text: qsTr("Next month")
            kbd: "Page Down"
            onClicked: control.moveMonths(1)
        }
    }

    // .hb-dtp__grid: the weekday names, then six weeks of 32 px days, gap 2px. One tab stop.
    T.Control {
        id: grid
        Layout.fillWidth: true
        implicitWidth: Math.round(Math.max(implicitBackgroundWidth + leftInset + rightInset, implicitContentWidth + leftPadding + rightPadding))
        implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
        padding: 0
        focusPolicy: Qt.StrongFocus
        Accessible.role: Accessible.Table
        Accessible.name: control.dateLocale.standaloneMonthName(control.month.getMonth(), Locale.LongFormat)

        // The first cell: the week starts on the locale's first day.
        readonly property int lead: (control.month.getDay() - control.dateLocale.firstDayOfWeek + 7) % 7
        // As :focus-visible: the picker gives the grid its focus on open (no visualFocus), so the
        // focused day shows its ring from the first key in the grid.
        property bool keyed: false
        readonly property bool showFocus: visualFocus || keyed && activeFocus

        Keys.onPressed: event => {
            const week = (control.focusDay.getDay() - control.dateLocale.firstDayOfWeek + 7) % 7
            switch (event.key) {
            case Qt.Key_Left: control.moveDays(-1); break
            case Qt.Key_Right: control.moveDays(1); break
            case Qt.Key_Up: control.moveDays(-7); break
            case Qt.Key_Down: control.moveDays(7); break
            case Qt.Key_Home: control.focusOn(control.dayOf(control.focusDay.getFullYear(), control.focusDay.getMonth(), control.focusDay.getDate() - week)) || control.focusOn(control.earliest); break
            case Qt.Key_End: control.focusOn(control.dayOf(control.focusDay.getFullYear(), control.focusDay.getMonth(), control.focusDay.getDate() + 6 - week)); break
            case Qt.Key_PageUp: control.moveMonths(-1); break
            case Qt.Key_PageDown: control.moveMonths(1); break
            case Qt.Key_Space:
            case Qt.Key_Return:
            case Qt.Key_Enter: control.day = control.focusDay; break
            default: return
            }
            keyed = true
            event.accepted = true
        }

        contentItem: GridLayout {
            columns: 7
            rowSpacing: 2
            columnSpacing: 2

            Repeater {
                model: 7
                Label {
                    required property int index
                    Layout.fillWidth: true
                    Layout.preferredWidth: 1
                    Layout.preferredHeight: 24
                    horizontalAlignment: Text.AlignHCenter
                    verticalAlignment: Text.AlignVCenter
                    style: Theme.text.labelSm
                    color: Theme.fgSubtle
                    // Two letters, as the design ("Mo"); the full name for screen readers.
                    readonly property int weekday: (control.dateLocale.firstDayOfWeek + index) % 7
                    text: control.dateLocale.standaloneDayName(weekday, Locale.ShortFormat).slice(0, 2)
                    Accessible.name: control.dateLocale.standaloneDayName(weekday, Locale.LongFormat)
                }
            }
            Repeater {
                model: 42
                delegate: T.AbstractButton {
                    id: cell
                    required property int index
                    readonly property date date: control.dayOf(control.month.getFullYear(), control.month.getMonth(), index - grid.lead + 1)
                    readonly property bool outside: date.getMonth() !== control.month.getMonth()
                    readonly property bool past: date < control.earliest
                    readonly property bool isToday: control.sameDay(date, control.today)
                    readonly property bool chosen: control.sameDay(date, control.day)
                    readonly property bool focused: control.sameDay(date, control.focusDay)

                    Layout.fillWidth: true
                    Layout.preferredWidth: 1
                    implicitHeight: 32
                    enabled: !outside && !past
                    opacity: outside ? 0 : 1
                    hoverEnabled: true
                    focusPolicy: Qt.NoFocus
                    Accessible.role: Accessible.Cell
                    Accessible.name: control.dateLocale.toString(date, "dddd, MMMM d, yyyy")
                    Accessible.selected: chosen

                    onClicked: {
                        control.focusDay = date
                        control.day = date
                        grid.forceActiveFocus(Qt.MouseFocusReason)
                    }

                    contentItem: Label {
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                        style: Theme.text.control
                        font.weight: cell.chosen || cell.isToday ? 600 : 400
                        color: cell.chosen ? Theme.fgOnPrimary : cell.past ? Theme.fgDisabled : Theme.fg
                        text: cell.date.getDate()
                    }

                    // .hb-day: radius-md; hover raised-hover; pressed raised-selected; today a 1 px
                    // control-off ring; chosen primary (hover primary-hover).
                    background: Rectangle {
                        radius: Theme.radiusMd
                        color: cell.chosen ? (cell.hovered ? Theme.primaryHover : Theme.primary)
                             : !cell.enabled ? "transparent"
                             : cell.down ? Theme.surfaceRaisedSelected
                             : cell.hovered ? Theme.surfaceRaisedHover : "transparent"
                        StateFade on color { instant: () => cell.hovered || cell.down }
                        border.width: cell.isToday && !cell.chosen ? 1 : 0
                        border.color: Theme.controlOff

                        FocusRing {
                            visible: cell.focused && grid.showFocus
                            radius: Theme.radiusMd
                        }
                    }
                }
            }
        }
    }

    // .hb-dtp__time: a line on top, then "Time" and an 88 × 32 px field, gap 12px.
    Rectangle {
        visible: !control.dateOnly
        Layout.fillWidth: true
        implicitHeight: 1
        color: Theme.line
    }
    RowLayout {
        visible: !control.dateOnly
        Layout.leftMargin: 6
        Layout.topMargin: 2
        spacing: 12
        Label {
            style: Theme.text.label
            text: qsTr("Time")
            TapHandler { onTapped: timeField.forceActiveFocus(Qt.MouseFocusReason) }
        }
        T.TextField {
            id: timeField
            implicitWidth: 88
            implicitHeight: 32
            leftPadding: 11
            rightPadding: 11
            verticalAlignment: TextInput.AlignVCenter
            font.family: Theme.fontSans
            font.pixelSize: Theme.px(13)
            font.features: { "tnum": 1 }
            color: Theme.fg
            selectionColor: Theme.accentSoft
            selectedTextColor: Theme.accentOnSoft
            renderType: Text.NativeRendering
            inputMethodHints: Qt.ImhPreferNumbers
            Accessible.role: Accessible.EditableText
            Accessible.name: qsTr("Time")
            Accessible.description: control.error !== "" ? control.error : summary.text

            onTextEdited: control.minutes = control.parseTime(text)
            // Up and Down: plus or minus 15 minutes, within the day.
            Keys.onUpPressed: step(15)
            Keys.onDownPressed: step(-15)
            function step(by) {
                const base = control.minutes < 0 ? 8 * 60 : control.minutes
                control.minutes = Math.max(0, Math.min(24 * 60 - 15, Math.round((base + by) / 15) * 15))
                control.setTime(control.minutes)
            }

            background: Rectangle {
                radius: Theme.radiusMd
                color: "transparent"
                border.width: 1
                border.color: control.error !== "" ? Theme.danger
                    : timeField.activeFocus ? Theme.accentSolid
                    : timeField.hovered ? Theme.controlHover : Theme.lineStrong
                StateFade on border.color { instant: () => timeField.hovered || timeField.activeFocus }
                Rings {
                    visible: timeField.activeFocus
                    rings: control.error !== "" ? Theme.shadow.focus.rings : [{ width: 3, color: Theme.accentSoft }]
                    radius: Theme.radiusMd
                }
            }
        }
    }
    // .hb-dtp__summary: 12px/16px fg-muted (danger for an error), margin-top −2px.
    Label {
        id: summary
        visible: control.error.length > 0 || control.showSendSummary
        Layout.fillWidth: true
        Layout.leftMargin: 6
        Layout.rightMargin: 6
        Layout.topMargin: -2
        style: Theme.text.caption
        color: control.error !== "" ? Theme.danger : Theme.fgMuted
        wrapMode: Text.WordWrap
        text: control.error !== "" ? control.error
            : qsTr("Sends %1 at %2.").arg(control.dateLocale.toString(control.day, "dddd, MMMM d")).arg(control.timeText(control.minutes))
        Accessible.role: control.error !== "" ? Accessible.AlertMessage : Accessible.StaticText
    }

    footer: [
        Button {
            variant: "ghost"
            onCard: true
            text: qsTr("Cancel")
            kbd: "Esc"
            onClicked: control.reject()
        },
        Button {
            variant: "primary"
            onCard: true
            text: control.confirmText
            kbd: "Enter"
            enabled: control.error === ""
            tooltip: control.error
            onClicked: control.schedule()
        }
    ]
}
