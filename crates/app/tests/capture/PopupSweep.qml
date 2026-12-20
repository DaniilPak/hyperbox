import QtCore
import QtQuick
import QtQuick.Templates as T
import Hyperbox
import Hyperbox.Ui
import "../../../ui/tests/support"

// Opens every popup, menu, sheet, list and Settings page of the real window (Main.qml) in the
// demo, one after the other, and saves a picture of each with what LayoutAudit finds wrong. It
// finds the popups itself (each Popup in the window's object tree), so a new one is in the sweep
// with no change here. The out file's name picks the text size and the mode:
//   TMPDIR=$(mktemp -d) hyperbox-capture file://$PWD/crates/app/tests/capture/PopupSweep.qml <dir>/larger-dark.png 1280 800
// Sizes: smaller, default, larger. The pictures go in <dir>/larger-dark/NNN-<scene>.png (make the
// folder first: a grab does not make folders), and each
// scene prints "scene: NNN <scene>" before its "layout: …" lines. A popup that needs a context the
// sweep does not give (a thread's menu with no thread) can show part of its content.
Item {
    id: test
    readonly property bool busy: true
    readonly property int timeout: 600000
    readonly property var args: Qt.application.arguments.filter(a => !a.startsWith("-qmljsdebugger="))
    readonly property string out: args[2]
    readonly property var parts: String(out).split("/").pop().replace(/\.png$/, "").match(/^(smaller|default|larger)-(dark|light)$/)
    readonly property string size: parts[1]
    readonly property string mode: parts[2]
    readonly property string dir: out.replace(/\.png$/, "")

    Settings { id: look; location: AppInfo.settingsFile; category: "appearance" }
    Component.onCompleted: {
        look.setValue("mode", test.mode)
        look.setValue("theme", "hyperbox")
        look.setValue("layout", "classic")
        look.setValue("motion", "reduced")
        look.setValue("textSize", test.size)
        look.setValue("font", "")
        look.sync()
        mainLoader.active = true
    }
    Loader {
        id: mainLoader
        active: false
        sourceComponent: Main { width: 1280; height: 800 }
    }
    readonly property var main: mainLoader.item
    Item { id: probe; parent: test.main ? test.main.contentItem : null; readonly property var overlay: T.Overlay.overlay }
    LayoutAudit { id: audit }

    function find(item, pred) {
        if (!item || !item.visible) return null
        if (pred(item)) return item
        for (const child of item.children) {
            const found = find(child, pred)
            if (found) return found
        }
        return null
    }
    function shell() { return find(main.contentItem, i => i.compose !== undefined && i.openGlobalMore !== undefined) }
    function pages() { return find(main.contentItem, i => i.sectionPages !== undefined && i.openAccount !== undefined) }

    // Every Popup under `root` (through `data`, so the ones a non-visual parent holds too), and every
    // kit Select. Tooltips are left out: there is one on almost every control.
    readonly property var seen: []
    function popups(root) {
        const found = []
        const walk = (o, depth) => {
            if (!o || depth > 60) return
            const s = String(o)
            const isPopup = o.contentItem !== undefined && o.opened !== undefined && o.open !== undefined && o.closePolicy !== undefined
            if (isPopup && !/Tool[Tt]ip/.test(s) && !seen.includes(o)) { seen.push(o); found.push({ kind: "popup", o: o }) }
            if (o.openList !== undefined && o.options !== undefined && o.visible && !seen.includes(o)) { seen.push(o); found.push({ kind: "select", o: o }) }
            if (isPopup) { walk(o.contentItem, depth + 1); return }
            const data = o.data
            if (data) for (let i = 0; i < data.length; i++) walk(data[i], depth + 1)
        }
        walk(root, 0)
        return found
    }
    function describe(entry) {
        const o = entry.o
        const type = String(o).replace(/(_QMLTYPE_\d+|_QML_\d+)?\(0x[0-9a-f]+.*$/, "").replace(/^QQuick/, "")
        let first = ""
        if (o.contentModel) for (let i = 0; i < o.contentModel.count && !first; i++) first = o.contentModel.get(i)?.text ?? ""
        const words = o.objectName || o.label || o.title || first || ""
        return (entry.kind === "select" ? "select-" : "") + type + (words ? "-" + String(words) : "")
    }

    // The scenes run in order; a scene's `run` returns how long to wait before its picture.
    property var queue: []
    property int shotNumber: 0
    function shoot(name, then) {
        const n = String(shotNumber++).padStart(3, "0")
        const file = `${dir}/${n}-${name.replace(/[^\w+.-]+/g, "_").slice(0, 60)}.png`
        console.warn(`scene: ${n} ${name}`)
        audit.run(main, probe.overlay)
        main.contentItem.grabToImage(result => {
            if (!result.saveToFile(file)) console.error("cannot write " + file)
            then()
        })
    }
    // The page as it shows, then a step down at a time to its end (the longest Flickable on show).
    function pageScenes(name) {
        const list = []
        list.push({ name: name, run: () => 500 })
        list.push({ name: name + "+scroll", run: () => {
            const flick = longest()
            if (!flick) return -1
            return scroll(flick, name, 1)
        } })
        return list
    }
    function longest() {
        let best = null
        const walk = item => {
            if (!item || !item.visible) return
            if (item.contentY !== undefined && item.contentHeight > item.height + 40 && item.height > 200 && item.interactive !== undefined
                    && (!best || item.contentHeight - item.height > best.contentHeight - best.height)) best = item
            for (const c of item.children) walk(c)
        }
        walk(main.contentItem)
        return best
    }
    function scroll(flick, name, step) {
        const y = Math.min(flick.contentHeight - flick.height, step * (flick.height - 80))
        if (y <= flick.contentY + 1) return -1
        flick.contentY = y
        queue.unshift({ name: `${name}+scroll${step + 1}`, run: () => scroll(flick, name, step + 1) })
        return 300
    }
    function popupScenes(phase, root) {
        return popups(root).map(entry => ({ name: `${phase}-${describe(entry)}`, run: () => {
            if (entry.kind === "select") {
                entry.o.openList()
                test.closing = () => entry.o.list?.close()
            } else {
                if (entry.o.popup !== undefined && entry.o.contentModel !== undefined) entry.o.popup(main.contentItem, 400, 200)
                else entry.o.open()
                test.closing = () => entry.o.close()
            }
            return 450
        } }))
    }
    property var closing: null
    function phase(name, setup, settle) {
        queue.push({ name: name, setup: true, run: () => { setup(); return settle ?? 900 } })
    }
    function plan() {
        phase("mail", () => shell().choose && shell().choose(0))
        phase("mail-scenes", () => {
            queue.unshift(...pageScenes("mail"), ...popupScenes("mail", main.contentItem))
        }, 0)
        for (const section of pages() ? pages().sections : ["General", "Appearance", "Accounts", "Notifications", "Privacy", "Booking", "AI", "Advanced", "About"]) {
            const s = String(section)
            phase("settings-" + s, () => main.openSettingsSection(s))
            phase("settings-" + s + "-scenes", () => queue.unshift(...pageScenes("settings-" + s), ...popupScenes("settings-" + s, main.contentItem)), 0)
        }
        phase("account", () => {
            main.openSettingsSection(qsTr("Accounts"))
            Qt.callLater(() => pages().openAccount(JSON.parse(MailService.accountsJson)[0].id))
        })
        phase("account-scenes", () => queue.unshift(...pageScenes("settings-account"), ...popupScenes("settings-account", main.contentItem)), 0)
        phase("calendar", () => { main.closeSettings(); main.showWorkspace(true) })
        phase("calendar-scenes", () => queue.unshift(...pageScenes("calendar"), ...popupScenes("calendar", main.contentItem)), 0)
        // After the other mail scenes, so they have no selection: the action bar for two threads.
        phase("selection", () => { main.showWorkspace(false); shell().extendSelection(2) })
        phase("selection-scenes", () => queue.unshift({ name: "mail-two-selected", run: () => 500 }), 0)
        phase("compose", () => shell().compose.newMessage())
        phase("compose-scenes", () => queue.unshift(...pageScenes("compose"), ...popupScenes("compose", main.contentItem)), 0)
    }

    property string pendingShot: ""
    Timer {
        id: tick
        interval: 50
        onTriggered: {
            if (test.pendingShot !== "") {
                const name = test.pendingShot
                test.pendingShot = ""
                return test.shoot(name, () => restart(20))
            }
            if (test.closing) {
                const close = test.closing
                test.closing = null
                try { close() } catch (e) { console.warn("sweep: close: " + e) }
                return restart(350)
            }
            const scene = test.queue.shift()
            if (!scene) {
                console.warn("sweep: done")
                Qt.exit(0)
                return
            }
            let ms = -1
            try { ms = scene.run() } catch (e) { console.warn(`sweep: ${scene.name}: ${e} ${e.stack}`) }
            if (ms >= 0 && !scene.setup) test.pendingShot = scene.name
            restart(ms)
        }
        function restart(ms) { interval = Math.max(ms, 20); start() }
    }
    Timer {
        id: startTimer
        interval: 200
        repeat: true
        running: true
        onTriggered: {
            if (!test.main || !test.shell() || !test.shell().mailboxChosen) return
            stop()
            test.plan()
            tick.restart(1500)
        }
    }
}
