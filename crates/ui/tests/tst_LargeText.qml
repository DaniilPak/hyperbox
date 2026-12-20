import QtQuick
import QtTest
import Hyperbox.Ui
import "support"

// Run by crates/app/tests/qml.rs. At the text size Larger, the fixed design widths of popups grow
// with the text: the selection's action bar shows icons when its labels do not fit its pane, the
// View options keep "Density" clear of its buttons, and the Add theme menu's
// long note stays in the menu, cut with "…", shows its whole text on hover and stays cut after a
// font change. The size changes after the popups exist, as when a person picks it in Settings.
Item {
    id: test
    readonly property bool busy: driver.busy
    width: 1000
    height: 700

    function check(ok, what) {
        if (!ok) console.error("FAIL: " + what)
    }
    TestEvent { id: events }

    readonly property string note: "Reads Hyperbox, KDE, qt6ct, base16, base24, pywal, matugen and GTK 4 colors"

    Button { id: viewButton; x: 900; y: 20; text: "View" }
    ViewOptions { id: options; anchor: viewButton; scopeName: "Unified Inbox" }

    Button { id: addButton; x: 40; y: 20; text: "Add theme" }

    // A reader pane as wide as the one in a 1280 px window.
    Item { id: readerPane; x: 400; y: 300; width: 545; height: 300 }
    ActionBar { id: actionBar; parent: readerPane; count: 3 }
    Menu {
        id: addMenu
        cardWidth: 248
        MenuItem { icon.name: "pencil"; text: "New theme…" }
        MenuSeparator {}
        MenuText { id: noteText; text: test.note }
    }

    function named(item, name) {
        if (!item) return null
        if (item.objectName === name) return item
        for (const child of item.children) {
            const found = named(child, name)
            if (found) return found
        }
        return null
    }
    function labelOf(row, text) {
        for (const child of row.children) if (child.text === text) return child
        return null
    }

    Component.onCompleted: Theme.textScale = 1.125

    StepDriver {
        id: driver
        timeout: 3000
        steps: [
            { what: "the action bar opens", then: () => actionBar.open() },
            { what: "it fits its pane, with icons", until: () => actionBar.opened && actionBar.iconsOnly, timeout: 2000, then: () => {
                const r = actionBar.contentItem.mapToItem(readerPane, 0, 0, actionBar.contentItem.width, actionBar.contentItem.height)
                check(r.x >= 0 && r.x + r.width <= readerPane.width, `the bar stays in its pane: ${r.x}–${r.x + r.width} of ${readerPane.width}`)
                actionBar.close()
            } },
            { what: "the View options open", until: () => !actionBar.visible, then: () => options.open() },
            { what: "Density shows beside its buttons", until: () => options.opened, then: () => {
                const density = named(options.contentItem, "viewDensity")
                const label = labelOf(density.parent, "Density")
                check(label.width + 1 >= label.contentWidth, `"Density" fits its box: ${label.contentWidth} in ${label.width}`)
                check(label.x + label.contentWidth <= density.x, `"Density" ends before its buttons: ${label.x + label.contentWidth} > ${density.x}`)
                options.close()
            } },
            { what: "the Add theme menu opens", until: () => !options.visible, then: () => addMenu.popup(addButton, 0, addButton.height + 4) },
            { what: "its note stays in the menu, cut", until: () => addMenu.opened, then: () => {
                check(noteText.width <= addMenu.availableWidth + 0.5, `the note is no wider than the menu: ${noteText.width} > ${addMenu.availableWidth}`)
                check(noteText.truncated, "the note is cut with …")
                events.mouseMove(noteText, noteText.width / 2, noteText.height / 2, -1, Qt.NoButton, Qt.NoModifier)
            } },
            { what: "the whole note shows on hover", until: () => noteText.fullTextTooltip.opened && noteText.fullTextTooltip.text === test.note, timeout: 2000 },
            { what: "the menu closes", then: () => addMenu.close() },
            // Qt's Menu leaves its rows' width unset, and a text with an unset width stops eliding
            // when its font changes (another font in Settings, or a fallback font on Windows).
            { what: "another font, and the menu again", until: () => !addMenu.visible, then: () => {
                Theme.uiFont = "serif"
                addMenu.popup(addButton, 0, addButton.height + 4)
            } },
            { what: "the note is still cut in the menu", until: () => addMenu.opened, then: () => {
                check(noteText.font.family === "serif", "the note uses the new font")
                check(noteText.truncated && noteText.contentWidth <= addMenu.availableWidth + 0.5, `the note is cut after the font change: ${noteText.contentWidth} in ${addMenu.availableWidth}`)
                addMenu.close()
            } }
        ]
    }
}
