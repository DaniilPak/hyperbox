import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// The composer: From, the recipients, Subject, the formatted body, the files and the Send menu.
// The ComposeSheet shows it over the app; the app's compose window shows it as a window of its own
// (`windowed`: no shadow, no radius, the body takes the free height, no pop-out button).
// The owner keeps the draft: the form shows it and reports each action. In To, typing shows the
// owner's `suggestions` under the field; Up and Down move the active one at once; Enter, Tab or a
// comma accepts it. Backspace in the empty field selects the last recipient and a second press
// removes it. Ctrl Enter sends, unless a recipient is invalid: then that recipient is selected
// instead. Ctrl Shift Enter pops it out. Send is a SendButton: Ctrl Shift L opens Send later; a
// reply (`canSendAndArchive`) also has Send and archive, Ctrl Alt Enter. A reply or a forward
// (`modes`) shows the reply box's mode switch in place of the title: Reply, Reply all, Reply to
// list, Forward; a choice sends `modeChosen(mode)`.
T.Control {
    id: control

    property string title: qsTr("New message")
    // The modes a reply or a forward can switch to ([{ value, label, disabled, reason }]: two or
    // more show the switch) and its mode.
    property var modes: []
    property string mode
    readonly property alias modeSwitch: modeSwitch
    signal modeChosen(string mode)
    // "Draft saved", "Saving…".
    property bool statusError: false
    property string status: qsTr("Draft saved")
    // The addresses to send from, [{ name, address, tone }] (each account's address and aliases,
    // `name` the one people see), and the address the message is from. From is an inline Select;
    // a choice sends `fromChanged(address)`.
    property var accounts: []
    readonly property alias fromSelect: fromSelect
    property string fromAddress
    readonly property alias recipientEditor: fields
    property alias recipients: fields.recipients
    property alias selectedRecipient: fields.selectedRecipient
    property alias recipientText: fields.toText
    property alias suggestions: fields.suggestions
    property alias activeSuggestion: fields.activeSuggestion
    property alias subject: subjectInput.text
    // The HTML the body opens with (the editor's HTML). The app loads drafts with bodyEditor.load.
    property string body
    onBodyChanged: bodyEdit.load(body, "")
    // Plain text mode: no formats and no formatting bar.
    property alias plainText: bodyEdit.plainText
    // The formatting bar under the body; the Formatting button shows and hides it.
    property bool formatBarShown: true
    // Clipboard HTML → the editor's HTML (RichTextArea.cleanHtml).
    property alias cleanHtml: bodyEdit.cleanHtml
    // The app's spell checker (SpellCheck.engine); null: no spell check.
    property QtObject spelling: null
    readonly property alias spellCheck: spellCheck
    // [{ name, size, image, phase, progress }], as Attachment.
    property var attachments: []
    property bool sending: false
    // The parts that the app has: false hides the control (and its keys) until it is built.
    property bool canAttach: true
    // Returns true only when clipboard file URLs or an image were consumed.
    property var pasteAttachment: null
    readonly property bool attachmentDropActive: dropTarget.active
    function attachmentChipAt(index) { return fileTray.chipAt(index) }
    signal filesDropped(var urls)
    // Image files dropped on the text, at the body's text `position`.
    signal imagesDropped(var urls, int position)
    signal attachmentOpened(int index)
    signal attachmentOpenExternal(int index)

    // The person's snippets, [{ name, hint }]: ";" at the start of a word or Ctrl ; in the body
    // opens them (SnippetPicker). A choice: put snippet `index` in place of the body's text from
    // `from` to `to`.
    property var snippets: []
    readonly property alias snippetPicker: snippetPicker
    signal snippetChosen(int index, int from, int to)

    property bool canSend: true
    property bool canSendLater: true
    property bool canSendAndArchive: false
    property bool canPopOut: true
    property alias canAddCc: fields.canAddCc
    // A reply's quote or a forward's message waits folded under the text ("•••"): `quoteOpened`
    // asks to put it in the text. `quoteLabel` is the button's name.
    property bool quoteFolded: false
    property string quoteLabel: qsTr("Show quoted text")
    signal quoteOpened()
    // The signature: the app's block (a Component), under the person's text and above the folded
    // quote, or after the quote (`signatureBelow`). It is not text in the editor.
    property Component signatureBlock: null
    property bool signatureBelow: false
    readonly property alias signatureItem: signatureLoader.item
    // Where the window's toasts show: over the text, above the formatting bar and the footer.
    readonly property alias toastArea: draftScroll

    readonly property alias toInput: fields.toInput
    readonly property alias bodyEditor: bodyEdit
    readonly property alias invalidRecipient: fields.invalidRecipient
    readonly property alias suggesting: fields.suggesting

    signal sendClicked()
    signal sendLaterChosen(date when)
    signal sendAndArchiveClicked()
    signal discardClicked()
    // The "…" button and its menu (Insert booking link, Share times): shown when the app has them.
    property bool canMore: false
    signal moreClicked(Item anchor)
    readonly property alias moreButton: sheetMore
    // The text written in the person's own editor: Ctrl Shift E asks for it.
    property bool canUseEditor: false
    signal editorRequested()
    // A banner at the top of the body (the text in another editor, or why it could not open):
    // its text, tone and icon, and its one action.
    property string notice
    property string noticeTone
    property string noticeIcon: "square-code"
    property string noticeAction
    signal noticeActionClicked()
    readonly property alias noticeBanner: noticeBanner
    // The text is written elsewhere: it shows, muted, and takes no typing.
    property bool bodyLocked: false
    // Send was pressed and the app has not taken the message yet: no input reaches the form, and
    // its look stays as it was (unlike bodyLocked), so what folds away is what was sent. Keys go to
    // a sink that drops them, as the editor would; the focus comes back when it ends.
    property bool inert: false
    // The item that had the focus when the form went inert.
    property Item heldFocus: null
    readonly property bool focusHeld: heldFocus !== null && inertKeys.activeFocus
    onInertChanged: {
        if (inert) {
            for (let item = Window.activeFocusItem; item; item = item.parent) {
                if (item !== control) continue
                heldFocus = Window.activeFocusItem
                inertKeys.forceActiveFocus()
                return
            }
        } else if (heldFocus) {
            const back = heldFocus
            heldFocus = null
            if (inertKeys.activeFocus) back.forceActiveFocus()
        }
    }
    // Why Send waits, as its tooltip; Send is disabled while it is set.
    property string sendReason
    // Puts plain `text` at the body's caret; links stay links.
    function insertText(text) { bodyEdit.insertText(text) }
    // Replaces the text from `start` to `end` with plain `text`: a block that changes as it is
    // made (Share times). The body's caret position, for where that block starts.
    function replaceText(start, end, text) { bodyEdit.replaceText(start, end, text) }
    function caret() { return bodyEdit.cursorPosition }
    signal attachClicked()
    signal popOutClicked()
    signal fromChanged(string address)
    signal ccClicked()
    signal bccClicked()
    signal recipientRemoved(int index)
    // Enter or a comma with no list: the typed address.
    signal recipientEntered(string text, string field)
    signal suggestionAccepted(int index, string field)
    signal attachmentRemoved(int index)

    // Send, Send later (`at`: the time) and Send and archive check the recipients first. True when
    // the send goes.
    function send(at, archive) {
        if (!canSend || sendReason !== "" || inert) return false
        fields.commitPending()
        if (fields.selectInvalid()) return false
        if (at) sendLaterChosen(at)
        else if (archive) sendAndArchiveClicked()
        else sendClicked()
        return true
    }
    function openSendMenu() { sendButton.openMenu(true) }
    readonly property alias sendButton: sendButton
    // A new message starts in To; a draft with recipients starts at the end of its text.
    function focusFirst() {
        spellCheck.ignored = []
        if (recipients.length === 0) {
            fields.toInput.forceActiveFocus()
        } else {
            bodyEdit.forceActiveFocus()
            bodyEdit.cursorPosition = bodyEdit.length
        }
    }
    // In its own window: flat, and the body takes the height the window gives it.
    property bool windowed: false
    // The height the sheet has around it: the body grows up to 360 px within it.
    property real roomHeight: 800
    // The close button, and Esc in a window (the sheet closes on Esc itself).
    signal closeClicked()

    implicitHeight: Math.round(Math.max(implicitBackgroundHeight + topInset + bottomInset, implicitContentHeight + topPadding + bottomPadding))
    padding: 0
    transformOrigin: Item.Top
    Accessible.role: Accessible.Dialog
    Accessible.name: control.title

    // Esc: the drop target first, then the window's form closes.
    Keys.onPressed: event => {
        if (event.key === Qt.Key_Escape && dropTarget.active)
            dropTarget.cancel()
        else if (event.key === Qt.Key_Escape && control.windowed && event.modifiers === Qt.NoModifier)
            control.closeClicked()
        else
            return
        event.accepted = true
    }
    // The composer's keys (the keymap's compose.*) while the focus is in the form. Shortcuts, not
    // a key handler: a field takes every key that types a character first, and Alt S typed an "s".
    readonly property bool keysOn: !inert && visible && holdsFocus(Window.activeFocusItem)
    function holdsFocus(item) {
        for (let i = item; i; i = i.parent)
            if (i === control) return true
        return false
    }
    KeyAction { action: "compose.attach"; enabled: control.keysOn && control.canAttach; onActivated: control.attachClicked() }
    KeyAction { action: "compose.externalEditor"; enabled: control.keysOn && control.canUseEditor; onActivated: control.editorRequested() }
    KeyAction { action: "compose.sendLater"; enabled: control.keysOn && control.canSendLater; onActivated: control.openSendMenu() }
    KeyAction { action: "compose.popOut"; enabled: control.keysOn; onActivated: if (control.canPopOut) control.popOutClicked() }
    KeyAction {
        action: "compose.sendAndArchive"
        enabled: control.keysOn
        onActivated: if (control.canSendAndArchive && control.send(null, true)) sendButton.pulse()
    }
    KeyAction { action: "compose.send"; enabled: control.keysOn; onActivated: if (control.send()) sendButton.pulse() }

    // While inert: typing goes nowhere (a letter is no shortcut, as in the editor), and a press
    // reaches no control.
    Item {
        id: inertKeys
        Keys.onShortcutOverride: event => event.accepted = event.key === Qt.Key_Escape
            || event.text.length > 0 && event.text >= " " && !(event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))
        Keys.onPressed: event => event.accepted = true
    }
    MouseArea {
        objectName: "inertCover"
        anchors.fill: parent
        z: 1
        enabled: control.inert
        visible: enabled
        acceptedButtons: Qt.AllButtons
    }

    background: Surface {
        level: control.windowed ? null : Theme.shadow.popover
        radius: control.windowed ? 0 : Theme.radiusXl
        color: Theme.surfaceRaised
    }

    contentItem: ColumnLayout {
        spacing: 0

        // .hb-sheet__head: 48 px with its bottom border, padding 0 8px 0 16px, gap 4px.
        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 47
            Layout.leftMargin: 16
            Layout.rightMargin: 8
            spacing: 4

            Label {
                visible: !modeSwitch.visible
                Layout.fillWidth: true
                style: Theme.text.subtitle
                elide: Text.ElideRight
                text: control.title
            }
            Segmented {
                id: modeSwitch
                objectName: "modeSwitch"
                visible: control.modes.length > 1
                label: qsTr("Reply mode")
                options: control.modes
                value: control.mode
                onActivated: v => { if (v !== control.mode) control.modeChosen(v) }
            }
            Item {
                visible: modeSwitch.visible
                Layout.fillWidth: true
            }
            // .hb-sheet__status: tabular numbers, margin-right 6px.
            Label {
                Layout.rightMargin: 6
                style: Theme.text.caption
                color: control.statusError ? Theme.danger : Theme.fgSubtle
                font.features: { "tnum": 1 }
                text: control.status
                Accessible.role: Accessible.StatusBar
                Accessible.name: text
            }
            IconButton {
                visible: control.canPopOut
                size: "sm"
                onCard: true
                icon.name: "external"
                text: qsTr("Open in its own window")
                kbd: Keymap.hint("compose.popOut")
                onClicked: control.popOutClicked()
            }
            IconButton {
                size: "sm"
                onCard: true
                icon.name: "x"
                text: qsTr("Close and keep draft")
                kbd: "Esc"
                onClicked: control.closeClicked()
            }
        }
        Separator {}

        ComposeField {
            Layout.fillWidth: true
            label: qsTr("From")
            labelFor: fromSelect.trigger

            // .hb-from: the inline Select (28px, its fill 8 px to the left of the text).
            Select {
                id: fromSelect
                enabled: control.accounts.length > 0
                placeholder: qsTr("Choose an account")
                variant: "inline"
                label: qsTr("From")
                // Room for a name and its address.
                listWidth: 360
                options: control.accounts.map(a => ({ value: a.address, label: a.name || a.address, hint: a.name ? a.address : "", account: a.tone }))
                value: control.fromAddress
                onActivated: address => { if (address !== control.fromAddress) control.fromChanged(address) }
            }
        }

        RecipientFields {
            id: fields
            Layout.fillWidth: true
            onCcClicked: control.ccClicked()
            onBccClicked: control.bccClicked()
            onRecipientEntered: (text, field) => control.recipientEntered(text, field)
            onRecipientRemoved: index => control.recipientRemoved(index)
            onSuggestionAccepted: (index, field) => control.suggestionAccepted(index, field)
        }

        ComposeField {
            Layout.fillWidth: true
            label: qsTr("Subject")
            labelFor: subjectInput

            T.TextField {
                id: subjectInput
                Layout.fillWidth: true
                implicitHeight: 18
                padding: 0
                verticalAlignment: TextInput.AlignVCenter
                font.family: Theme.text.row.font.family
                font.pixelSize: Theme.text.row.font.pixelSize
                font.weight: Theme.text.row.font.weight
                color: Theme.fg
                selectionColor: Theme.accentSoft
                selectedTextColor: Theme.accentOnSoft
                renderType: Text.NativeRendering
                cursorVisible: activeFocus || control.focusHeld && control.heldFocus === subjectInput
                cursorDelegate: ComposeCaret {
                    input: subjectInput
                    height: 18
                }
                Accessible.role: Accessible.EditableText
                Accessible.name: qsTr("Subject")
            }
        }

        // The editor notice: 8 px from the sheet's edges, above the text.
        Banner {
            id: noticeBanner
            objectName: "editorNotice"
            visible: control.notice !== ""
            Layout.fillWidth: true
            Layout.leftMargin: 8
            Layout.rightMargin: 8
            Layout.topMargin: 8
            tone: control.noticeTone
            icon: control.noticeIcon
            text: control.notice
            action: control.noticeAction
            onActionClicked: control.noticeActionClicked()
        }
        Flickable {
            id: draftScroll
            Layout.fillWidth: true
            Layout.fillHeight: control.windowed
            Layout.preferredHeight: control.windowed ? 120 : Math.max(120, Math.min(360, control.roomHeight - 448
                - (formatBar.visible ? formatBar.implicitHeight + 8 : 0)))
            contentWidth: width
            contentHeight: writingArea.height + fileTray.height
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            function showCaret() {
                if (!bodyEdit.activeFocus) return
                const cursor = bodyEdit.cursorRectangle
                if (cursor.y + bodyEdit.y < contentY) contentY = cursor.y + bodyEdit.y
                else if (cursor.y + bodyEdit.y + cursor.height > contentY + height)
                    contentY = cursor.y + bodyEdit.y + cursor.height - height
            }
            Item {
                id: writingArea
                width: draftScroll.width
                // The end of the person's text, then the block and the fold in their order.
                readonly property real textBottom: bodyEdit.y + bodyEdit.contentHeight
                readonly property bool blockFirst: signatureLoader.item !== null && !control.signatureBelow
                height: Math.max(100, draftScroll.height - fileTray.height,
                                 bodyEdit.implicitHeight + 32 + (quoteFold.visible ? quoteFold.height + Theme.space2 : 0),
                                 signatureLoader.item ? signatureLoader.y + signatureLoader.height + 16 : 0)
                TapHandler {
                    enabled: !bodyEdit.activeFocus
                    onTapped: bodyEdit.forceActiveFocus(Qt.MouseFocusReason)
                }
                StyleMetrics { id: bodyMetrics; style: Theme.text.body }
                RichTextArea {
                    id: bodyEdit
                    x: 16; y: 16
                    width: Math.min(parent.width - 32, 52 * bodyMetrics.ch)
                    height: parent.height - 32
                    implicitHeight: contentHeight
                    onCursorRectangleChanged: draftScroll.showCaret()
                    pasteAttachment: control.canAttach ? control.pasteAttachment : null
                    padding: 0
                    wrapMode: TextEdit.Wrap
                    font.family: Theme.text.body.font.family
                    font.pixelSize: Theme.text.body.font.pixelSize
                    font.weight: Theme.text.body.font.weight
                    readOnly: control.bodyLocked
                    cursorVisible: (activeFocus || control.focusHeld && control.heldFocus === bodyEdit) && !control.bodyLocked
                    color: control.bodyLocked ? Theme.fgMuted : Theme.fg
                    selectionColor: Theme.accentSoft
                    selectedTextColor: Theme.accentOnSoft
                    renderType: Text.NativeRendering
                    cursorDelegate: ComposeCaret {
                        input: bodyEdit
                        height: 18
                    }
                    Accessible.role: Accessible.EditableText
                    Accessible.name: qsTr("Message")
                    Component.onCompleted: if (control.body) load(control.body, "")

                    keyHandler: snippetPicker
                    SpellCheck {
                        id: spellCheck
                        editor: bodyEdit
                        engine: control.spelling
                    }
                    SnippetPicker {
                        id: snippetPicker
                        editor: bodyEdit
                        snippets: control.snippets
                        onChosen: (index, from, to) => control.snippetChosen(index, from, to)
                    }
                }

                // Under the text: the body's lines end at its content height.
                QuoteFold {
                    id: quoteFold
                    objectName: "quoteFold"
                    visible: control.quoteFolded
                    x: bodyEdit.x
                    y: writingArea.blockFirst ? signatureLoader.y + signatureLoader.height + Theme.space2
                        : writingArea.textBottom + Theme.space2
                    text: control.quoteLabel
                    onClicked: control.quoteOpened()
                }

                // .sb-csig: margin 18px -8px 0 with 8 px padding of its own.
                Loader {
                    id: signatureLoader
                    objectName: "signatureBlock"
                    active: control.signatureBlock !== null
                    sourceComponent: control.signatureBlock
                    x: bodyEdit.x - 8
                    y: control.signatureBelow && quoteFold.visible ? quoteFold.y + quoteFold.height + 10
                        : writingArea.textBottom + 10
                    width: bodyEdit.width + 16
                }

                ComposeDropArea {
                    id: dropTarget
                    anchors.fill: parent
                    enabled: control.canAttach && !control.inert
                    editor: bodyEdit
                    onFilesDropped: urls => control.filesDropped(urls)
                    onImagesDropped: (urls, position) => control.imagesDropped(urls, position)
                }
            }
            ComposeFileTray {
                id: fileTray
                x: 16; y: writingArea.height
                width: parent.width - 32
                height: implicitHeight
                files: control.attachments
                onOpened: index => control.attachmentOpened(index)
                onOpenExternal: index => control.attachmentOpenExternal(index)
                onRemoved: index => control.attachmentRemoved(index)
            }
        }

        FormatBar {
            id: formatBar
            objectName: "formatBar"
            visible: control.formatBarShown && !control.plainText
            editor: bodyEdit
            Layout.leftMargin: 12
            Layout.rightMargin: 12
            Layout.bottomMargin: 8
        }
        Separator {}
        // .hb-sheet__foot: 56 px with its top border, padding 0 12px, gap 4px.
        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 55
            Layout.leftMargin: 12
            Layout.rightMargin: 12
            spacing: 4

            IconButton {
                id: attachButton
                visible: control.canAttach
                size: "sm"
                onCard: true
                icon.name: "paperclip"
                text: qsTr("Attach files")
                kbd: Keymap.hint("compose.attach")
                onClicked: control.attachClicked()
            }
            IconButton {
                objectName: "formatToggle"
                visible: !control.plainText
                size: "sm"
                onCard: true
                icon.name: "type"
                text: control.formatBarShown ? qsTr("Hide formatting") : qsTr("Formatting")
                active: control.formatBarShown
                onClicked: control.formatBarShown = !control.formatBarShown
            }
            IconButton {
                size: "sm"
                onCard: true
                icon.name: "trash"
                text: qsTr("Discard draft")
                onClicked: control.discardClicked()
            }
            IconButton {
                id: sheetMore
                objectName: "composeMore"
                visible: control.canMore
                size: "sm"
                onCard: true
                icon.name: "more"
                text: qsTr("More")
                onClicked: control.moreClicked(sheetMore)
            }
            Item { Layout.fillWidth: true }
            SendButton {
                id: sendButton
                Layout.leftMargin: 8
                onCard: true
                canSend: control.canSend && control.sendReason === ""
                reason: control.sendReason
                sending: control.sending
                canSendLater: control.canSendLater
                canArchive: control.canSendAndArchive
                onSendClicked: control.send()
                onSendLaterChosen: when => control.send(when)
                onSendAndArchiveClicked: control.send(null, true)
            }
        }
    }
}
