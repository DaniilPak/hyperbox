import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// The thread pane's own buttons, at its left in every state of the pane (artboard LayoutPane): it
// closes, or it goes back to the list when it has the list's place, and Full view turns on or off.
//     PaneButtons { closable: true; fullViewAvailable: true; onLeaveClicked: shell.closePane() }
RowLayout {
    id: root

    // The pane has the list's place: the first button goes back to the list.
    property bool back: false
    property bool closable: false
    property bool fullViewAvailable: false
    property bool fullView: false
    readonly property bool shown: back || closable || fullViewAvailable

    // Close or Back.
    signal leaveClicked()
    signal fullViewToggled()

    visible: shown
    spacing: 2

    IconButton {
        visible: root.back || root.closable
        size: "sm"
        icon.name: root.back ? "chevron-left" : "x"
        text: root.back ? qsTr("Back to list") : qsTr("Close pane")
        kbd: root.back ? "Esc" : Keymap.hint("mail.togglePane")
        onClicked: root.leaveClicked()
    }
    IconButton {
        visible: root.fullViewAvailable
        size: "sm"
        icon.name: root.fullView ? "minimize" : "maximize"
        text: root.fullView ? qsTr("Exit full view") : qsTr("Full view")
        kbd: Keymap.hint("mail.toggleFullView")
        onClicked: root.fullViewToggled()
    }
}
