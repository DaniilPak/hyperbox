import QtQuick
import Hyperbox
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. Discard on a draft card opens that draft out of sight and
// discards it, whatever the person does before it arrives: another draft that opens first opens on
// screen, and a new message does not bring the discarded one back. The demo has no server draft, so
// the test gives the composer's answers for one (Composer.draftOpened), with real saved drafts. A
// second press asks for nothing more: its answer would open the discarded draft.
Item {
    id: test
    readonly property bool busy: driver.busy
    width: 1280
    height: 800

    readonly property var compose: shell.compose
    readonly property var sheet: compose.sheet
    readonly property var drafts: JSON.parse(Composer.draftsJson || "[]")
    // The drafts by their text: { id, json }, `json` as the composer gives an opened draft.
    property var made: ({})
    property string asked: ""
    property string answer: ""
    property string other: ""

    Connections {
        target: Composer
        function onDraftOpened(json) { test.answer = json }
    }
    AppShell { id: shell; anchors.fill: parent }

    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }
    function saved(id) { return drafts.some(d => d.id === id) }
    function body() { return sheet.bodyEditor.content().text }

    // Writes a message, closes it with its draft kept, and reads the draft as it opens.
    function make(text) {
        return [
            { what: "write " + text, then: () => compose.newMessage() },
            { what: text + " opens", until: () => sheet.opened, then: () => {
                sheet.bodyEditor.insert(0, text)
                test.asked = compose.sheetState.draftId
                sheet.close()
            } },
            { what: text + " is saved", until: () => !sheet.visible && test.saved(test.asked), then: () => {
                test.answer = ""
                compose.resumeDraft(test.asked)
            } },
            { what: text + " opens again", until: () => sheet.opened && test.answer !== "", then: () => {
                test.made[text] = { id: test.asked, json: test.answer }
                sheet.close()
            } },
            { what: text + " is closed", until: () => !sheet.visible },
        ]
    }

    StepDriver {
        id: driver
        timeout: 4000
        steps: [
            { what: "the shell loads", until: () => shell.nav.accounts.length > 0 },
            ...make("on the server"), ...make("the other one"), ...make("a third"),
            { what: "Discard on a server draft, then another draft opens first", then: () => {
                compose.discardDraftMessage({ id: 999999, draft: true, draft_key: "" })
                compose.discardDraftMessage({ id: 999999, draft: true, draft_key: "" })
                Composer.draftOpened(test.made["the other one"].json, test.made["the other one"].id)
                Composer.draftOpened(test.made["on the server"].json, "999999")
            } },
            { what: "the server draft is discarded", until: () => sheet.opened && !test.saved(test.made["on the server"].id), then: () => {
                check(compose.sheetState?.draftId === test.made["the other one"].id && test.body() === "the other one", "the other draft is on screen, got " + test.body())
                check(test.saved(test.made["the other one"].id), "the other draft is kept")
                sheet.close()
            } },
            { what: "Discard on a saved draft, then a new message", until: () => !sheet.visible, then: () => {
                compose.discardDraftMessage({ id: 7, draft: true, draft_key: test.made["a third"].id })
                compose.discardDraftMessage({ id: 7, draft: true, draft_key: test.made["a third"].id })
                compose.newMessage()
            } },
            { what: "the draft is discarded and the new message is on screen", until: () => sheet.opened && !test.saved(test.made["a third"].id), then: () => {
                check(test.body() === "", "the new message is empty, got " + test.body())
                check(compose.sheetState?.draftId !== test.made["a third"].id, "the discarded draft does not open")
                check(test.saved(test.made["the other one"].id), "the other draft is still kept")
                sheet.close()
            } },
            { what: "closed", until: () => !sheet.visible },
            // A toast that waited for the last one shows when that one closes.
            { what: "no toast is left", until: () => {
                if (compose.toast.opened) compose.toast.close()
                return !compose.toast.visible && compose.waitingToast === null
            } },
        ]
    }
}
