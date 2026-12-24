import QtQuick
import QtTest
import QtQuick.Templates as T
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// The one command palette: the ranking of the sources, and each context that gives it actions
// (the window and Settings with a fake window, Calendar with a fake week). Mail's thread and
// selection are in tst_ReaderMenus.
Item {
    id: test
    readonly property bool busy: driver.busy
    readonly property var box: center.commandPalette
    property var ran: []
    TestEvent { id: input }

    CommandCenter { id: center }
    // A focus outside the calendar's events.
    Item { id: elsewhere }

    // Ranking: three fake sources out of order, one of them off.
    CommandSource {
        id: appSource
        rank: 2
        groups: () => [{title: "App", items: [{id: "settings", label: "Settings", kbd: "Ctrl ,", run: () => test.ran.push("app settings")},
                                              {id: "newEvent", label: "New event", run: () => test.ran.push("app new event")}]}]
    }
    CommandSource {
        id: focusSource
        rank: 0
        prefix: "2 selected"
        groups: () => [{title: "Actions", items: [{id: "archive", label: "Archive", kbd: "E", run: () => test.ran.push("archive")}]}]
    }
    CommandSource {
        id: pageSource
        rank: 1
        placeholder: "Type a page command"
        groups: () => [{title: "Page", items: [{id: "newEvent", label: "New event here", kbd: "N", run: () => test.ran.push("page new event")}]}]
    }
    CommandSource {
        id: offSource
        active: false
        rank: 0
        groups: () => [{title: "Off", items: [{id: "off", label: "Off"}]}]
    }

    // The window and its Settings page, faked.
    QtObject {
        id: host
        property bool settingsOpen: true
        property bool calendarOpen: false
        property var calls: []
        function composeFromLaunch() { calls.push("compose") }
        function openCalendarAt(key, date, create) { calls.push("calendar " + create) }
        function showWorkspace(calendar) { calls.push(calendar ? "calendar" : "mail") }
        function showSettings() { calls.push("settings") }
        function openBookingAt(view) { calls.push("booking " + view) }
        function openSettingsSection(name) { calls.push("section " + name) }
    }
    QtObject { id: appearance; property string mode: "dark" }
    QtObject {
        id: updates
        property string status: "unsupported"
        property string menuAction: ""
        property string newVersion: ""
        function restart() {}
        function aboutRequested(focus) {}
    }
    Item {
        id: settingsView
        readonly property QtObject pages: QtObject {
            readonly property var sections: ["Appearance", "Accounts", "About"]
            property string section: "Accounts"
            readonly property bool busy: false
        }
    }
    GlobalCommands { id: globals; host: host; appearance: appearance; updates: updates; settings: settingsView }

    // Calendar with a fake week: an event that the person was invited to.
    CalendarWeekPage { id: page; anchors.fill: parent; weekModel: week; demoMode: true }
    QtObject {
        id: week
        property string initialDate: "2026-11-12"
        property string weekJson: "{}"
        property string error: ""
        property bool onlineMode: false
        property int serial: 0
        signal calendarStatus(string key, string state, string message)
        signal openConsent(string url)
        signal refreshFinished(string key, string start, string state, string message, real retryAfterSeconds)
        signal eventCreated(string requestId, string error, bool uncertain)
        signal writeConsentChanged(string requestId, bool waiting)
        function newEventId() { return "palette-" + ++serial }
        function loadWeek(start, scope, hidden) {
            weekJson = JSON.stringify({startDate: start, accounts: [{key: "a:1", name: "Work", tone: 1, calendars: [{key: "c:1", name: "Team", shade: 1, writable: true, primary: true}]}],
                events: [{key: "e:1", accountId: 1, calendarKey: "c:1", account: "Work", calendar: "Team", title: "Design review",
                          column: 0, columns: 1, tone: 1, shade: 1, day: 2, span: 1, startMinute: 600, endMinute: 660,
                          startMs: Date.UTC(2026, 10, 11, 10), endMs: Date.UTC(2026, 10, 11, 11), allDay: false,
                          startDate: "2026-11-11", endDate: "2026-11-11", etag: "rev-1", guests: [], response: "yes",
                          recurringInstance: false, pending: false, webUrl: "", joinUrl: "https://zoom.us/j/123", meetingProvider: "Zoom",
                          canRemove: true, canRespond: true, editable: false, cancelled: false}]})
        }
        function actOnEvent(key, etag, verb, scope, id) {}
    }

    function find(item, predicate) {
        if (!item) return null
        if (predicate(item)) return item
        for (const child of item.children) {
            const found = find(child, predicate)
            if (found) return found
        }
        return null
    }
    // A failed check stops the test: the driver prints the step.
    function check(ok, label) { if (!ok) throw new Error(label) }
    function titles() { return box.groups.map(g => g.title).join(",") }
    function labels(title) { return box.groups.find(g => g.title === title)?.items.map(i => i.label) ?? [] }
    function item(label) { return box.items.find(i => i.label === label) }
    // The row on screen, with its key caps.
    function row(label) { return find(box.contentItem, c => c.visible && c.query !== undefined && c.text === label) }
    function caps(label) { return find(row(label), c => c.visible && c.keys !== undefined)?.keys ?? "" }
    function type(text) { for (const c of text) input.keyClickChar(c, Qt.NoModifier, -1) }
    function key(code, modifiers = Qt.NoModifier) { input.keyClick(code, modifiers, -1) }
    // The palette's key. On macOS the menu bar's Command Palette item takes its first key and opens
    // it as Main.openPalette does; a synthetic key never reaches the system's menu.
    function paletteKey() {
        if (!Platform.nativeMenuBar) key(Qt.Key_K, Qt.ControlModifier)
        else if (center.keysEnabled && !center.commandPalette.visible) center.open()
    }
    function eventBlock() { return find(page, i => i.visible && i.clicked !== undefined && i.occurrence?.key === "e:1") }

    StepDriver {
        id: driver
        interval: 40
        steps: [
            { what: "the ranked palette opens", then: () => {
                center.sources = [appSource, offSource, pageSource, focusSource]
                center.open()
            } },
            { what: "focus, page, then app; each id once", until: () => box.opened, then: () => {
                check(titles() === "Actions,Page,App", "groups in rank order, got " + titles())
                check(labels("App").join() === "Settings", "the page's New event replaces the app's, got " + labels("App"))
                check(box.prefix === "2 selected" && box.placeholder === "Type a page command", "prefix and placeholder from the sources")
                check(box.activeIndex === 0 && box.items[0].label === "Archive", "the focus's first action is active")
                check(caps("Archive") === "E" && caps("New event here") === "N" && caps("Settings") === "Ctrl ,", "rows show their shortcuts")
                type("new")
            } },
            { what: "a query keeps the page's item only", until: () => box.query === "new", then: () => {
                check(titles() === "Page", "a query filters each group, got " + titles())
                key(Qt.Key_Return)
            } },
            { what: "Enter runs the page's action", until: () => !box.visible && test.ran.length === 1, then: () => {
                check(test.ran[0] === "page new event", "ran " + test.ran)
                host.settingsOpen = false
                center.sources = globals.sources
                center.open()
            } },
            // With Settings closed, the app lists the sections last, and each answers to its summary.
            { what: "the mail: the app's groups, then the Settings sections", until: () => box.opened, then: () => {
                check(titles() === "Workspace,Appearance,Settings" || titles() === "Workspace,Appearance,Booking,Settings", "the sections come last, got " + titles())
                const names = labels("Settings")
                check(names.length === 11 && names[0] === "General" && names[1] === "Appearance" && names[2] === "Keyboard" && names[4] === "Import and export" && names[10] === "About", "every section in order, got " + names)
                type("theme")
            } },
            { what: "theme finds Appearance", until: () => box.query === "theme", then: () => {
                check(titles() === "Settings" && labels("Settings").join() === "Appearance", "the section whose summary says theme, got " + titles() + ": " + labels("Settings"))
                key(Qt.Key_Return)
            } },
            { what: "Enter opens the section", until: () => !box.visible && host.calls.includes("section Appearance"), then: () => {
                host.settingsOpen = true
                center.open()
            } },
            { what: "Settings: its sections, then the app", until: () => box.opened, then: () => {
                check(titles() === "Settings,Workspace,Appearance" || titles() === "Settings,Workspace,Appearance,Booking", "Settings groups, got " + titles())
                check(item("Accounts").current && !item("About").current, "the open section has the check")
                check(item("Settings").current && !item("Go to Mail").current, "the page on show is checked in Workspace")
                check(!item("Keyboard shortcuts"), "Settings has no shortcuts sheet")
                check(caps("Go to Mail") === "G M" && caps("Go to Calendar") === "G C" && caps("Compose") === "", "global shortcuts; C works only in Mail")
                check(item("Mode: Dark").current && !item("Mode: Light").current, "the mode on show has the check")
                type("light")
            } },
            { what: "Mode: Light", until: () => labels("Appearance").join() === "Mode: Light", then: () => key(Qt.Key_Return) },
            { what: "the palette changes the mode", until: () => !box.visible && appearance.mode === "light", then: () => {
                host.settingsOpen = false
                host.calendarOpen = true
                globals.calendarPage = page
                center.sources = globals.sources.concat(page.commandSources)
                center.keysEnabled = Qt.binding(() => page.paletteKeys)
            } },
            { what: "Calendar: the focused event", until: () => !!eventBlock() && page.paletteKeys, then: () => {
                eventBlock().forceActiveFocus(Qt.TabFocusReason)
                paletteKey()
            } },
            { what: "the event's actions, then Calendar, then the app", until: () => box.opened, then: () => {
                check(titles().startsWith("Event,Calendar,Workspace,Appearance"), "Calendar groups, got " + titles())
                check(labels("Event").join() === "Open event,Join Zoom,Copy meeting link,Accept,Maybe,Decline,Remove from my calendar", "event actions, got " + labels("Event"))
                check(box.groups[0].items.every(i => i.hint === "Design review"), "each event action names the event")
                check(item("Accept").current, "the answer given has the check")
                check(labels("Calendar").includes("New event") && labels("Workspace").indexOf("New event") < 0, "Calendar's New event replaces the app's")
                check(caps("New event") === "N" && caps("Week view") === "" && item("Week view").current && caps("Day view") === "D", "calendar shortcuts")
                check(item("Go to Calendar").current && caps("Compose") === "", "Calendar is the page on show")
                check(caps("Keyboard shortcuts") === "?" && box.placeholder === "Type a command" && box.shortcutLink, "Calendar's shortcuts sheet")
                type("day view")
                key(Qt.Key_Return)
            } },
            { what: "the palette changes the view", until: () => !box.visible && page.viewMode === "day", then: () => {
                center.keysEnabled = false
                elsewhere.forceActiveFocus()
                center.open()
            } },
            { what: "no focused event: no Event group", until: () => box.opened, then: () => {
                check(titles().startsWith("Calendar,Workspace"), "without a focused event, got " + titles())
                box.close()
            } },
            { what: "the palette closes", until: () => !box.visible }
        ]
    }
}
