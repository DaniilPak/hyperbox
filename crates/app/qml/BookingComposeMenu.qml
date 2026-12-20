import QtQuick
import Hyperbox
import QtQuick.Templates as T
import Hyperbox.Ui

// A draft's More menu (booking.md H-3, H-4; artboards BookAppComposeMenu, BookAppComposeMenuOff):
// "Insert booking link ›" (each event type, or a single-use link) and "Share times…", then
// "Send later…". While booking is off: "Set up booking…", which opens Settings › Booking.
// `insert` puts text at the draft's caret. Then "Spelling ›" (SpellingMenu) and "Plain text": the
// draft without formats. Last, while Settings › Advanced turns it on, "Write in <editor>" (Ctrl
// Shift E): the text in the person's own editor (TextEditorFlow). First of all, "Attach folder…":
// the paperclip picks files, and a folder goes as one .zip.
Item {
    id: root
    objectName: "bookingComposeMenu"
    property var insert: text => {}
    // The button the menus and Share times open from.
    property Item opener: null
    property bool canSendLater: false
    // The draft is in plain text mode: "Plain text" has its check.
    property bool plainText: false
    signal plainTextToggled()
    // "Write in <editor>": shown while `canUseEditor`; disabled while the draft's editor is open.
    property bool canUseEditor: false
    property string editorName
    property bool editorOpen: false
    signal editorRequested()
    // The draft takes files: "Attach folder…" shows.
    property bool canAttach: true
    signal attachFolderRequested()
    signal spellingChosen(string choice)
    signal shareTimesRequested()
    signal setupRequested()
    signal sendLaterRequested()
    signal message(string text)

    readonly property alias onMenu: onMenu
    readonly property alias offMenu: offMenu
    readonly property alias linkMenu: linkMenu
    readonly property bool visibleMenu: onMenu.visible || offMenu.visible || linkMenu.visible
    // The menu that a click during its exit transition opens again when it has closed.
    property Menu reopening: null
    // The menu began to close during a press outside it: on the opener, the press that closes it.
    // A chosen item closes it on the release.
    property bool closedByPress: false
    property bool pressing: false
    Connections {
        target: root.T.Overlay.overlay
        function onPressed() { root.pressing = true }
        function onReleased() { root.pressing = false }
    }
    function hiding() { closedByPress = pressing }
    function closed(menu) {
        if (reopening !== menu) return
        reopening = null
        openFrom(opener)
    }

    // Menus rise 4 px from their button (bottom left), 140 ms.
    function openFrom(button) {
        opener = button
        // A click toggles a checkable item's own check: it follows the draft again.
        for (const item of [plainOn, plainOff]) item.checked = Qt.binding(() => root.plainText)
        const menu = BookingKit.turnedOn ? onMenu : offMenu
        // Qt ignores popup() while the menu's exit transition runs (an item was just chosen): the
        // click would be lost. A press on the button that closed the open menu does not open it.
        if (menu.visible && !menu.opened) {
            reopening = closedByPress ? null : menu
            return
        }
        menu.popup(button, 0, -menu.implicitHeight - 4)
        // On its first open the menu is still short (its rows get their heights as it shows) and
        // grows down over the button: its bottom stays 4 px above the button.
        menu.y = Qt.binding(() => -menu.height - 4)
    }
    function insertLink(eventType) {
        root.insert(qsTr("Book a time with me: %1").arg(eventType.url))
    }
    BookingCall {
        id: singleUse
        onDone: answer => root.insert(qsTr("Book a time with me: %1").arg(answer.url))
        onFailed: text => root.message(text)
    }

    component EditorItem: MenuItem {
        objectName: "writeInEditorItem"
        visible: root.canUseEditor
        height: visible ? implicitHeight : 0
        enabled: !root.editorOpen
        text: qsTr("Write in %1").arg(root.editorName)
        icon.name: "square-code"
        kbd: Keymap.hint("compose.externalEditor")
        onTriggered: Qt.callLater(root.editorRequested)
    }

    component AttachFolderItem: MenuItem {
        objectName: "attachFolderItem"
        visible: root.canAttach
        height: visible ? implicitHeight : 0
        text: qsTr("Attach folder…")
        icon.name: "folder"
        onTriggered: Qt.callLater(root.attachFolderRequested)
    }
    component AttachFolderSeparator: MenuSeparator { visible: root.canAttach; height: visible ? implicitHeight : 0 }

    Menu {
        id: onMenu
        onAboutToHide: root.hiding()
        onClosed: root.closed(onMenu)
        objectName: "bookingMoreMenu"
        // Room for "Write in <editor>" and its keys.
        cardWidth: root.canUseEditor ? 264 : 232
        AttachFolderItem {}
        AttachFolderSeparator {}
        // "Insert booking link ›": the event types, or a link that books once (a submenu: the
        // pointer, Right and Enter open it; Left and Esc close it).
        Menu {
            id: linkMenu
            objectName: "bookingLinkSubmenu"
            title: qsTr("Insert booking link")
            icon.name: "link"
            enabled: BookingKit.eventTypes.some(t => t.active)
            cardWidth: 248
            MenuText { text: qsTr("Event types") }
            Repeater {
                model: BookingKit.eventTypes.filter(t => t.active)
                delegate: MenuItem {
                    required property var modelData
                    objectName: "bookingInsertLink"
                    text: modelData.title
                    meta: BookingKit.lengths(modelData.config.durations)
                    onTriggered: root.insertLink(modelData)
                }
            }
            MenuSeparator {}
            MenuItem {
                objectName: "bookingInsertSingleUse"
                text: qsTr("Single-use link…")
                icon.name: "lock"
                onTriggered: singleUse.run("singleUse", { eventType: BookingKit.eventTypes.find(t => t.active).id })
            }
        }
        MenuItem {
            objectName: "bookingShareTimesItem"
            text: qsTr("Share times…")
            icon.name: "calendar"
            enabled: BookingKit.eventTypes.some(t => t.active)
            onTriggered: Qt.callLater(root.shareTimesRequested)
        }
        MenuSeparator { visible: root.canSendLater; height: visible ? implicitHeight : 0 }
        MenuItem {
            visible: root.canSendLater
            height: visible ? implicitHeight : 0
            text: qsTr("Send later…")
            icon.name: "clock"
            onTriggered: root.sendLaterRequested()
        }
        MenuSeparator {}
        SpellingMenu { onChosen: choice => root.spellingChosen(choice) }
        MenuItem {
            id: plainOn
            objectName: "plainTextItem"
            text: qsTr("Plain text")
            checkable: true
            checked: root.plainText
            enabled: !root.editorOpen
            onTriggered: root.plainTextToggled()
        }
        MenuSeparator { visible: root.canUseEditor; height: visible ? implicitHeight : 0 }
        EditorItem {}
    }
    Menu {
        id: offMenu
        onAboutToHide: root.hiding()
        onClosed: root.closed(offMenu)
        objectName: "bookingMoreMenuOff"
        cardWidth: root.canUseEditor ? 264 : 260
        AttachFolderItem {}
        AttachFolderSeparator {}
        MenuItem {
            objectName: "bookingSetUpItem"
            text: qsTr("Set up booking…")
            icon.name: "link"
            onTriggered: Qt.callLater(root.setupRequested)
        }
        MenuText { note: true; text: qsTr("Then share your link or free times from here.") }
        MenuSeparator { visible: root.canSendLater; height: visible ? implicitHeight : 0 }
        MenuItem {
            visible: root.canSendLater
            height: visible ? implicitHeight : 0
            text: qsTr("Send later…")
            icon.name: "clock"
            onTriggered: root.sendLaterRequested()
        }
        MenuSeparator {}
        SpellingMenu { onChosen: choice => root.spellingChosen(choice) }
        MenuItem {
            id: plainOff
            objectName: "plainTextItem"
            text: qsTr("Plain text")
            checkable: true
            checked: root.plainText
            enabled: !root.editorOpen
            onTriggered: root.plainTextToggled()
        }
        MenuSeparator { visible: root.canUseEditor; height: visible ? implicitHeight : 0 }
        EditorItem {}
    }
}
