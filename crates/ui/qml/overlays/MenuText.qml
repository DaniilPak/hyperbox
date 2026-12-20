import QtQuick
import Hyperbox.Ui

// A row of a Menu that is not an item; the keys skip it.
//     MenuText { text: qsTr("3 selected") }                                  // the title, first
//     MenuText { note: true; text: qsTr("Hyperbox must be open at that time.") }  // a note, last
// .hb-menu__title: 500 12px/16px fg-subtle; .hb-menu__note: 400 12px/16px, it wraps. Both have
// padding 6px 8px 4px. A title that the menu cuts shows its whole text on hover, as a cut item does.
Label {
    id: control
    property bool note: false

    // The menu's width, as a binding. T.Menu sets an item's width but leaves it unset for Qt, and a
    // Text with an unset width does not elide: after a font change the title drew past the menu.
    width: ListView.view ? ListView.view.width : implicitWidth

    leftPadding: 8
    rightPadding: 8
    topPadding: 6
    bottomPadding: 4
    style: note ? Theme.text.caption : Theme.text.labelSm
    color: Theme.fgSubtle
    wrapMode: note ? Text.WordWrap : Text.NoWrap
    elide: note ? Text.ElideNone : Text.ElideRight
    Accessible.role: Accessible.StaticText
    Accessible.name: text

    HoverHandler { id: hover }
    // Beside the row, as MenuItem's tooltip: on the menu's left when it is near the window's right edge.
    Tooltip {
        id: fullText
        parent: control.parent
        visible: control.truncated && hover.hovered
        readonly property bool flip: control.mapToItem(null, control.width + Theme.space3 + width, 0).x > (control.Window.width - Theme.space2)
        x: flip ? control.x - width - Theme.space3 : control.x + control.width + Theme.space3
        y: control.y + Math.round((control.height - height) / 2)
        text: control.text
    }
    readonly property alias fullTextTooltip: fullText
}
