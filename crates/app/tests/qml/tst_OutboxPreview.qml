import QtQuick
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. What the bridge tells QML about a send, with the demo engine:
// the ack carries when the message leaves (its own undo window), its row carries the send's
// facts, a hold is read again with the held time (a hold sends no event), and a message that
// leaves the Outbox is in outboxDoneJson before its row goes. The reader shows the person's own
// message under its pending id and makes its page and its text, never in its thread JSON, also a
// page asked for before the preview came; a forgotten preview has neither. A reply to the pending
// message, its quote and the quote of a selection in it answer the person's message; once it is
// gone or taken back, a send answers its fallback, or is refused. ThreadReader.hold keeps a new
// read of the shown thread until it ends, and never past its cap. A message with a file that left
// before its copy synced: a reply to it needs no file and says nothing, a forward says when its
// files can come.
Item {
    id: test
    width: 1280
    height: 800
    readonly property bool busy: driver.busy

    property real account: -1
    property real outbox: -1
    property var sendAtMs
    property real quickOutbox: -1
    property var preview: null
    readonly property real pendingId: preview ? preview.pendingId : -1
    property var started: null
    property var quote: null
    property var selection: null
    property var attached: null
    property string text
    property bool forgotten: false
    // The rows each change of outboxJson showed, to find the ones that left.
    property var shownRows: []
    property int changes: 0
    property real changesBefore: -1
    property real thread: -1
    property var answered: null
    property string refusal
    property string takenBack
    property real fallbackOutbox: -1
    property bool starredBefore: false
    property real holdStart: 0
    property real secondHold: 0
    property real probeSaw: 0
    property real mark: 0
    property string early
    readonly property url file: Qt.resolvedUrl("../../../demo/files/redlines.txt")
    property string draftId
    property bool draftSaved: false
    property real fileOutbox: -1
    property var originalFiles: null

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    function rows() { return JSON.parse(Composer.outboxJson) }
    function done() { return JSON.parse(Composer.outboxDoneJson) }
    function row(id) { return rows().find(r => r.id === id) ?? null }
    function ended(id, how) { return done().some(o => o.id === id && o.how === how) }
    function starred(r) { return r.json.length > 0 && JSON.parse(r.json).messages.some(m => m.starred) }
    readonly property var lina: [{ name: "Lina Haddad", email: "lina@example.com", field: "to", invalid: false }]
    function newMessage(subject, text, undoMs) {
        return JSON.stringify({ kind: "new", message: -1, account: test.account, undoMs, recipients: test.lina, subject, text })
    }
    // A reply to the pending message, which is gone by then.
    function reply(fallback) {
        return JSON.stringify({
            kind: "reply", message: test.pendingId, fallbackMessage: fallback, account: test.answered.account,
            recipients: test.lina, subject: "Re: Car for Friday", text: "Or 11?", undoMs: 60000
        })
    }

    Connections {
        target: Composer
        function onSent(key, outbox, offline, sendAtMs) {
            if (key === 81) {
                test.outbox = outbox
                test.sendAtMs = sendAtMs
            } else if (key === 82) {
                test.quickOutbox = outbox
            } else if (key === 85) {
                test.fallbackOutbox = outbox
            } else if (key === 86) {
                test.fileOutbox = outbox
            }
        }
        function onRefused(key, text) {
            if (key === 84) test.refusal = text
            else if (key === 87) test.takenBack = text
        }
        function onStarted(json) {
            const s = JSON.parse(json)
            if (s.message === test.pendingId) test.started = s
        }
        function onQuoteLoaded(kind, message, html, text) {
            if (message !== test.pendingId) return
            if (kind === "reply") test.quote = text
            else if (kind === "selection") test.selection = text
        }
        function onMessageAttached(message, json, error) {
            if (message === test.pendingId) test.attached = { json, error }
        }
        function onDraftSaved(id, revision) {
            if (id === test.draftId) test.draftSaved = true
        }
        function onDraftFailed(id, revision, text) {
            if (id === test.draftId) test.check(false, "the draft with a file was not saved: " + text)
        }
        function onOriginalFiles(message, json, error, replyError) {
            if (test.fileOutbox >= 0 && message === -(test.fileOutbox + 1)) test.originalFiles = { json, error, replyError }
        }
        function onOutboxJsonChanged() {
            test.changes++
            // A row that left has its outcome already: the outcomes change first.
            const now = test.rows().map(r => r.id)
            for (const id of test.shownRows)
                test.check(now.includes(id) || test.done().some(o => o.id === id),
                           "outbox message " + id + " left the rows before its outcome came")
            test.shownRows = now
        }
    }
    Connections {
        target: outgoing
        function onOutboxPreviewed(outbox, json) {
            if (outbox === test.outbox) test.preview = JSON.parse(json)
        }
        function onTextReady(message, document) {
            if (message === test.pendingId) test.text = document
        }
        function onHtmlReady(message, images, look, themed, document) {
            if (images && message === -(test.outbox + 1)) test.early = document
        }
    }

    ThreadReader { id: outgoing }
    // The same thread, never held: when it shows a change, the store has it.
    ThreadReader { id: probe }
    ThreadListModel { id: inbox }

    // The outgoing message's page, as its card shows it. The card comes after the early page: the
    // reader makes one page of a message at a time, and the card's ask (no images) would cancel
    // the early one (images), as a card's newer image choice cancels its older one.
    Loader {
        id: page
        width: 600
        active: test.preview !== null && test.preview.view !== undefined && test.early.length > 0 && !test.forgotten
        sourceComponent: HtmlBody {
            width: 600
            reader: outgoing
            messageId: test.pendingId
            plain: test.preview.view.plain
        }
    }

    StepDriver {
        id: driver
        timeout: 6000
        steps: [
            { what: "the demo is synced", until: () => JSON.parse(MailService.accountsJson).length > 0 && inbox.threadCount > 0,
              then: () => {
                  test.account = JSON.parse(MailService.accountsJson)[0].id
                  // A window of its own, longer than the setting (10 s).
                  Composer.send(81, test.newMessage("Car for Friday", "Booked the car for 10.", 60000))
              } },
            { what: "the ack says when it leaves", until: () => test.outbox >= 0,
              then: () => {
                  const left = test.sendAtMs - Date.now()
                  test.check(typeof test.sendAtMs === "number" && left > 50000 && left <= 61000,
                             "sendAtMs ends this send's own window, got " + test.sendAtMs + " (" + left + " ms ahead)")
              } },
            { what: "its row carries the send's facts", until: () => test.row(test.outbox) !== null,
              then: () => {
                  const r = test.row(test.outbox)
                  test.check(typeof r.messageId === "string" && r.messageId.length > 0, "a Message-ID, got " + r.messageId)
                  test.check(r.reply === -1, "a new message answers none, got " + r.reply)
                  test.check(r.undoWindow === true && r.state === "queued", "it waits for its undo window")
                  test.check(r.sendAtMs === test.sendAtMs, "the row's send time is the ack's, got " + r.sendAtMs)
                  test.check(r.heldMs === null && r.sentDate === null && r.failure === null, "nothing held, tried or failed")
                  Composer.setUndoHeld(test.outbox, true)
              } },
            { what: "a hold is read again with the held time", until: () => test.row(test.outbox)?.heldMs > 0,
              then: () => {
                  test.check(test.row(test.outbox).sendAtMs === test.sendAtMs, "the send time stays while held")
                  outgoing.previewOutbox(test.outbox)
                  // Before the answer: its page is made when the preview comes.
                  test.check(outgoing.html(-(test.outbox + 1), true, "", false) === "", "no page before the preview")
              } },
            { what: "the reader previews it under its pending id", until: () => test.preview !== null,
              then: () => {
                  const p = test.preview
                  test.check(p.outbox === test.outbox && p.pendingId === -(test.outbox + 1), "the pending id, got " + p.pendingId)
                  test.check(p.view.id === p.pendingId && p.view.from === "You" && !p.view.unread, "the view of the person's own message")
                  test.check(p.messageId === test.row(test.outbox).messageId, "the row's Message-ID")
                  test.check(p.thread === -1, "a new message is in no thread yet, got " + p.thread)
              } },
            { what: "a page asked for before the preview came is made when it comes", until: () => test.early.length > 0,
              then: () => {
                  test.check(test.early.includes("Booked the car for 10."), "the early page holds the text")
                  Composer.start("reply", test.pendingId)
                  Composer.loadQuote("reply", test.pendingId)
                  Composer.attachMessage(test.pendingId)
              } },
            { what: "it answers as the person's own message", until: () => test.started !== null && test.quote !== null && test.attached !== null,
              then: () => {
                  const to = test.started.reply.map(r => r.email)
                  test.check(JSON.stringify(to) === JSON.stringify(["lina@example.com"]), "a reply goes to the people it went to, got " + JSON.stringify(to))
                  test.check(test.started.subject === "Re: Car for Friday", "the subject, got " + test.started.subject)
                  test.check(test.quote.includes("Booked the car for 10."), "the quote is the sent text, got " + test.quote)
                  test.check(test.attached.json === "" && test.attached.error === "Hyperbox can attach it once it is in Sent",
                             "no file on the server yet, got " + JSON.stringify(test.attached))
                  Composer.loadSelectionQuote(test.pendingId, "the car")
              } },
            { what: "a selection in it quotes the person's own message", until: () => test.selection !== null,
              then: () => test.check(test.selection.includes("wrote:") && test.selection.includes("the car"),
                                     "the attribution over the selection, got " + test.selection) },
            { what: "its page is made through the reader", until: () => page.item !== null && page.item.ready,
              then: () => {
                  test.check(page.item.rendered.includes("Booked the car for 10."), "the page holds the text")
                  test.check(outgoing.json === "", "the preview is not in the reader's thread")
                  outgoing.bodyAsText(test.pendingId)
              } },
            { what: "its text is made through the reader", until: () => test.text.length > 0,
              then: () => {
                  const id = test.pendingId
                  test.check(test.text.includes("Booked the car for 10."), "the text, got " + test.text)
                  // Made once, both are kept for the next ask.
                  test.check(outgoing.html(id, false, "", false) === page.item.rendered, "the kept page")
                  test.check(outgoing.bodyAsText(id) === test.text, "the kept text")
                  outgoing.forgetPreview(test.outbox)
                  test.forgotten = true
                  test.check(outgoing.html(id, false, "", false) === "", "a forgotten preview has no page")
                  test.check(outgoing.bodyAsText(id) === "", "nor text")
                  Composer.setUndoHeld(test.outbox, false)
              } },
            { what: "the release is read again with the new send time",
              until: () => test.row(test.outbox)?.heldMs === null && test.row(test.outbox).sendAtMs > test.sendAtMs,
              then: () => Composer.undo(test.outbox) },
            { what: "an undone message is an outcome when its row goes", until: () => test.ended(test.outbox, "undone"),
              then: () => {
                  test.check(test.row(test.outbox) === null, "its row is gone")
                  Composer.send(82, test.newMessage("Keys", "The keys are with Omar.", 0))
              } },
            { what: "a message sent at once is an outcome when its row goes", until: () => test.quickOutbox >= 0 && test.ended(test.quickOutbox, "sent"),
              then: () => {
                  const o = test.done().find(o => o.id === test.quickOutbox)
                  test.check(o.messageId.length > 0 && o.date > 0 && o.atMs > 0 && o.copy === null, "the outcome, got " + JSON.stringify(o))
                  test.check(test.row(test.quickOutbox) === null, "its row is gone")
                  // Reads with nothing new tell QML nothing.
                  test.changesBefore = test.changes
                  for (let i = 0; i < 10; i++) Composer.setUndoHeld(424242, i % 2 === 0)
                  test.mark = Date.now()
              } },
            { what: "reads of an unchanged Outbox", until: () => Date.now() - test.mark > 700,
              then: () => {
                  test.check(test.changes === test.changesBefore, (test.changes - test.changesBefore) + " changes of an unchanged Outbox")
                  for (let i = 0; i < inbox.threadCount; i++)
                      if (inbox.data(inbox.index(i, 0), 0x0100 + 2) === "Flight change for Friday") test.thread = inbox.threadId(i)
                  test.check(test.thread >= 0, "the demo thread")
                  outgoing.open(test.thread)
                  probe.open(test.thread)
              } },
            { what: "the thread shows", until: () => outgoing.shown === test.thread && probe.shown === test.thread,
              then: () => {
                  const view = JSON.parse(outgoing.json)
                  test.check(view.messages.every(m => m.id >= 0), "no pending id in the reader's thread")
                  test.answered = { account: view.account.id, id: view.messages[view.messages.length - 1].id }
                  // The undone message is no original: with no fallback the send is refused, and the
                  // draft stays.
                  Composer.send(84, test.reply(-1))
              } },
            { what: "a send whose pending original is gone is refused", until: () => test.refusal !== "",
              then: () => {
                  test.check(test.refusal === "The original message is gone.", "the refusal, got " + test.refusal)
                  Composer.send(85, test.reply(test.answered.id))
              } },
            { what: "with a fallback it answers that message", until: () => test.row(test.fallbackOutbox) !== null,
              then: () => {
                  test.check(test.row(test.fallbackOutbox).reply === test.answered.id,
                             "it answers the fallback, got " + test.row(test.fallbackOutbox).reply)
                  Composer.undo(test.fallbackOutbox)
              } },
            { what: "the reply is taken back", until: () => test.ended(test.fallbackOutbox, "undone"),
              then: () => {
                  // The engine still keeps its preview, which nothing forgot.
                  Composer.send(87, JSON.stringify({
                      kind: "reply", message: -(test.fallbackOutbox + 1), account: test.answered.account,
                      recipients: test.lina, subject: "Re: Car for Friday", text: "And the keys?", undoMs: 60000
                  }))
              } },
            { what: "a reply to a message taken back is refused", until: () => test.takenBack !== "",
              then: () => {
                  test.check(test.takenBack === "The original message is gone.", "the refusal, got " + test.takenBack)
                  test.starredBefore = test.starred(outgoing)
                  outgoing.hold = true
                  test.holdStart = Date.now()
                  MailService.setStarred(test.thread, !test.starredBefore)
              } },
            { what: "a held read shows at its cap, the hold still on", until: () => test.starred(outgoing) !== test.starredBefore,
              then: () => {
                  test.check(test.starred(probe) !== test.starredBefore, "the store has the change")
                  test.check(outgoing.hold, "the hold is still on")
                  const waited = Date.now() - test.holdStart
                  test.check(waited >= 1400, "it waited for the cap, not " + waited + " ms")
                  outgoing.hold = false
                  outgoing.hold = true
                  test.secondHold = Date.now()
                  MailService.setStarred(test.thread, test.starredBefore)
              } },
            { what: "the store has the next change", until: () => test.starred(probe) === test.starredBefore,
              then: () => test.probeSaw = Date.now() },
            // The held reader reads on the same change as the probe; the margin lets its read come.
            { what: "the end of a hold shows the read that waited",
              until: () => Date.now() - test.probeSaw > 300 && Date.now() - test.secondHold > 800,
              then: () => {
                  // Past the cap the read shows by itself, as on a loaded machine: only a check
                  // inside it tells that the read waited.
                  if (Date.now() - test.secondHold < 1400)
                      test.check(test.starred(outgoing) !== test.starredBefore, "the read waits while held")
                  outgoing.hold = false
                  test.check(test.starred(outgoing) === test.starredBefore, "the release shows it at once")
              } },
            { what: "a message with a file",
              then: () => {
                  test.draftId = Composer.newDraftId()
                  Composer.saveDraft(test.draftId, JSON.stringify({
                      kind: "new", message: -1, account: test.account, recipients: test.lina, subject: "Redlines",
                      text: "The redlines are attached.",
                      attachments: [{ fileId: "stored:0", name: "redlines.txt", sourceUrl: String(test.file) }]
                  }), 1)
              } },
            { what: "a draft with a file is saved", until: () => test.draftSaved,
              then: () => Composer.send(86, JSON.stringify({
                  kind: "new", message: -1, account: test.account, draftId: test.draftId, recipients: test.lina,
                  subject: "Redlines", text: "The redlines are attached.", undoMs: 0
              })) },
            { what: "it leaves before its copy syncs", until: () => test.fileOutbox >= 0 && test.ended(test.fileOutbox, "sent"),
              then: () => Composer.loadOriginal(-(test.fileOutbox + 1)) },
            { what: "a forward of it says when its files can come, and a reply needs none of them", until: () => test.originalFiles !== null,
              then: () => test.check(test.originalFiles.json === "" && test.originalFiles.replyError === ""
                                     && test.originalFiles.error === "Hyperbox can add its files once the message is in Sent.",
                                     "the words for a forward alone, got " + JSON.stringify(test.originalFiles)) },
        ]
    }
}
