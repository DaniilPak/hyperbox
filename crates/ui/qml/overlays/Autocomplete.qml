import QtQuick
import QtQuick.Templates as T
import Hyperbox.Ui

// Suggestions in a list under a text field (.hb-autocomplete): the people in the composer's To.
//     Autocomplete {
//         parent: toField; x: 72; y: toField.height + Theme.space1; width: 320
//         visible: suggestions.length > 0 && !dismissed
//         items: suggestions          // [{ label, address (or hint, or email), account }]
//         query: toInput.text
//         currentIndex: active
//         onPicked: index => accept(index)
//     }
// The focus stays in the field, which moves `currentIndex` with Up and Down; the owner opens and
// closes the list. A click picks an option (`picked(index)`). Options are 44 px people with the
// typed text marked; the keyboard's option has the palette's look, a pointer hover only fills.
// While the text changes, the options change at once, with no motion.
T.Popup {
    id: control

    property var items: []
    property string query
    property int currentIndex: 0
    property string label: qsTr("Suggested people")

    signal picked(int index)

    implicitWidth: Theme.px(280)
    implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
    padding: 4
    focus: false
    closePolicy: T.Popup.NoAutoClose

    contentItem: ListView {
        id: list
        implicitHeight: Math.min(contentHeight, 320 - control.topPadding - control.bottomPadding)
        model: control.items
        currentIndex: control.currentIndex
        interactive: contentHeight > height
        clip: interactive
        boundsBehavior: Flickable.StopAtBounds
        reuseItems: true
        transformOrigin: Item.TopLeft
        Accessible.role: Accessible.List
        Accessible.name: control.label

        delegate: ListOption {
            required property var modelData
            required property int index
            width: ListView.view.width
            text: modelData.label
            // A person without a name is labelled by the address: it shows once, still as a person.
            address: modelData.address ?? (modelData.hint || modelData.email) ?? ""
            account: modelData.account ?? 0
            query: control.query
            current: index === control.currentIndex
            onClicked: control.picked(index)
        }
    }

    background: Surface {
        level: Theme.shadow.popover
        radius: Theme.radiusLg
        color: Theme.surfaceRaised
        transformOrigin: Item.TopLeft
    }

    // The menu motion, when the list opens; never while its options change.
    enter: Transition {
        PopIn { target: control.background }
        PopIn { target: control.contentItem; restY: control.topPadding }
    }
    exit: Transition {
        PopOut { target: control.background }
        PopOut { target: control.contentItem }
    }
}
