import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

ColumnLayout {
    id: root
    required property date day
    property string preset: "none"
    property string frequency: "WEEKLY"
    property var weekdays: []
    property string ending: "never"
    property string monthly: "date"
    property date until: day
    // A last date the person chose stays; the default one moves with the start.
    property bool untilPicked: false
    // The days the event covers, for the overlap hint.
    property int eventDays: 1
    property alias intervalText: intervalInput.text
    property alias countText: countInput.text
    readonly property bool pickerVisible: endPicker.item?.visible ?? false
    readonly property int startDay: day.getDay() || 7
    readonly property int weekOfMonth: 1 + Math.floor((day.getDate()-1)/7)
    readonly property bool isLastWeekday: new Date(day.getFullYear(),day.getMonth(),day.getDate()+7).getMonth() !== day.getMonth()
    // The fewest days from one start of the series to the next.
    readonly property real gapDays: {
        if (!rule) return Infinity
        const every = rule.interval
        if (rule.frequency === "MONTHLY") return 28 * every
        if (rule.frequency === "YEARLY") return 365 * every
        if (rule.frequency !== "WEEKLY") return every
        const days = [...rule.weekdays].sort((a, b) => a - b)
        return days.slice(1).reduce((gap, d, i) => Math.min(gap, d - days[i]),
                                    7 * every - (days[days.length - 1] - days[0]))
    }
    readonly property bool overlaps: !error && eventDays > gapDays
    readonly property var rule: {
        if (preset === "none") return null
        const custom = preset === "custom"
        const f = custom ? frequency : (preset === "workdays" ? "WEEKLY" : preset)
        const result = {frequency: f, interval: custom ? Number(intervalText) : 1}
        if (f === "WEEKLY") result.weekdays = preset === "workdays" ? [1,2,3,4,5] : custom ? weekdays : [startDay]
        if (custom && f === "MONTHLY" && monthly !== "date") result.ordinal = monthly === "last" ? -1 : weekOfMonth
        if (custom && ending === "count") result.count = Number(countText)
        if (custom && ending === "until") result.until = Qt.formatDate(until, "yyyy-MM-dd")
        return result
    }
    readonly property string error: {
        if (preset === "workdays" && startDay > 5) return qsTr("Start on a weekday, or choose another repeat.")
        if (preset !== "custom") return ""
        if (!intervalInput.acceptableInput) return qsTr("Enter a repeat interval from 1 to 999.")
        if (ending === "count" && !countInput.acceptableInput) return qsTr("Choose 1 to 730 occurrences.")
        if (ending === "until" && Qt.formatDate(until,"yyyy-MM-dd") < Qt.formatDate(day,"yyyy-MM-dd"))
            return qsTr("End the series on or after its first date.")
        return ""
    }
    spacing: 0
    // The weekday the form chose itself, as the start's: a new start takes its place. A day the
    // person chose stays; then this is 0.
    property int autoDay: 0
    onStartDayChanged: {
        if (!weekdays.length) return
        const kept = weekdays.filter(d => d !== autoDay)
        autoDay = kept.includes(startDay) ? 0 : startDay
        weekdays = autoDay ? [...kept, startDay] : kept
    }
    onIsLastWeekdayChanged: if (!isLastWeekday && monthly === "last") monthly = "date"
    onDayChanged: if (!untilPicked) until = defaultUntil()
    function defaultUntil() {
        return new Date(day.getFullYear(),day.getMonth()+1,day.getDate(),12)
    }
    function reset() {
        preset = "none"; frequency = "WEEKLY"; weekdays = [startDay]; autoDay = startDay; monthly = "date"
        ending = "never"; intervalText = "1"; countText = "10"
        untilPicked = false; until = defaultUntil()
    }
    component NumberField: T.TextField {
        id: control
        required property int upper
        implicitWidth: 42
        implicitHeight: 28
        padding: 4
        horizontalAlignment: TextInput.AlignHCenter
        verticalAlignment: TextInput.AlignVCenter
        font: Theme.text.control.font
        color: Theme.fg
        selectByMouse: true
        inputMethodHints: Qt.ImhDigitsOnly
        validator: IntValidator { bottom: 1; top: control.upper; locale: "C" }
        background: Rectangle {
            radius: Theme.radiusSm
            color: Theme.surfaceRaised
            border.color: control.hovered ? Theme.lineStrong : Theme.line
            FocusRing { visible: control.activeFocus; radius: parent.radius }
        }
    }
    CalendarFormRow {
        id: presetRow
        Layout.fillWidth: true
        iconName: "refresh"
        Select {
            objectName: "calendarRepeatPreset"
            variant: "inline"
            label: qsTr("Repeat")
            listWidth: Math.min(250, root.width)
            value: root.preset
            options: [
                {value:"none", label:qsTr("Does not repeat")}, {value:"DAILY", label:qsTr("Daily")},
                {value:"WEEKLY", label:qsTr("Weekly")}, {value:"MONTHLY", label:qsTr("Monthly")},
                {value:"YEARLY", label:qsTr("Yearly")}
            ].concat(root.startDay < 6 ? [{value:"workdays", label:qsTr("Every weekday")}]:[])
             .concat([{value:"custom", label:qsTr("Custom…")}])
            onActivated: value => root.preset = value
        }
    }
    ColumnLayout {
        id: fields
        visible: root.preset === "custom"
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Layout.leftMargin: presetRow.contentOffset
        Layout.bottomMargin: 4
        spacing: 4

        Flow {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.preferredHeight: implicitHeight
            spacing: 6
            Label {
                height: intervalInput.height
                style: Theme.text.control
                verticalAlignment: Text.AlignVCenter
                text: qsTr("Every")
            }
            NumberField {
                id: intervalInput
                objectName: "repeatInterval"
                text: "1"
                upper: 999
                Accessible.name: qsTr("Repeat interval")
            }
            Select {
                objectName: "repeatFrequency"
                variant: "inline"
                label: qsTr("Frequency")
                value: root.frequency
                listWidth: Math.min(170, fields.width)
                readonly property bool singular: Number(root.intervalText) === 1
                options: [{value:"DAILY",label:singular ? qsTr("day") : qsTr("days")},
                    {value:"WEEKLY",label:singular ? qsTr("week") : qsTr("weeks")},
                    {value:"MONTHLY",label:singular ? qsTr("month") : qsTr("months")},
                    {value:"YEARLY",label:singular ? qsTr("year") : qsTr("years")}]
                onActivated: value => root.frequency = value
            }
        }
        Flow {
            visible: root.frequency === "WEEKLY"
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.preferredHeight: implicitHeight
            spacing: 3
            Repeater {
                model: 7
                Button {
                    required property int index
                    readonly property int dayNumber: (index + Format.locale.firstDayOfWeek - 1) % 7 + 1
                    readonly property bool chosen: root.weekdays.includes(dayNumber)
                    width: 28
                    height: 28
                    size: "sm"
                    variant: chosen ? "primary" : "ghost"
                    text: Format.locale.dayName(dayNumber % 7, Locale.NarrowFormat)
                    Accessible.name: Format.locale.dayName(dayNumber % 7,Locale.LongFormat)
                    Accessible.description: dayNumber === root.startDay ? qsTr("First occurrence") : ""
                    Accessible.checkable: true
                    Accessible.checked: chosen
                    onClicked: if (dayNumber !== root.startDay) {
                        root.weekdays = chosen ? root.weekdays.filter(d => d !== dayNumber) : [...root.weekdays,dayNumber]
                    }
                }
            }
        }
        Select {
            visible: root.frequency === "MONTHLY"
            variant: "inline"
            label: qsTr("Monthly pattern")
            value: root.monthly
            listWidth: Math.min(230, fields.width)
            readonly property string weekday: Format.locale.dayName(root.day.getDay(),Locale.LongFormat)
            options: [{value:"date",label:qsTr("On day %1").arg(root.day.getDate())},
                {value:"nth",label:[qsTr("First %1"),qsTr("Second %1"),qsTr("Third %1"),qsTr("Fourth %1"),qsTr("Fifth %1")][root.weekOfMonth-1].arg(weekday)}]
                .concat(root.isLastWeekday ? [{value:"last",label:qsTr("Last %1").arg(weekday)}] : [])
            onActivated: value => root.monthly = value
        }
        Flow {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.preferredHeight: implicitHeight
            spacing: 6
            Select {
                variant: "inline"
                label: qsTr("Series end")
                value: root.ending
                listWidth: Math.min(170, fields.width)
                options: [{value:"never",label:qsTr("Never ends")},{value:"count",label:qsTr("Ends after")},{value:"until",label:qsTr("Ends on")}]
                onActivated: value => root.ending = value
            }
            Row {
                visible: root.ending === "count"
                spacing: 6
                NumberField {
                    id: countInput
                    text: "10"
                    upper: 730
                    Accessible.name: qsTr("Number of occurrences")
                }
                Label {
                    height: countInput.height
                    style: Theme.text.control
                    verticalAlignment: Text.AlignVCenter
                    text: Number(countInput.text) === 1 ? qsTr("occurrence") : qsTr("occurrences")
                    color: Theme.fgMuted
                }
            }
            Button {
                id: untilButton
                objectName: "calendarRepeatUntil"
                visible: root.ending === "until"
                variant: "ghost"
                size: "sm"
                text: Format.locale.toString(root.until, "MMM d, yyyy")
                onClicked: { endPicker.active = true; endPicker.item.openAt(root.until) }
            }
        }
    }
    Label {
        visible: root.overlaps
        Layout.fillWidth: true; Layout.leftMargin: presetRow.contentOffset
        wrapMode: Text.WordWrap; style: Theme.text.caption; color: Theme.fgMuted
        text: qsTr("Repeats overlap: the event is longer than the repeat interval.")
    }
    Loader {
        id: endPicker; active: false; visible: active
        sourceComponent: DateTimePicker {
            anchor: untilButton; allowPast: true; dateOnly: true; showSendSummary: false
            label: qsTr("Last date"); confirmText:qsTr("Choose date")
            onAccepted: date => { root.until = date; root.untilPicked = true }
        }
    }
}
