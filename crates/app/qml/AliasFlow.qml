import QtQuick
import Hyperbox
import Hyperbox.Ui

// Aliases in a composition (docs/adr/0030): what its From list offers, and what a choice there
// does. An alias takes one click; the first one opens the setup (AliasSetup). The message never
// leaves from the real address by itself: mail from an alias that is not made yet waits in the
// Outbox, and a setup that stopped keeps it here until the person chooses.
Item {
    id: root

    required property Item compose

    AliasCalls { id: calls }

    // What runs in each draft's list: draftId → { busy, error, naming, nameError, renamed }.
    property var work: ({})
    function note(draftId, change) {
        work = Object.assign({}, work, { [draftId]: Object.assign({}, work[draftId], change) })
    }

    // The person that the mail is for: the first one in To.
    function person(state) {
        const to = state?.recipients?.find(r => !r.field || r.field === "to") ?? state?.recipients?.[0]
        return to ? String(to.name || to.email) : ""
    }
    // FromField's `offer` for a composition.
    function offerFor(state, setupOpen) {
        if (!state || state.account < 0) return null
        const account = compose.account(state.account)
        if (!account) return null
        const view = calls.view(account.id)
        const who = person(state)
        const sender = compose.senderOf(state)
        const has = who !== "" && compose.senders.some(s => s.account === account.id && s.hosted?.enabled
            && s.hosted.note.toLowerCase() === who.toLowerCase())
        const now = work[state.draftId] ?? {}
        return {
            ready: view.ready, step: view.step, next: view.next, person: who, real: account.address,
            reply: compose.isReply(state.kind) && who !== "", known: !!sender?.hosted || has,
            busy: !!now.busy, error: now.error ?? (calls.offline && view.ready && !view.next ? "offline" : ""),
            naming: !!now.naming, nameError: now.nameError ?? "", renamed: !!now.renamed, setupOpen: setupOpen
        }
    }

    // A setup that stopped keeps the message here: Send goes to its "Try again".
    function holds(state, form) {
        const sender = compose.senderOf(state)
        if (!sender?.hosted?.pending || !["lost", "problem"].includes(calls.view(sender.account).step)) return false
        form.fromField.notice.focusAction()
        return true
    }
    // The alias takes the name of the person who gets its first message.
    function leaves(state) {
        const sender = compose.senderOf(state)
        if (sender?.hosted && sender.hosted.note === "" && person(state) !== "")
            calls.run("note", { account: sender.account, id: sender.hosted.id, note: person(state) })
    }

    // A choice in the From list of `host` (as ComposeFlow.chooseFrom).
    function ask(host, what, value) {
        const state = compose.stateOf(host)
        if (!state || state.account < 0) return
        const account = state.account
        const draftId = state.draftId
        const view = calls.view(account)
        switch (what) {
        case "open":
            note(draftId, { busy: false, error: undefined, naming: false, nameError: "", renamed: false })
            calls.run("suggest", { account })
            // Made while the person reads the list, so the click opens it at once.
            if (!view.ready) compose.popupsOf(host).prepareAliasSetup()
            return
        case "edited": return note(draftId, { nameError: "", renamed: false })
        case "another":
            return calls.run("suggest", { account, another: true }, error =>
                note(draftId, { nameError: error, renamed: error === "" }))
        case "setup": return setUp(host, state)
        case "make": return make(draftId, account, value, host)
        case "rename": {
            const alias = compose.senderOf(state)?.hosted
            if (!alias) return
            note(draftId, { naming: true, nameError: "" })
            return calls.run("rename", { account, id: alias.id, name: value }, error => {
                note(draftId, { naming: false, nameError: error })
                if (error === "") compose.showToast({ message: qsTr("Saved the name") }, null, compose.slotOf(host))
            })
        }
        case "retry": return calls.run("retry", { account })
        case "real": return useReal(account)
        }
    }

    function setUp(host, state) {
        const setup = compose.popupsOf(host).aliasSetup()
        setup.draftId = state.draftId
        setup.start({
            account: compose.account(state.account), person: person(state),
            origin: compose.isReply(state.kind) && person(state) !== "" ? "reply" : "message"
        })
    }

    function make(draftId, account, name, host) {
        const who = person(compose.stateOf(host))
        const before = compose.stateOf(host).from
        const typed = name !== "" && name !== calls.view(account).next?.name
        note(draftId, typed ? { naming: true, nameError: "" } : { busy: true, error: undefined })
        calls.run("make", { account, name, note: who }, (error, alias) => {
            note(draftId, typed ? { naming: false, nameError: error } : { busy: false, error: error || undefined })
            if (error !== "") return
            choose(draftId, alias.address)
            compose.showToast({ message: who ? qsTr("Made an alias for %1").arg(who) : qsTr("Made an alias"), action: qsTr("Undo"), undo: true }, () => {
                choose(draftId, before || compose.account(account)?.address)
                calls.run("remove", { account, id: alias.id })
            }, compose.slotOf(host))
        })
    }

    // The composition of `draftId` is from `address`, as soon as the account has it.
    property var choice: null
    function choose(draftId, address) {
        choice = { draftId, address }
        settle()
    }
    function settle() {
        if (!choice || !compose.senderAt(choice.address)) return
        const { draftId, address } = choice
        choice = null
        const host = compose.hostWhere(s => s.draftId === draftId)
        if (host) compose.chooseFrom(host, address)
    }
    Connections {
        target: root.compose
        function onSendersChanged() { root.settle() }
    }

    function useReal(account) {
        const real = compose.account(account)?.address
        for (const host of compose.hosts()) {
            const state = compose.stateOf(host)
            if (state?.account === account && compose.senderOf(state)?.hosted?.pending) compose.chooseFrom(host, real)
        }
        calls.run("cancel", { account })
    }
}
