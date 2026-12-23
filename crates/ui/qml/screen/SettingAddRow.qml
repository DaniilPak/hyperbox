import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// The last row of a list card that adds an item ("Add account", "New event type"): a plus in the
// card's 32 px leading slot and the label on the name edge, 44 px high, an inset line above.
// `icon.name` takes another icon for a row that shows more ("Show all activity": clock).
T.AbstractButton {
    id: root

    // The inset line above the row: none on the card's first row.
    property bool divider: parent ? parent.visibleChildren[0] !== root : true

    Layout.fillWidth: true
    implicitHeight: 44
    hoverEnabled: true
    focusPolicy: Qt.StrongFocus
    Accessible.role: Accessible.Button
    Accessible.name: text

    background: Item {
        Rectangle {
            visible: root.divider
            anchors { top: parent.top; left: parent.left; right: parent.right; leftMargin: 16; rightMargin: 16 }
            height: 1
            color: Theme.lineStrong
        }
        Rectangle {
            anchors { fill: parent; margins: 4 }
            radius: Theme.radiusMd
            color: root.down ? Theme.surfaceCardPressed : root.hovered ? Theme.surfaceCardHover : "transparent"
            StateFade on color { instant: () => root.hovered || root.down }
            FocusRing { visible: root.visualFocus; radius: Theme.radiusMd }
        }
    }

    contentItem: RowLayout {
        spacing: 0
        Item {
            Layout.leftMargin: 16
            Layout.preferredWidth: 32
            Layout.fillHeight: true
            Icon {
                anchors.centerIn: parent
                name: root.icon.name !== "" ? root.icon.name : "plus"
                size: 15
                color: root.enabled ? Theme.fgSubtle : Theme.fgDisabled
            }
        }
        Label {
            Layout.leftMargin: 12
            Layout.fillWidth: true
            style: Theme.text.label
            color: !root.enabled ? Theme.fgDisabled : root.hovered ? Theme.fg : Theme.fgMuted
            text: root.text
        }
    }
}
