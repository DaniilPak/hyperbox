import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. Forward on the demo HTML receipt, with real clicks and
// keys, carries its PDF as a file chip once the original's files arrive. Delete on the chip removes
// it, and the saved draft no longer has it. Reply carries no files. The demo mail has no `cid:`
// images, so no chip may be an inline image and the box holds none. Mail stays in the demo source.
Item {
    id: test
    readonly property bool busy: driver.busy

    readonly property var compose: shell.compose
    readonly property var reply: compose.replyEditor
    readonly property var files: compose.replyState?.attachments ?? []
    property var originals: null
    property var opened: null

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    TestEvent { id: events }
    function click(item) {
        events.mouseClick(item, item.width / 2, item.height / 2, Qt.LeftButton, Qt.NoModifier, -1)
    }
    function type(text) {
        for (const c of text) events.keyClickChar(c, Qt.NoModifier, -1)
    }
    function find(item, match) {
        for (const c of item.children) {
            if (match(c)) return c
            const found = find(c, match)
            if (found) return found
        }
        return null
    }
    function receiptRow() {
        for (let i = 0; i < shell.threads.threadCount; i++)
            if (shell.threads.data(shell.threads.index(i, 0), 0x0102) === "Your receipt from Flyrail") return i
        return -1
    }
    function button(root, label) {
        return find(root, i => i.visible && i.text === label && i.clicked !== undefined)
    }
    function replyBar() { return find(shell, i => i.forwardClicked !== undefined && i.name !== undefined) }
    // Scrolls to the reply bar, in the same step as the click: once the mail is laid out, the bar is
    // below the window's edge, and a click there reaches nothing.
    function forwardInView() {
        const item = button(replyBar(), "Forward")
        if (!item) return false
        shell.messageStack.revealItem(replyBar())
        const y = item.mapToItem(shell, 0, 0).y
        return y >= 0 && y + item.height <= shell.height
    }

    Connections {
        target: Composer
        function onOriginalFiles(message, json, error) { test.originals = JSON.parse(json) }
        function onDraftOpened(json) { test.opened = JSON.parse(json) }
    }

    Item {
        width: 1280
        height: 800
        AppShell { id: shell; anchors.fill: parent }
    }

    StepDriver {
        id: driver
        steps: [
            { what: "the demo receipt is listed", until: () => receiptRow() >= 0,
              then: () => shell.listPane.currentIndex = receiptRow() },
            { what: "the receipt opens with its Forward button", until: () => shell.thread?.subject === "Your receipt from Flyrail" && forwardInView(),
              then: () => click(button(replyBar(), "Forward")) },
            { what: "Forward opens and the original's files arrive", until: () => compose.replying && reply.mode === "forward" && test.originals !== null && test.files.length > 0,
              then: () => {
                  const pdf = test.files.find(f => f.name === "receipt-2318-4471.pdf")
                  check(pdf && pdf.forwarded, "the PDF is a forwarded chip, got " + JSON.stringify(test.files))
                  // No recipient and no text yet: the downloaded files are ready, not "Adding…".
                  check(test.files.every(f => f.state === "ready"), "the chips are ready at once, got " + JSON.stringify(test.files))
                  check(!find(reply, i => i.visible && (i.text === "Adding…" || i.text === "Adding files…")), "no Adding status shows")
                  check(compose.fileStatus(compose.replyState) === "", "the footer has no file status, got " + compose.fileStatus(compose.replyState))
                  check(test.files.every(f => !f.contentId), "no chip is an inline image")
                  check((compose.replyState.inlineFiles ?? []).length === test.originals.filter(f => f.contentId).length, "inline images stay out of the chips")
                  check(reply.attachmentChipAt(0)?.visible, "the chip shows in the tray")
                  // No recipient yet: Send is off, also for Ctrl Enter.
                  check(!reply.canSend && !button(reply, "Send").enabled, "Send is disabled with no recipient")
                  // A forward starts in To; typed text there turns Send on.
                  type("lina@example.com")
              } },
            { what: "an address typed in To enables Send", until: () => reply.canSend && button(reply, "Send").enabled,
              then: () => {
                  // The text goes in the body.
                  reply.editor.forceActiveFocus()
                  type("FYI")
              } },
            { what: "the forward with its file is saved", until: () => reply.editor.content().text === "FYI" && test.files.every(f => f.state === "ready") && JSON.parse(Composer.draftsJson).some(d => d.id === compose.replyState.draftId),
              then: () => {
                  reply.attachmentChipAt(0).forceActiveFocus()
                  events.keyClick(Qt.Key_Delete, Qt.NoModifier, -1)
              } },
            { what: "Delete removes the chip", until: () => test.files.length === 0,
              then: () => test.saveAndOpen() },
            { what: "the saved draft has no file", until: () => test.opened !== null,
              then: () => {
                  check((test.opened.attachments ?? []).length === 0, "the draft lost the PDF, got " + JSON.stringify(test.opened.attachments))
                  click(button(reply, "Reply"))
              } },
            { what: "Reply mode carries no files", until: () => reply.mode === "reply",
              then: () => check(test.files.length === 0, "a reply has no forwarded files, got " + JSON.stringify(test.files)) },
        ]
    }
    function saveAndOpen() {
        compose.flushDrafts(false)
        Composer.flushDrafts()
        Composer.openDraft(compose.replyState.draftId)
    }
}
