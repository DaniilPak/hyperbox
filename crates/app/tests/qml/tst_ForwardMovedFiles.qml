import QtQuick
import QtTest
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Run by crates/app/tests/qml.rs. A forward that moves to another message takes that message's
// files, and Undo in the "Reply moved" toast gives it the first message's files back: a forward
// never goes out with the files of a message it does not quote. A file that the person added stays.
// The demo thread has no files, so the test answers for the server (`Composer.originalFiles`).
Item {
    id: test
    readonly property bool busy: driver.busy

    readonly property var compose: shell.compose
    readonly property var state: compose.replyState
    readonly property var messages: shell.messages
    property real firstId: -1
    property real secondId: -1
    // The files of the last save, as the draft's store has them.
    property var saved: null

    function check(ok, what) { if (!ok) console.error("FAIL: " + what) }
    function names(files) { return (files ?? []).map(f => f.name).join() }
    function file(path, fields) { return Object.assign({ sourceUrl: String(Qt.resolvedUrl(path)), size: 10 }, fields) }
    // The answer of the server: a file, and an image that the HTML shows.
    function answer(message, path, image) {
        Composer.originalFiles(message, JSON.stringify([
            file(path, { name: path.split("/").pop(), mimeType: "application/octet-stream" }),
            file(image, { name: image.split("/").pop(), mimeType: "image/png", contentId: "logo@example.com" }),
        ]), "", "")
    }
    function save() {
        saved = null
        compose.flushDrafts(false)
    }

    Connections {
        target: Composer
        function onDraftFilesSaved(id, version, json, notice) { test.saved = JSON.parse(json) }
    }
    Item {
        width: 1280
        height: 800
        AppShell { id: shell; anchors.fill: parent }
    }

    StepDriver {
        id: driver
        steps: [
            { what: "the demo thread opens with its three messages", until: () => shell.thread?.subject === "Flight change for Friday" && test.messages.length === 3,
              then: () => {
                  test.firstId = test.messages[0].id
                  test.secondId = test.messages[1].id
                  compose.open("forward", test.firstId)
              } },
            { what: "Forward opens on the first message", until: () => compose.replying && test.state.kind === "forward" && compose.replyEditor.editor.activeFocus !== undefined && test.state.message === test.firstId,
              then: () => {
                  compose.replyEditor.editor.insert(0, "FYI")
                  answer(test.firstId, "../fixtures/mail/patch.txt", "fake-ai/signature/acme-logo.png")
                  save()
              } },
            { what: "it is saved with the first message's files", until: () => test.saved !== null && names(test.saved.inlineFiles) !== "",
              then: () => {
                  check(names(test.saved.attachments) === "patch.txt", "the first message's file, got " + names(test.saved.attachments))
                  check(names(test.saved.inlineFiles) === "acme-logo.png", "the first message's image, got " + names(test.saved.inlineFiles))
                  compose.open("forward", test.secondId)
              } },
            { what: "Forward on the second message moves it", until: () => test.state.message === test.secondId && compose.toast.visible,
              then: () => {
                  answer(test.secondId, "../fixtures/mail/newsletter.txt", "fake-ai/signature/acme-logo-teal.png")
                  compose.addFiles(test.state.draftId, [Qt.resolvedUrl("../fixtures/mail/reply-chain.txt")])
                  save()
              } },
            { what: "it is saved with the second message's files", until: () => names(test.saved?.attachments).includes("reply-chain.txt"),
              then: () => {
                  check(names(test.saved.attachments) === "newsletter.txt,reply-chain.txt", "the second message's file and the added one, got " + names(test.saved.attachments))
                  check(names(test.saved.inlineFiles) === "acme-logo-teal.png", "the second message's image, got " + names(test.saved.inlineFiles))
                  check(compose.toast.action === "Undo", "the toast offers Undo, got " + compose.toast.action)
                  compose.toast.actionClicked()
              } },
            { what: "Undo brings it back to the first message", until: () => test.state.message === test.firstId,
              then: () => save() },
            { what: "it is saved again", until: () => test.saved !== null,
              then: () => {
                  const kept = names(test.saved.attachments).split(",").sort().join()
                  check(kept === "patch.txt,reply-chain.txt", "the first message's file and the added one, got " + kept)
                  check(test.saved.attachments.every(f => f.state === "ready"), "every file is ready, got " + JSON.stringify(test.saved.attachments))
                  check(names(test.saved.inlineFiles) === "acme-logo.png", "the first message's image, got " + names(test.saved.inlineFiles))
                  compose.replyEditor.discardClicked()
              } },
            { what: "Discard closes it", until: () => !compose.replying, then: () => compose.toast.close() },
            { what: "the toast is closed", until: () => !compose.toast.visible },
        ]
    }
}
