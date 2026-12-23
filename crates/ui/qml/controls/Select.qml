import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// A button that opens a list of fixed choices (.hb-select). `field` sits in forms, in the
// TextField box, with its label above and a hint or an error below; `inline` sits in a line of
// text, as the composer's From.
//     Select {
//         label: qsTr("Sync window")
//         options: [{ value: 14, label: qsTr("14 days") }, { value: 30, label: qsTr("30 days") }]
//         value: account.syncDays
//         onActivated: v => account.syncDays = v
//     }
// An option is a string or { value, label, hint, detail, icon, account, color, disabled, reason }
// (Listbox): `color` is the account mark's own color, as a calendar's; `detail` is a second line in
// the list only (the trigger shows the label).
// An option's `shown` is what the trigger shows in place of its label and hint. A list with parts
// (Listbox) also has `picked(value)` and `acted(value)`, with the list still open.
// `activated(value)` fires on a choice; the owner sets `value`. Click, Space, Enter, Alt Down, Up or
// Down open the list with the keyboard on the value; a choice or Esc gives focus back here.
T.Control {
    id: root

    // field | inline
    property string variant: "field"
    property string label
    property bool constrainInlineWidth: false
    // The label is only the accessible name (the From in the composer, a Select in a SettingRow).
    property bool hideLabel: variant === "inline"
    property var options: []
    property var value
    property string placeholder: qsTr("Choose")
    property string hint
    property string error
    // Why the Select is disabled, shown in its tooltip.
    property string tooltip
    // The list's width at the default text size (it follows the text size), at least the trigger's.
    property int listWidth: 280
    // A wider list at the end of a row opens under the trigger's right edge.
    property bool listAtEnd: false
    // The value's text style; null: the field's or the inline text.
    property QtObject valueStyle: null
    // The popup that opens in place of the Listbox (a picker with its own search, the UI font). It
    // places itself under `trigger` and calls activated(); null: the Listbox of `options`.
    property Component popup: null
    // Draws a state without input, for the gallery and the state matrix: hover | active | focus | open.
    property string forceState: ""
    readonly property alias trigger: trigger
    // The list, made on the first open and then kept: a popup makes its content when it is
    // made, and most selects are never opened. Null until then.
    readonly property T.Popup list: listLoader.item
    readonly property bool open: (list?.visible ?? false) || forceState === "open"
    // The options as the list shows them.
    readonly property var items: options.map(o => typeof o === "string" ? { value: o, label: o } : o)

    signal activated(var value)
    signal picked(var value)
    signal acted(var value)

    readonly property var current: items.find(o => o.value === value) ?? null
    readonly property string currentHint: current?.shown ? "" : current?.hint ?? ""
    readonly property bool inline: variant === "inline"
    readonly property bool showHover: enabled && (trigger.hovered || forceState === "hover")
    readonly property bool showActive: enabled && (trigger.down || forceState === "active")
    readonly property bool showFocus: enabled && (trigger.visualFocus || forceState === "focus")
    readonly property string message: error !== "" ? error : hint

    function openList() {
        if (!enabled || list?.visible) return
        listLoader.active = true
        list.open()
    }

    implicitWidth: Math.round(Math.max(implicitBackgroundWidth + leftInset + rightInset, implicitContentWidth + leftPadding + rightPadding))
    implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
    padding: 0

    // .hb-field: a column with gap 6px: the label, the box, the hint.
    contentItem: ColumnLayout {
        spacing: 6

        Label {
            visible: !root.hideLabel && root.label !== ""
            Layout.fillWidth: true
            style: Theme.text.label
            color: root.enabled ? Theme.fg : Theme.fgDisabled
            elide: Text.ElideRight
            text: root.label
            TapHandler { onTapped: trigger.forceActiveFocus(Qt.MouseFocusReason) }
        }

        T.AbstractButton {
            id: trigger
            Layout.fillWidth: !root.inline
            Layout.minimumWidth: root.constrainInlineWidth ? 0 : -1
            Layout.maximumWidth: root.constrainInlineWidth ? root.availableWidth : Number.POSITIVE_INFINITY
            implicitWidth: Math.round(Math.max(implicitBackgroundWidth + leftInset + rightInset, implicitContentWidth + leftPadding + rightPadding))
            implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
            // field: padding 0 10px 0 12px inside a 1 px border. inline: padding 0 8px with
            // margin-left −8px, so its text lines up with the text around it: the fill reaches left.
            leftInset: root.inline ? -8 : 0
            leftPadding: root.inline ? 0 : 12
            rightPadding: root.inline ? 8 : 10
            topPadding: 0
            bottomPadding: 0
            spacing: 8
            hoverEnabled: true
            focusPolicy: Qt.StrongFocus
            Accessible.role: Accessible.ComboBox
            Accessible.name: root.label
            Accessible.description: root.constrainInlineWidth
                ? [root.current?.label, root.current?.hint, root.message].filter(Boolean).join(" · ")
                : root.message

            onClicked: root.openList()
            Keys.onPressed: event => {
                const opens = event.key === Qt.Key_Return || event.key === Qt.Key_Enter
                    || event.key === Qt.Key_Up || event.key === Qt.Key_Down
                if (!opens) return
                event.accepted = true
                root.openList()
            }

            contentItem: RowLayout {
                spacing: trigger.spacing

                AccountMark {
                    visible: root.current !== null && (root.current.account ?? 0) > 0
                    tone: root.current?.account ?? 1
                    color: root.current?.color ?? "transparent"
                }
                Icon {
                    visible: root.current !== null && !(root.current.account > 0) && (root.current.icon ?? "") !== ""
                    name: root.current?.icon ?? ""
                    size: 15
                    color: root.enabled ? Theme.fgMuted : Theme.fgDisabled
                }
                // .hb-select__value: the label, then its hint 8 px after; a field fills the row.
                RowLayout {
                    Layout.fillWidth: !root.inline || root.constrainInlineWidth
                    Layout.minimumWidth: 0
                    spacing: root.inline ? 8 : 6
                    Label {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        // A field's value fills the row, so the chevron stays at the right padding
                        // for any text; with a hint, the hint fills instead.
                        Layout.maximumWidth: root.inline || root.currentHint !== "" ? Math.ceil(implicitWidth) : Number.POSITIVE_INFINITY
                        style: root.valueStyle ?? (root.inline ? Theme.text.control : root.fieldText)
                        color: !root.enabled ? Theme.fgDisabled : root.current ? Theme.fg : Theme.fgSubtle
                        elide: Text.ElideRight
                        text: root.current ? root.current.shown ?? root.current.label : root.placeholder
                    }
                    Label {
                        visible: root.currentHint !== ""
                        Layout.fillWidth: !root.inline || root.constrainInlineWidth
                        Layout.minimumWidth: 0
                        style: root.inline ? Theme.text.control : root.fieldText
                        color: root.enabled ? Theme.fgSubtle : Theme.fgDisabled
                        elide: Text.ElideRight
                        text: (root.inline ? "" : "· ") + root.currentHint
                    }
                }
                // .hb-select__chevron: turns up while the list is open.
                Icon {
                    name: "chevron-down"
                    size: 14
                    color: root.enabled ? Theme.fgSubtle : Theme.fgDisabled
                    rotation: root.open ? 180 : 0
                    Behavior on rotation {
                        RotationAnimator {
                            duration: Theme.duration.fast * Theme.motionScale
                            easing.type: Easing.BezierSpline
                            easing.bezierCurve: Theme.easing.standard
                        }
                    }
                }
            }

            background: Rectangle {
                implicitHeight: root.inline ? 28 : Theme.controlMd
                radius: Theme.radiusMd
                color: root.inline
                    ? (root.showActive || root.open ? Theme.surfaceRaisedSelected : root.showHover ? Theme.surfaceRaisedHover : "transparent")
                    : !root.enabled ? Theme.surface
                    : root.showActive ? Theme.surfaceCardPressed : root.showHover ? Theme.surfaceCardHover : "transparent"
                border.width: root.inline ? 0 : 1
                border.color: !root.enabled ? Theme.line
                    : root.error !== "" ? Theme.danger
                    : root.open ? Theme.accentSolid
                    : root.showHover ? Theme.controlHover
                    : Theme.lineStrong
                StateFade on color { instant: () => root.showHover || root.showActive || root.open }
                StateFade on border.color { instant: () => root.showHover || root.open }

                FocusRing {
                    visible: root.showFocus
                    radius: Theme.radiusMd
                }
            }

            Tooltip {
                visible: root.tooltip !== "" && trigger.hovered
                text: root.tooltip
            }
        }

        Label {
            visible: !root.inline && root.message !== ""
            Layout.fillWidth: true
            style: Theme.text.caption
            color: !root.enabled ? Theme.fgDisabled : root.error !== "" ? Theme.danger : Theme.fgMuted
            wrapMode: Text.Wrap
            text: root.message
            Accessible.role: root.error !== "" ? Accessible.AlertMessage : Accessible.StaticText
        }
    }

    // .hb-select--field: the row text, 13/18.
    readonly property QtObject fieldText: Theme.text.row

    // 4 px under the trigger, its left edge on the trigger's box, at least as wide.
    Loader {
        id: listLoader
        active: false
        sourceComponent: root.popup ?? listbox
    }
    Component {
        id: listbox
        Listbox {
            parent: trigger
            x: root.listAtEnd ? trigger.width - width : trigger.leftInset
            y: trigger.height + Theme.space1
            width: Math.max(Theme.px(root.listWidth), trigger.width - trigger.leftInset)
            options: root.options
            value: root.value
            label: root.label
            onChosen: v => {
                trigger.forceActiveFocus(Qt.PopupFocusReason)
                root.activated(v)
            }
            onPicked: v => root.picked(v)
            onActed: v => root.acted(v)
            onDismissed: move => {
                trigger.forceActiveFocus(Qt.PopupFocusReason)
                if (move !== 0) trigger.nextItemInFocusChain(move > 0).forceActiveFocus(move > 0 ? Qt.TabFocusReason : Qt.BacktabFocusReason)
            }
        }
    }

    // Alt Down opens the list, as on a desktop combo box.
    Shortcut {
        sequence: "Alt+Down"
        enabled: trigger.activeFocus
        onActivated: root.openList()
    }
}
