import QtQuick
import QtQuick.Layouts
import Hyperbox.Ui

// One Settings page: a centered column (at most 720 px of content; 48 px sides, 24 px when the
// page is narrower than 640 px), its title (24/32 at 600) and lede, then its groups 48 px apart
// (the first 40 px under the lede). `back` puts "‹ <back>" in the top padding, so the title keeps
// its height on every page. The page scrolls; `scrollTop()` goes back to the top.
//     SettingsPage { title: qsTr("Privacy"); lede: qsTr("…"); SettingGroup { … } }
Rectangle {
    id: root

    property string title
    property string lede
    property string back
    // The back button's object name and shortcut hint ("Esc"), for a page with its own Esc.
    property string backName
    property string backKbd
    // Content to the title's right, such as an account's header uses its avatar before it.
    property alias heading: headingSlot.data
    property alias header: headerSlot.data
    // Under the title and lede, 16 px down (the setup's steps).
    property alias subheader: subheaderSlot.data
    // In the lede's place, for a lede with an icon (an agent's "Connected · used just now").
    property alias ledeContent: ledeSlot.data
    default property alias groups: column.data
    // The space between the title and the first group; a page that starts with a field (the
    // Keyboard page's search) puts its own.
    property int groupsTop: 40
    readonly property alias flickable: flick
    readonly property bool narrow: width < 640

    signal backClicked()

    function scrollTop() { flick.contentY = 0 }
    // Scrolls down until `item` stands over the place of a toast.
    function clearToast(item) {
        const below = item.mapToItem(flick.contentItem, 0, item.height).y + Theme.px(104) - (flick.contentY + flick.height)
        if (below > 0) scroller.scrollBy(-below)
    }

    // The tab change (NavStack show): the header and the groups come in from 35% opacity and 4 px
    // low over duration-pop (ease-enter), from `delay`, 16 ms apart in two steps.
    function enter(delay) {
        entry.delay = delay
        entry.restart()
    }
    property real enterTime: -1
    onEnterTimeChanged: {
        const parts = [titleRow].concat(column.visibleChildren)
        for (let i = 0; i < parts.length; i++) {
            const local = enterTime < 0 ? 1 : Math.max(0, Math.min(1, (enterTime - entry.delay - Math.min(i, 2) * 16) / Theme.duration.pop))
            const t = local === 0 && enterTime >= 0 && enterTime < entry.delay + Math.min(i, 2) * 16 ? -1 : easeEnter(local)
            parts[i].opacity = t < 0 ? 0 : 0.35 + 0.65 * t
            // One Translate per part, made on its first entry and kept.
            if (parts[i].transform.length === 0) parts[i].transform = [rise.createObject(parts[i])]
            parts[i].transform[0].y = t < 0 ? 4 : 4 * (1 - t)
        }
    }
    NumberAnimation {
        id: entry
        property int delay: 0
        target: root
        property: "enterTime"
        from: 0
        to: delay + 32 + Theme.duration.pop
        duration: to
        onFinished: root.enterTime = -1
    }
    Component { id: rise; Translate {} }
    // ease-enter, cubic-bezier(0.16, 1, 0.3, 1), by bisection on x.
    function easeEnter(x) {
        if (x <= 0) return 0
        if (x >= 1) return 1
        const c = Theme.easing.enter
        let lo = 0, hi = 1, t = x
        for (let n = 0; n < 24; n++) {
            t = (lo + hi) / 2
            const bx = 3 * (1 - t) * (1 - t) * t * c[0] + 3 * (1 - t) * t * t * c[2] + t * t * t
            if (bx < x) lo = t
            else hi = t
        }
        return 3 * (1 - t) * (1 - t) * t * c[1] + 3 * (1 - t) * t * t * c[3] + t * t * t
    }

    color: Theme.pageGround

    Flickable {
        id: flick
        anchors.fill: parent
        contentWidth: width
        contentHeight: page.implicitHeight + page.y * 2
        boundsBehavior: Flickable.StopAtBounds
        clip: true

        WheelScroller { id: scroller; flickable: flick }

        ColumnLayout {
            id: page
            readonly property int side: root.narrow ? 24 : 48
            x: Math.max(side, (flick.width - width) / 2)
            // A narrow page with "‹ <back>" starts lower: the button then sits 24 px from the top,
            // on the line of the window buttons where the app draws them, not cut at the edge.
            y: root.narrow ? (root.back !== "" ? 44 : 28) : 40
            width: Math.min(720, flick.width - side * 2)
            spacing: 0

            // "‹ Accounts": in the top padding, so the title keeps its height.
            Button {
                visible: root.back !== ""
                Layout.topMargin: -34
                Layout.bottomMargin: 4
                Layout.leftMargin: -13
                objectName: root.backName
                variant: "ghost"
                size: "sm"
                leading: true
                icon.name: "chevron-left"
                kbd: root.backKbd
                text: root.back
                onClicked: root.backClicked()
            }

            RowLayout {
                id: titleRow
                Layout.fillWidth: true
                spacing: 24
                RowLayout {
                    id: headingSlot
                    visible: children.length > 0
                    spacing: 12
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 4
                    Label {
                        Layout.fillWidth: true
                        style: Theme.text.title
                        font.pixelSize: Theme.px(24)
                        lineHeight: Theme.px(32)
                        color: Theme.fg
                        wrapMode: Text.WordWrap
                        text: root.title
                        Accessible.role: Accessible.Heading
                    }
                    Label {
                        visible: root.lede !== ""
                        Layout.fillWidth: true
                        style: Theme.text.body
                        color: Theme.fgSubtle
                        wrapMode: Text.WordWrap
                        // A part may be bold (an event type's link name).
                        textFormat: Text.StyledText
                        text: root.lede
                    }
                    RowLayout {
                        id: ledeSlot
                        visible: children.length > 0
                        Layout.fillWidth: true
                        spacing: 8
                    }
                    ColumnLayout {
                        id: subheaderSlot
                        visible: children.length > 0
                        Layout.fillWidth: true
                        Layout.topMargin: 12
                        spacing: 0
                    }
                }
                RowLayout {
                    id: headerSlot
                    visible: children.length > 0
                    Layout.alignment: Qt.AlignTop
                }
            }

            ColumnLayout {
                id: column
                Layout.fillWidth: true
                Layout.topMargin: root.groupsTop
                spacing: 48
            }
        }
    }
}
