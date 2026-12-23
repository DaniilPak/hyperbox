import QtQuick
import QtQuick.Templates as T
import Hyperbox
import Hyperbox.Ui

// The window buttons where the app draws them (Platform.appWindowButtons: Windows and Linux, with
// the title bar hidden): minimize, maximize or restore, and close at the window's top-right corner,
// drawn as Windows 11 draws its own. They sit in the header of the pane at that corner, which keeps
// their width free (WindowFrame.buttonsRoom). Windows treats the maximize button as its own
// (`cpp/window_chrome_windows.cpp`), so its Snap Layouts flyout opens over it. Main places this at
// the window's top-right corner.
Item {
    id: root

    required property Window window
    // The ground around the islands: the buttons sit inside the top-right island. A maximized
    // window fills the corner with them, so a pointer thrown to the screen's corner hits close.
    property real inset: 0
    // The top-right island's corner, which the close button's red follows.
    property real cornerRadius: 0

    // Windows 11's caption button width; the height is a header row's.
    readonly property real buttonWidth: 46
    readonly property real rowHeight: 48
    // The middle of the header's action row below, from the window's top: the glyphs sit on it,
    // in line with the header's own buttons.
    property real center: inset + rowHeight / 2

    readonly property bool maximized: window.visibility === Window.Maximized
    readonly property real edge: maximized ? 0 : inset
    // Each button: the row around the glyphs, from the island's top at the least. A maximized
    // window's buttons reach the screen's top edge.
    readonly property real buttonTop: maximized ? 0 : Math.max(inset, center - rowHeight / 2)
    readonly property real buttonBottom: Math.max(inset, center - rowHeight / 2) + rowHeight
    readonly property bool dimmed: !window.active

    // The item covers the ground beside the top-right island too; the buttons sit in the island.
    implicitWidth: buttonWidth * 3 + inset
    implicitHeight: buttonBottom

    // Where Windows answers "maximize button" (its hit test), in the window's coordinates.
    readonly property rect maximizeArea: visible
        ? Qt.rect(x + buttons.x + maximize.x, y + maximize.y, maximize.width, maximize.height)
        : Qt.rect(0, 0, 0, 0)
    onMaximizeAreaChanged: Platform.placeMaximizeButton(maximizeArea.x, maximizeArea.y, maximizeArea.width, maximizeArea.height)

    // Windows' caption glyphs (Segoe Fluent Icons on Windows 11, Segoe MDL2 Assets on Windows 10),
    // the shapes every Windows app shows. Elsewhere (Linux) the buttons draw them.
    readonly property string glyphFont: ["Segoe Fluent Icons", "Segoe MDL2 Assets"].find(f => Qt.fontFamilies().includes(f)) ?? ""

    component CaptionButton: T.AbstractButton {
        id: button
        // The close button turns red on hover, as Windows draws it.
        property bool close: false
        property real cornerRadius: 0
        // The glyph's code point in the caption font.
        property string symbol
        // The glyph drawn where the font is missing.
        default property alias drawn: glyphBox.data

        y: root.buttonTop
        width: root.buttonWidth + (close ? root.inset - root.edge : 0)
        height: root.buttonBottom - root.buttonTop
        hoverEnabled: true
        focusPolicy: Qt.NoFocus
        Accessible.name: text

        readonly property bool lit: hovered || pressed
        // The header's icon colors (IconButton): muted at rest, full on hover; white on the red.
        // A window in the background dims them to the disabled color, as Windows dims its own:
        // they are not text, and the dim shows the state.
        property color ink: close && lit ? Oklch.color(1, 0, 0)
            : lit ? Theme.fg
            : root.dimmed ? Theme.fgDisabled : Theme.fgMuted
        StateFade on ink { instant: () => button.lit }

        // The hover fills the row, and the corner too while the window is maximized. The fills are
        // a step stronger than an icon button's: Windows' caption hover is about 6 % of the text
        // color, and its press is lighter than its hover.
        background: Rectangle {
            topRightRadius: button.cornerRadius
            color: !button.lit ? "transparent"
                // Windows' own close red, not a theme color: every Windows app shows it.
                : button.close ? (button.pressed ? Oklch.color(0.58, 0.17, 31) : Oklch.color(0.53, 0.19, 31))
                : button.pressed ? Theme.surfaceHover : Theme.surfacePressed
            StateFade on color { instant: () => button.lit }
        }
        contentItem: Item {
            Item {
                id: glyphBox
                width: 10
                height: 10
                x: Math.round((root.buttonWidth - width) / 2)
                y: Math.round(root.center - root.buttonTop - height / 2)
                Text {
                    visible: root.glyphFont !== ""
                    anchors.centerIn: parent
                    font.family: root.glyphFont
                    font.pixelSize: 10
                    // Grayscale, as Windows draws its caption glyphs (no ClearType color fringes);
                    // three still glyphs cost nothing.
                    renderType: Text.CurveRendering
                    color: button.ink
                    text: button.symbol
                }
            }
        }
    }

    Row {
        id: buttons
        anchors { top: parent.top; right: parent.right; rightMargin: root.edge }

        CaptionButton {
            id: minimize
            text: qsTr("Minimize")
            onClicked: root.window.showMinimized()
            symbol: "\uE921"
            Rectangle { visible: !root.glyphFont; y: 5; width: 10; height: 1; color: minimize.ink }
        }
        CaptionButton {
            id: maximize
            text: root.maximized ? qsTr("Restore down") : qsTr("Maximize")
            onClicked: root.maximized ? root.window.showNormal() : root.window.showMaximized()
            symbol: root.maximized ? "\uE923" : "\uE922"
            Rectangle {
                visible: !root.glyphFont && !root.maximized
                anchors.fill: parent
                radius: 1
                color: "transparent"
                border { width: 1; color: maximize.ink }
            }
            // Restore: a square with a second one behind it.
            Item {
                visible: !root.glyphFont && root.maximized
                anchors.fill: parent
                Rectangle { x: 2; width: 7; height: 1; color: maximize.ink }
                Rectangle { x: 9; y: 1; width: 1; height: 7; color: maximize.ink }
                Rectangle {
                    y: 2
                    width: 8
                    height: 8
                    radius: 1
                    color: "transparent"
                    border { width: 1; color: maximize.ink }
                }
            }
        }
        CaptionButton {
            id: close
            close: true
            // The island's corner, while the row starts at the island's top.
            cornerRadius: root.maximized || root.buttonTop > root.inset ? 0 : root.cornerRadius
            text: qsTr("Close")
            onClicked: root.window.close()
            symbol: "\uE8BB"
            Repeater {
                model: root.glyphFont ? [] : [45, -45]
                Rectangle {
                    required property real modelData
                    anchors.centerIn: parent
                    width: 13
                    height: 1
                    rotation: modelData
                    antialiasing: true
                    color: close.ink
                }
            }
        }
    }
}
