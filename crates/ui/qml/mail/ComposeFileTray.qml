import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

Item {
    id: tray
    objectName: "composeFileTray"
    property var files: []
    readonly property bool compact: Window.window ? Window.window.width < Theme.widthMedium : false
    property bool initialized: false
    function chipAt(index) { return chips.itemAt(index) }
    signal opened(int index)
    signal openExternal(int index)
    signal removed(int index)
    implicitHeight: rows.count ? flow.implicitHeight + 16 : 0
    clip: true
    Behavior on implicitHeight {
        enabled: tray.initialized && !tray.compact && Theme.motionScale > 0
        NumberAnimation { duration: 180 * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
    }

    // Preserve chips and keyboard focus when the owner replaces the draft's attachments array.
    ListModel { id: rows; dynamicRoles: true }
    function refresh() {
        const source = files ?? []
        let arriving = 0
        for (let i = 0; i < source.length; ++i) {
            const file = source[i]
            const key = String(file.id ?? file.path ?? file.name)
            let existing = i
            while (existing < rows.count && rows.get(existing).entryKey !== key) ++existing
            if (existing < rows.count) {
                if (existing !== i) rows.move(existing, i, 1)
                rows.setProperty(i, "entry", Object.assign({}, file))
            } else {
                rows.insert(i, {entryKey: key, entry: Object.assign({}, file), arrival: initialized ? arriving++ : -1})
            }
        }
        if (rows.count > source.length) rows.remove(source.length, rows.count - source.length)
    }
    onFilesChanged: if (initialized) refresh()
    Component.onCompleted: { refresh(); initialized = true }

    Flow {
        id: flow
        x: 0; y: 4
        width: parent.width
        spacing: 8
        Repeater {
            id: chips
            model: rows
            delegate: T.Control {
                id: chip
                objectName: "composeFileChip"
                required property int index
                required property int arrival
                required property var entry
                readonly property string phase: entry.state ?? entry.phase ?? "ready"
                readonly property bool busy: ["adding", "uploading", "downloading"].includes(phase)
                readonly property bool failed: ["gone", "offline", "unreadable", "failed"].includes(phase)
                readonly property bool previewable: !busy && !failed && (!entry.runsCode || entry.kind === "text" || entry.kind === "code")
                readonly property bool external: !busy && !failed && !entry.runsCode
                readonly property string fileSize: typeof entry.size === "number" ? Format.size(entry.size) : (entry.size ?? "")
                readonly property string extension: (entry.name ?? "").split(".").slice(1).pop()?.toUpperCase().slice(0, 5) ?? ""
                readonly property bool hasProgress: typeof entry.progress === "number" && entry.progress >= 0
                readonly property string meta: busy && entry.zipping
                    ? (hasProgress ? qsTr("Zipping… %1%").arg(entry.progress) : qsTr("Zipping…"))
                    : busy ? (hasProgress ? qsTr("Adding… %1%").arg(entry.progress) : qsTr("Adding…"))
                    : entry.reason || (failed ? qsTr("Unavailable") : fileSize)
                width: Math.min(flow.width, Math.min(220, Math.max(140, Math.max(nameLabel.implicitWidth, metaLabel.implicitWidth) + 88)))
                height: 44
                padding: 5
                hoverEnabled: true
                focusPolicy: Qt.StrongFocus
                Accessible.role: Accessible.ListItem
                Accessible.name: (entry.name ?? "") + ", " + meta
                Accessible.onPressAction: if (previewable) tray.opened(index)
                background: Rectangle {
                    color: chip.hovered ? Theme.surfaceCardHover : Theme.surfaceCard
                    radius: Theme.radiusMd
                    border.width: 1
                    border.color: chip.activeFocus ? Theme.accentSolid : Theme.line
                }
                transform: Translate { id: raise }
                Component.onCompleted: if (arrival >= 0 && !tray.compact) reveal.start()
                SequentialAnimation {
                    id: reveal
                    PropertyAction { target: chip; property: "opacity"; value: 0 }
                    PropertyAction { target: raise; property: "y"; value: Theme.motionScale > 0 ? 4 : 0 }
                    PauseAnimation { duration: Theme.motionScale > 0 ? 70 + Math.min(3, chip.arrival) * 35 : 0 }
                    ParallelAnimation {
                        NumberAnimation { target: chip; property: "opacity"; to: 1; duration: Theme.fade(180); easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
                        NumberAnimation { target: raise; property: "y"; to: 0; duration: 180 * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
                    }
                }
                property var contextMenu: null
                function menu() {
                    if (!contextMenu) contextMenu = menuFactory.createObject(chip)
                    return contextMenu
                }
                Component {
                    id: menuFactory
                    Menu {
                        MenuItem {
                            text: qsTr("Preview")
                            icon.name: "eye"
                            kbd: "Space"
                            enabled: chip.previewable
                            onTriggered: tray.opened(chip.index)
                        }
                        MenuItem {
                            text: qsTr("Open in app")
                            icon.name: "external"
                            kbd: Keymap.hint("attachment.openInApp")
                            enabled: chip.external
                            onTriggered: tray.openExternal(chip.index)
                        }
                        MenuItem {
                            text: qsTr("Remove")
                            icon.name: "x"
                            kbd: "Delete"
                            enabled: chip.entry.removable !== false
                            onTriggered: tray.removed(chip.index)
                        }
                    }
                }
                TapHandler {
                    acceptedButtons: Qt.RightButton
                    onTapped: point => chip.menu().popup(chip, point.position.x, point.position.y)
                }
                // Open in app is the chip's while it has the focus, before any shortcut.
                Keys.onShortcutOverride: event => event.accepted = external && Keymap.matches("attachment.openInApp", event)
                Keys.onPressed: event => {
                    const plain = event.modifiers === Qt.NoModifier || event.modifiers === Qt.KeypadModifier
                    if (plain && [Qt.Key_Return, Qt.Key_Enter, Qt.Key_Space].includes(event.key) && previewable) tray.opened(index)
                    else if (event.key === Qt.Key_Menu || (event.key === Qt.Key_F10 && event.modifiers === Qt.ShiftModifier))
                        menu().popupFromKeyboard(chip)
                    else if (Keymap.matches("attachment.openInApp", event) && external) tray.openExternal(index)
                    else if (plain && event.key === Qt.Key_Delete && entry.removable !== false) tray.removed(index)
                    else return
                    event.accepted = true
                }
                Item {
                    anchors { fill: parent; rightMargin: removeButton.visible ? removeButton.width + chip.rightPadding : 0 }
                    TapHandler {
                        acceptedButtons: Qt.LeftButton
                        onTapped: { chip.forceActiveFocus(Qt.MouseFocusReason); if (chip.previewable) tray.opened(chip.index) }
                    }
                }
                contentItem: RowLayout {
                    spacing: 5
                    Rectangle {
                        Layout.preferredWidth: 32; Layout.preferredHeight: 32
                        radius: 4
                        color: Theme.surfaceRaised
                        Image {
                            id: thumb
                            anchors.fill: parent
                            source: chip.entry.thumbnailUrl ?? ""
                            sourceSize: Qt.size(64, 64)
                            fillMode: Image.PreserveAspectCrop
                            asynchronous: true
                        }
                        Label { anchors.centerIn: parent; visible: thumb.status !== Image.Ready; style: Theme.text.caption; text: chip.extension || qsTr("File"); font.pixelSize: Theme.px(9) }
                    }
                    ColumnLayout {
                        spacing: 1
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        Label { id: nameLabel; Layout.fillWidth: true; style: Theme.text.caption; font.weight: Font.Medium; elide: Text.ElideMiddle; text: Format.fileName(chip.entry.name) }
                        Label { id: metaLabel; Layout.fillWidth: true; style: Theme.text.caption; elide: Text.ElideRight; text: chip.meta; color: chip.failed ? Theme.danger : Theme.fgSubtle }
                    }
                    IconButton {
                        id: removeButton
                        objectName: "removeDraftFile"
                        visible: chip.entry.removable !== false
                        size: "sm"; icon.name: "x"
                        text: chip.busy ? qsTr("Cancel and remove %1").arg(chip.entry.name) : qsTr("Remove %1").arg(chip.entry.name)
                        onClicked: tray.removed(chip.index)
                    }
                }
            }
        }
    }
}
