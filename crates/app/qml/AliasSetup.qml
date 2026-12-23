import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox
import Hyperbox.Ui

// The setup of an inbox's first alias (docs/adr/0030): one page that says what an alias is, then
// Hyperbox checks the inbox by itself (it sends a code there and reads it), then the alias. The
// person sees it once. It never asks for the code.
//     AliasSetup { id: setup; onBegan: address => …; onDone: address => … }
//     setup.start({ account: …, address: …, origin: "message", person: "City Flats" })
// `origin`: message, reply or settings: the words, and where the last button leads. Esc and the
// close button leave at any time: the check goes on, and mail from the alias waits in the Outbox.
T.Popup {
    id: root

    property var account: ({ id: -1, address: "" })
    property string origin: "message"
    property string person
    // The account has the alias from now on; the person can already write from it.
    signal began(string address)
    // The person saw that the alias is ready, and closes.
    signal done(string address)

    readonly property bool reply: origin === "reply"
    readonly property bool fromSettings: origin === "settings"
    // Writable for captures: a slow or a lost check takes minutes.
    property var view: calls.view(account.id)

    // Before the service has the alias: "" (the intro), asked, or the word of what went wrong.
    property string stage: ""
    property bool planned: false
    readonly property string page: planned ? (["slow", "lost", "offline", "problem", "yours", "ready"].includes(view.step) ? view.step : "check")
        : stage === "" ? "intro" : stage === "asked" ? "check" : stage === "offline" ? "notNow" : "notMade"

    readonly property alias scene: scene
    readonly property alias action: action
    readonly property alias other: other
    readonly property alias closeButton: closeButton
    readonly property alias titleLabel: titleLabel

    function start(options) {
        account = options.account
        origin = options.origin
        person = options.person ?? ""
        stage = ""
        planned = options.resume ?? false
        calls.run("suggest", { account: account.id })
        open()
        // The person knows what an alias is: another inbox needs its check only.
        if (!planned && calls.known) begin()
    }
    function begin() {
        stage = "asked"
        const id = account.id
        calls.run("begin", { account: id, note: person }, (error, alias) => {
            if (account.id !== id) return
            if (error !== "") return stage = error
            planned = true
            root.began(alias.address)
        })
    }
    function finish() {
        const address = view.address
        const ready = page === "ready"
        close()
        if (ready) done(address)
    }
    function act() {
        // A press meant for the page before does not act on this one.
        if (settling.running) return
        if (page === "intro") return begin()
        if (page === "notMade") return begin()
        if (page === "lost" || page === "problem") return calls.run("retry", { account: account.id })
        finish()
    }

    AliasCalls { id: calls }
    Timer { id: settling; interval: 300 }

    readonly property string backText: fromSettings ? qsTr("Close") : reply ? qsTr("Back to my reply") : qsTr("Back to my message")
    readonly property string waits: fromSettings ? "" : " " + (reply ? qsTr("Hyperbox does not send your reply until you choose.") : qsTr("Hyperbox does not send your message until you choose."))
    // The words and the picture of each page.
    readonly property var words: {
        switch (page) {
        case "intro": return reply
            ? { title: qsTr("Answer from an alias"), text: qsTr("%1 has your real address. From now on, they get a different one.").arg(person), action: qsTr("Next") }
            : { title: qsTr("Hide your address"), action: qsTr("Next"),
                text: fromSettings ? qsTr("An alias is a second address. Give it to a shop. You still get their mail.")
                    : person ? qsTr("An alias is a second address. %1 sees it. You still get their mail.").arg(person)
                    : qsTr("An alias is a second address. They see it. You still get their mail.") }
        case "check": return { title: qsTr("Checking your inbox"), text: qsTr("Hyperbox sent a code to %1 and reads it for you.").arg(account.address), wait: true }
        case "yours": return { title: qsTr("This inbox is yours"), text: qsTr("You do this only once."), checked: true }
        case "slow": return { title: qsTr("Your mail is slow right now"), text: qsTr("Hyperbox makes the alias when the code arrives. You do not have to wait here."), action: backText, quiet: true }
        case "lost": return { title: qsTr("Hyperbox could not check your inbox"), text: qsTr("The code did not arrive.") + waits, action: qsTr("Try again"), other: backText }
        case "offline": return { title: qsTr("You are offline"), action: backText, quiet: true,
            text: fromSettings ? qsTr("Hyperbox makes the alias when you are online.")
                : qsTr("Hyperbox makes the alias when you are online. If you press Send, your message waits in the Outbox.") }
        case "problem": return { title: qsTr("Hyperbox could not make the alias"), text: qsTr("Try again in a few minutes.") + waits, action: qsTr("Try again"), other: backText }
        case "notNow": return { title: qsTr("You are offline"), text: qsTr("Hyperbox can make an alias when you are online."), action: backText, quiet: true }
        case "notMade": return { title: qsTr("Hyperbox could not make the alias"), text: qsTr("Try again in a few minutes."), action: qsTr("Try again"), other: backText }
        default: return { title: qsTr("Your alias is ready"), action: fromSettings ? qsTr("Done") : backText,
            text: fromSettings ? qsTr("It is copied. Give it to a shop or a site. Too much mail? Turn it off here.")
                : reply ? qsTr("Your reply comes from this address. Too much mail? Turn it off in account settings.")
                : person ? qsTr("%1 sees only this address. Too much mail? Turn it off in account settings.").arg(person)
                : qsTr("Your message comes from this address. Too much mail? Turn it off in account settings.") }
        }
    }

    onPageChanged: {
        settling.restart()
        if (visible) Qt.callLater(focusPage)
        if (visible) card.Accessible.announce(words.title)
    }
    function focusPage() {
        if (visible) (action.visible ? action : closeButton).forceActiveFocus(Qt.PopupFocusReason)
    }
    onOpened: focusPage()

    parent: T.Overlay.overlay
    // Centered, and a little above the middle as the other modal layers. A modal places itself
    // (docs/adr/0003).
    x: Math.round(((parent ? parent.width : 0) - width) / 2)
    y: Math.max(0, Math.round(((parent ? parent.height : 0) - height) * 0.45))
    implicitWidth: Theme.px(400)
    implicitHeight: implicitContentHeight
    padding: 0
    modal: true
    focus: true
    T.Overlay.modal: Scrim {}

    contentItem: T.Control {
        id: card
        implicitHeight: Math.round(implicitContentHeight + topPadding + bottomPadding)
        topPadding: 12
        bottomPadding: 20
        leftPadding: 20
        rightPadding: 20
        transformOrigin: Item.Center
        Accessible.role: Accessible.Dialog
        Accessible.name: root.words.title
        Accessible.description: root.words.text

        background: Surface {
            level: Theme.shadow.popover
            radius: Theme.radiusXl
            color: Theme.surfaceRaised
        }

        contentItem: ColumnLayout {
            spacing: 0

            AliasScene {
                id: scene
                Layout.alignment: Qt.AlignHCenter
                Layout.preferredWidth: 272
                Layout.preferredHeight: 255
                mode: root.page === "intro" ? "plan" : root.page === "ready" ? "ready" : root.page === "check" ? "check"
                    : root.page === "yours" ? "yours" : "wait"
                address: root.account.address
                alias: root.planned ? root.view.address : root.view.next?.address ?? ""
                seenBy: root.person ? qsTr("%1 sees").arg(root.person) : root.fromSettings ? qsTr("A shop sees") : qsTr("They see")
            }
            // One height for every page, so nothing moves when the words change.
            ColumnLayout {
                id: textBlock
                Layout.fillWidth: true
                Layout.topMargin: 8
                Layout.minimumHeight: Theme.px(100)
                Layout.maximumHeight: Theme.px(100)
                spacing: 4
                Label {
                    id: titleLabel
                    Layout.fillWidth: true
                    horizontalAlignment: Text.AlignHCenter
                    style: Theme.text.title
                    elide: Text.ElideRight
                    text: root.words.title
                }
                BalancedLabel {
                    Layout.alignment: Qt.AlignHCenter | Qt.AlignTop
                    maximumWidth: Theme.px(348)
                    horizontalAlignment: Text.AlignHCenter
                    style: Theme.text.body
                    color: Theme.fgMuted
                    text: root.words.text
                }
                Item { Layout.fillHeight: true }
            }
            // The buttons, or how the check goes, in one place.
            Item {
                Layout.fillWidth: true
                Layout.topMargin: 12
                implicitHeight: action.implicitHeight
                RowLayout {
                    anchors.centerIn: parent
                    spacing: 8
                    visible: !!root.words.action
                    Button {
                        id: other
                        visible: !!root.words.other
                        size: "lg"
                        onCard: true
                        text: root.words.other ?? ""
                        onClicked: root.finish()
                    }
                    Button {
                        id: action
                        visible: !!root.words.action
                        Layout.minimumWidth: other.visible ? 0 : Theme.px(300)
                        size: "lg"
                        onCard: true
                        variant: root.words.quiet ? "secondary" : "primary"
                        text: root.words.action ?? ""
                        onClicked: root.act()
                        Keys.onReturnPressed: root.act()
                        Keys.onEnterPressed: root.act()
                    }
                }
                RowLayout {
                    anchors.centerIn: parent
                    spacing: 8
                    visible: !root.words.action
                    Spinner { visible: !!root.words.wait && root.visible; size: 16; decorative: true }
                    Icon { visible: !!root.words.checked; name: "check"; size: 16; color: Theme.fg }
                    Label {
                        style: Theme.text.label
                        color: root.words.checked ? Theme.fg : Theme.fgMuted
                        text: root.words.checked ? qsTr("Inbox checked") : qsTr("Waiting for the code")
                    }
                }
            }
        }

        // New words come in as one; the button never waits for them.
        Connections {
            target: root
            function onPageChanged() { if (root.visible && Theme.motionScale > 0) wordsIn.restart() }
        }
        ParallelAnimation {
            id: wordsIn
            OpacityAnimator { target: textBlock; from: 0; to: 1; duration: Theme.duration.slow * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
        }

        IconButton {
            id: closeButton
            parent: card
            anchors { top: parent.top; right: parent.right; topMargin: 12; rightMargin: 12 }
            size: "sm"
            onCard: true
            icon.name: "x"
            text: qsTr("Close")
            kbd: "Esc"
            onClicked: root.close()
        }
    }

    enter: Transition { PopIn { target: card; fromY: 8; duration: Theme.duration.slow } }
    exit: Transition { PopOut { target: card } }
}
