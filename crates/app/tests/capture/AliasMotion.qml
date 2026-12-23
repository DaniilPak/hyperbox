import QtQuick
import Hyperbox
import Hyperbox.Ui

// How smooth the aliases move: the frame times of each step, on a 240 Hz headless Weston
// (docs/agents/qml-tests-and-captures.md):
//   WAYLAND_DISPLAY=hbrepro HYPERBOX_CAPTURE_PLATFORM=wayland \
//     hyperbox-capture file://$PWD/crates/app/tests/capture/AliasMotion.qml /tmp/motion.png 1440 900
// Prints for each step: frames, the median, the 99th percentile and the longest frame, in ms.
Item {
    id: test
    readonly property bool busy: true
    readonly property int timeout: 60000
    Loader { id: loader; sourceComponent: Main { width: 1440; height: 900 } }
    readonly property var main: loader.item
    function find(item, match) {
        if (!item || !item.visible) return null
        if (match(item)) return item
        for (const c of item.children ?? []) { const hit = find(c, match); if (hit) return hit }
        return null
    }
    // Found once: a binding would walk the tree again on each change in it, in the frames it measures.
    property var shell: null
    readonly property var flow: shell?.compose ?? null
    property var times: []
    property int step: -1
    readonly property var steps: [
        ["wait for mail", 2500, () => {}],
        ["sheet", 900, () => test.flow.newMessage()],
        ["still", 600, () => {
            test.flow.editRecipients(false, [{ name: "City Flats", email: "rentals@cityflats.example", invalid: false }], "to")
            test.flow.chooseFrom(false, "sam@example.com")
        }],
        ["From opens", 700, () => test.flow.sheet.fromSelect.openList()],
        ["From closes", 500, () => test.flow.sheet.fromSelect.list.close()],
        ["the setup opens", 2600, () => test.flow.sheet.aliasAsked("setup", "")],
        ["the check", 1800, () => { Aliases.useDemo("slow"); test.flow.aliasSetup().act() }],
        ["a letter falls", 4500, () => Aliases.useDemo("fast")],
        ["the inbox is yours, the alias comes out", 4000, () => {}],
        ["mail falls", 4000, () => {}],
        ["the setup closes", 700, () => test.flow.aliasSetup().act()],
        ["From opens again", 700, () => test.flow.sheet.fromSelect.openList()],
        ["one more alias", 1200, () => {
            test.flow.editRecipients(false, [{ name: "Shop", email: "shop@example.org", invalid: false }], "to")
            test.flow.sheet.aliasAsked("make", "")
        }],
        ["the list again", 700, () => test.flow.sheet.fromSelect.openList()],
        ["its name opens", 500, () => test.flow.sheet.fromField.edit("make")],
        ["the sheet closes", 700, () => { test.flow.sheet.fromSelect.list.close(); test.flow.sheet.closeRequested?.() }]
    ]
    FrameAnimation {
        running: test.step >= 0
        onTriggered: test.times.push(frameTime * 1000)
    }
    function next() {
        if (step >= 0) {
            const t = times.slice(1).sort((a, b) => a - b)
            const at = p => t.length ? t[Math.min(t.length - 1, Math.floor(t.length * p))].toFixed(1) : "-"
            console.log(steps[step][0].padEnd(42) + "frames " + String(t.length).padStart(5) + "  p50 " + at(0.5) + "  p99 " + at(0.99) + "  max " + at(1)
                + "  over 6 ms: " + t.filter(x => x > 6).length)
        }
        step += 1
        if (step >= steps.length) return Qt.exit(0)
        times = []
        run.interval = steps[step][1]
        run.start()
        steps[step][2]()
    }
    Timer { id: run; onTriggered: test.next() }
    Timer { interval: 100; running: test.step < 0; repeat: true; onTriggered: {
        if (!test.shell) test.shell = test.find(test.main.contentItem, i => i.compose !== undefined && i.go !== undefined)
        if (test.shell?.thread) test.next()
    } }
}
