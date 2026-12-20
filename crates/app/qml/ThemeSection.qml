import QtCore
import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import Hyperbox.Ui
import Hyperbox

// Settings › Appearance › Theme (artboard ThemePicker, in the cards of SettingsLayout; the group
// above it gives the heading): one row per theme, in a grid in a card: Hyperbox and the Desktop
// theme first, then the person's themes, then the stock themes. A click puts a theme in
// use; the … menu edits, duplicates, exports, copies or deletes it. A result ("Copied to the
// clipboard", "Saved") shows in the row for 4 s; a deleted theme stays with Undo for 8 s. Add theme
// opens the editor or imports from a file or the clipboard.
ColumnLayout {
    id: root

    required property ThemeState themes
    required property QtObject appearance

    // The editor opens for `entry` (null: a new theme from the one in use); `copy` makes a new theme.
    signal editRequested(var entry, bool copy)
    // Import from "file" or "clipboard".
    signal importRequested(string source)

    // { id, text, until } of a short result in a card's subtitle.
    property var result: null
    // { id, entry, theme, wasActive } of a deleted theme while Undo is open.
    property var deleted: null
    readonly property alias addButton: addButton
    readonly property alias grid: grid
    readonly property alias addMenu: addMenu
    readonly property alias cardMenu: cardMenu

    function showResult(id, text) {
        result = { id, text }
        resultTimer.restart()
    }

    readonly property var cards: {
        const out = [themes.entry("hyperbox"), themes.entry("desktop")]
        const custom = themes.list.filter(e => e.kind === "custom")
        const stock = themes.list.filter(e => e.kind === "stock")
        if (deleted && !custom.some(e => e.id === deleted.id))
            custom.push(deleted.entry)
        return out.concat(custom, stock)
    }
    // As many rows side by side as fit at 168 px or more, 2 to 4, inside the card's 16 px padding.
    readonly property int columns: Math.max(2, Math.min(4, Math.floor((width - 32 + 8) / (168 + 8))))

    function use(id) {
        if (themes.scheme === "light" && appearance.themeLight !== "")
            appearance.themeLight = id
        else
            appearance.theme = id
    }

    function copyText(text) {
        clipboard.text = text
        clipboard.selectAll()
        clipboard.copy()
        clipboard.text = ""
    }

    function remove(entry) {
        const wasActive = themes.activeId === entry.id
        themes.call("remove", { id: entry.id }, answer => {
            if (answer.error) return
            root.deleted = { id: entry.id, entry, theme: entry.theme, wasActive }
            if (wasActive) root.use("hyperbox")
            if (appearance.themeLight === entry.id) appearance.themeLight = ""
            undoTimer.restart()
        })
    }

    function undoDelete() {
        const d = deleted
        if (!d) return
        themes.call("save", { id: d.id, theme: d.theme }, answer => {
            if (answer.error) return
            root.deleted = null
            if (d.wasActive) root.use(d.id)
        })
    }

    spacing: 12
    Layout.fillWidth: true

    // The themes, and the row that adds one.
    SettingCard {
        GridLayout {
            id: grid
            Layout.fillWidth: true
            Layout.margins: 15
            columns: root.columns
            columnSpacing: 8
            rowSpacing: 8
            Repeater {
                model: root.cards.length
                delegate: ThemeCard {
                    id: card
                    required property int index
                    readonly property var entry: root.cards[index]
                    readonly property bool isDeleted: !!root.deleted && root.deleted.id === entry.id
                    Layout.fillWidth: true
                    Layout.preferredWidth: 1
                    name: entry.name
                    origin: entry.origin ?? ""
                    colors: entry[root.themes.scheme].palette
                    unavailable: entry.kind === "desktop" && !root.themes.desktopFound
                    deleted: isDeleted
                    below: !isDeleted && entry.kind === "custom"
                        && ((entry.dark.fails?.length ?? 0) > 0 || (entry.light.fails?.length ?? 0) > 0)
                    selected: !isDeleted && root.themes.activeId === entry.id
                    result: root.result && root.result.id === entry.id ? root.result.text : ""
                    menuOpen: cardMenu.visible && cardMenu.entry === entry
                    onClicked: if (!unavailable && !isDeleted) root.use(entry.id)
                    onMoreClicked: {
                        cardMenu.entry = entry
                        cardMenu.below = below
                        // Under the row, right edges aligned: a right click opens it with the … hidden.
                        cardMenu.popup(card, card.width - cardMenu.width, card.height + 4)
                    }
                    onUndoClicked: root.undoDelete()
                }
            }
        }
        SettingAddRow {
            id: addButton
            text: qsTr("Add theme")
            onClicked: addMenu.popup(addButton, 16, addButton.height + 4)
        }
    }

    SettingCard {
        SettingRow {
            title: qsTr("For light mode")
            description: qsTr("Use another theme for the light version.")
            Select {
                id: lightSelect
                Layout.preferredWidth: Theme.px(240)
                label: qsTr("Theme for light mode")
                hideLabel: true
                options: [{ value: "", label: qsTr("Same theme") }].concat(
                    root.cards.filter(e => !(e.kind === "desktop" && !root.themes.desktopFound) && !(root.deleted && root.deleted.id === e.id))
                        .map(e => ({ value: e.id, label: e.name })))
                value: root.appearance.themeLight
                onActivated: v => root.appearance.themeLight = v
            }
        }
    }

    Connections {
        target: root.themes
        function onResult(id, text) { root.showResult(id, text) }
    }
    Timer { id: resultTimer; interval: 4000; onTriggered: root.result = null }
    Timer { id: undoTimer; interval: 8000; onTriggered: root.deleted = null }

    Menu {
        id: addMenu
        cardWidth: 248
        MenuItem { icon.name: "pencil"; text: qsTr("New theme…"); onTriggered: root.editRequested(null, true) }
        MenuSeparator {}
        MenuItem { icon.name: "file"; text: qsTr("Import from a file…"); onTriggered: root.importRequested("file") }
        MenuItem { icon.name: "copy"; text: qsTr("Paste from clipboard…"); onTriggered: root.importRequested("clipboard") }
        MenuSeparator {}
        MenuText { text: qsTr("Reads Hyperbox, KDE, qt6ct, base16, base24, pywal, matugen and GTK 4 colors") }
    }

    Menu {
        id: cardMenu
        property var entry: null
        property bool below: false
        readonly property bool own: entry?.kind === "custom"
        cardWidth: 232
        MenuItem { visible: cardMenu.below; height: visible ? implicitHeight : 0; icon.name: "alert"; text: qsTr("Fix colors"); onTriggered: root.editRequested(cardMenu.entry, false) }
        MenuSeparator { visible: cardMenu.below; height: visible ? implicitHeight : 0 }
        MenuItem { visible: cardMenu.own; height: visible ? implicitHeight : 0; icon.name: "pencil"; text: qsTr("Edit"); onTriggered: root.editRequested(cardMenu.entry, false) }
        MenuItem { icon.name: "copy"; text: cardMenu.own ? qsTr("Duplicate") : qsTr("Duplicate and edit"); onTriggered: root.editRequested(cardMenu.entry, true) }
        MenuSeparator {}
        MenuItem {
            visible: cardMenu.entry?.kind !== "builtin" && cardMenu.entry?.kind !== "desktop"
            height: visible ? implicitHeight : 0
            icon.name: "file"
            text: qsTr("Export to file…")
            onTriggered: {
                exportDialog.entry = cardMenu.entry
                exportDialog.selectedFile = exportDialog.currentFolder + "/" + cardMenu.entry.name.replace(/[^\w.-]+/g, "-") + ".hyperbox-theme"
                exportDialog.open()
            }
        }
        MenuItem {
            visible: cardMenu.entry?.kind !== "builtin" && cardMenu.entry?.kind !== "desktop"
            height: visible ? implicitHeight : 0
            icon.name: "code"
            text: qsTr("Copy as text")
            onTriggered: {
                const e = cardMenu.entry
                root.copyText(e.theme)
                root.showResult(e.id, qsTr("Copied to the clipboard"))
            }
        }
        MenuSeparator { visible: cardMenu.own; height: visible ? implicitHeight : 0 }
        MenuItem { visible: cardMenu.own; height: visible ? implicitHeight : 0; icon.name: "trash"; danger: true; text: qsTr("Delete"); onTriggered: root.remove(cardMenu.entry) }
    }

    FileDialog {
        id: exportDialog
        property var entry: null
        fileMode: FileDialog.SaveFile
        defaultSuffix: "hyperbox-theme"
        nameFilters: [qsTr("Hyperbox themes (*.hyperbox-theme)")]
        currentFolder: StandardPaths.writableLocation(StandardPaths.DownloadLocation)
        onAccepted: {
            const e = entry
            root.themes.call("export", { id: e.id, file: selectedFile.toString() }, answer => {
                if (!answer.error) root.showResult(e.id, qsTr("Exported"))
            })
        }
    }

    // QClipboard through a text edit's copy(): QML has no clipboard API.
    TextEdit { id: clipboard; visible: false }
}
