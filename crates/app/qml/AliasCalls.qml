import QtQuick
import Hyperbox

// Calls to the alias service through `Aliases.call` (aliases.rs), and what it tells the screens:
//     AliasCalls { id: aliases }
//     aliases.run("make", { account: 1, name: "sleepy.otter42", note: "" }, (error, alias) => …)
// `error` is "" or the word of aliases.rs (offline, taken, …). An Item, not a QtObject: its state
// must outlive a garbage collection (docs/agents/qml.md).
Item {
    id: root
    visible: false

    readonly property var snapshot: JSON.parse(Aliases.snapshotJson || "{}")
    readonly property bool offline: snapshot.offline ?? false
    // An inbox is checked: the person knows what an alias is.
    readonly property bool known: Object.values(snapshot.accounts ?? {}).some(v => v.ready)
    // { ready, step, address, next: { name, address } | null } of an Account.
    function view(account) { return snapshot.accounts?.[account] ?? { ready: false, step: "none", address: "", next: null } }

    property var waiting: ({})
    function run(op, args, done) {
        waiting[Aliases.call(op, JSON.stringify(args))] = done ?? (() => {})
    }
    Connections {
        target: Aliases
        function onAnswered(request, error, json) {
            const done = root.waiting[request]
            if (!done) return
            delete root.waiting[request]
            done(error, json && json !== "null" ? JSON.parse(json) : null)
        }
    }
}
