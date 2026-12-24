import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// One choice of an import (artboard MoveIn: .ob-pick): its check box, its name, what it is and a
// quiet note on the right. It is the kit's service row (ServiceList) with the check box in the
// mark column. One that is `off` cannot be chosen: its box is disabled and its text is subtle.
//     ImportRow { name: "ana@example.com"; detail: qsTr("Gmail"); meta: qsTr("Google sign-in"); on: true; onToggled: … }
ColumnLayout {
    id: root

    property string name
    property string detail
    property string meta
    property bool on: false
    property bool off: false
    // A line above: none on the first row of a group.
    property bool divider: false
    readonly property alias box: box
    signal toggled()

    Layout.fillWidth: true
    spacing: 0
    Accessible.role: Accessible.ListItem
    Accessible.name: name + ", " + detail

    Separator {
        visible: root.divider
        Layout.fillWidth: true
    }
    // .hb-service: min-height 36px; here columns 16px auto 1fr auto, gap 10px.
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumHeight: 36
        spacing: 10

        // The whole row toggles its box; a hover over it shows on the box.
        TapHandler {
            enabled: !root.off
            gesturePolicy: TapHandler.ReleaseWithinBounds
            onTapped: root.toggled()
        }
        HoverHandler {
            id: rowHover
            enabled: !root.off
            cursorShape: Qt.PointingHandCursor
        }

        Item {
            Layout.preferredWidth: 16
            Layout.preferredHeight: 16
            Checkbox {
                id: box
                anchors.centerIn: parent
                // The flow keeps the state; a click asks it to change.
                checkable: false
                checked: root.on
                enabled: !root.off
                forceState: rowHover.hovered && !hovered ? "hover" : ""
                text: root.name
                Accessible.description: root.detail
                onClicked: root.toggled()
            }
        }
        Label {
            // The name keeps at least 160 px; the detail gives way first.
            Layout.fillWidth: true
            Layout.maximumWidth: implicitWidth
            Layout.minimumWidth: Math.min(implicitWidth, 160)
            style: Theme.text.row
            font.weight: Font.Medium
            color: root.off ? Theme.fgSubtle : Theme.fg
            elide: Text.ElideMiddle
            text: root.name
        }
        Label {
            id: detail
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            style: Theme.text.caption
            lineHeight: Theme.px(18)
            color: root.off ? Theme.fgSubtle : Theme.fgMuted
            elide: Text.ElideRight
            text: root.detail
            HoverHandler { id: detailHover }
            Loader {
                active: detailHover.hovered && detail.truncated
                sourceComponent: Tooltip {
                    visible: true
                    text: detail.text
                }
            }
        }
        // .ob-pick__meta: 400 12px/16px, muted, one line.
        Label {
            visible: text !== ""
            style: Theme.text.caption
            lineHeight: Theme.px(18)
            color: Theme.fgMuted
            text: root.meta
        }
    }
}
