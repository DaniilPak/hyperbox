import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Hyperbox.Ui

// The in-app previewer (components/AttachmentPreview README, attachments.md): a large
// centered modal, Quick Look style. 85% of the window, at most 1440 × 960, over the scrim; under
// width-medium (892px) it fills the window. It grows from the tile it came from (`origin`) and
// shrinks back toward the tile of the file now shown.
//     AttachmentPreview {
//         files: message.files; index: 2; kind: "pdf"; phase: "ready"; source: localCopy
//         meta: "PDF · 3 pages · 2 KB"
//         onNavigate: i => index = i
//     }
// The owner of the files answers its signals (save, open in app, …) and sets `phase` and
// `source` for the file shown. Close: Esc, the Close button, or a press and a release both on
// the scrim. Space never closes it. Focus starts on the stage and stays inside.
T.Popup {
    id: root

    // The message's files: [{ name, size }] (size as people read it).
    property var files: []
    property int index: 0
    readonly property var file: files[index] ?? ({ name: "", size: "" })
    readonly property bool multi: files.length > 1
    // image | pdf | text | code | audio | video | mail | program | other
    property string kind: "other"
    // ready | loading | offline | failed | busy | gone | tooLarge | imageTooLarge | password |
    // cannotRead | noPlayer | blocked | unsupported (attachments.md S1–S12, P7)
    property string phase: "loading"
    // The file on this computer, once it is here.
    property url source
    // The format for the meta: "PDF", "JPEG". The meta is "PDF · 1.4 MB" until the file opens,
    // then "PDF · 3 pages · 1.4 MB" or "JPEG · 4032 × 3024 · 3.1 MB" (no-break spaces).
    property string format
    readonly property string facts: {
        const v = viewer
        if (shownPhase !== "ready" || !v) return ""
        if (shownKind === "pdf" && v.pageCount > 0) return v.pageCount === 1 ? qsTr("1\u00a0page") : qsTr("%1\u00a0pages").arg(v.pageCount)
        if (shownKind === "image" && v.pixels && v.pixels.width > 0)
            return number(v.pixels.width) + "\u00a0×\u00a0" + number(v.pixels.height)
        if ((shownKind === "audio" || shownKind === "video") && v.duration > 0) return v.clock(v.duration)
        return ""
    }
    readonly property string meta: [shownFormat, facts, shownSize].filter(Boolean).join(" · ")

    // One level down (P6): a file of the attached message shown, { name, size, kind, source,
    // format, runsCode, damaged }; null at the top. Back (or Esc) returns.
    property var nested: null
    readonly property string shownName: nested ? nested.name : file.name
    readonly property string shownSize: nested ? nested.size : file.size
    readonly property string shownKind: nested ? nested.kind : kind
    readonly property url shownSource: nested ? nested.source : source
    readonly property string shownFormat: nested ? nested.format : format
    readonly property bool shownRunsCode: nested ? nested.runsCode : runsCode
    readonly property string shownPhase: !nested ? phase : nested.damaged ? "cannotRead"
        : nested.kind === "program" ? "blocked" : nested.kind === "other" ? "unsupported" : "ready"
    // Text and attached messages, read off the GUI thread by the owner: urlKey -> { text, cut } and
    // urlKey -> mail view. `textNeeded` and `mailNeeded` ask for them.
    property var texts: ({})
    property var mails: ({})
    // One spelling of a file URL. A url property reads "a b.pdf" and the same url from a signal
    // "a%20b.pdf": a file whose name has a space or a non-ASCII letter never matched its result.
    function urlKey(source) {
        const text = String(source)
        try { return text !== "" ? new URL(text).href : "" } catch (e) { return text }
    }
    readonly property string shownKey: urlKey(shownSource)
    signal textNeeded(url source)
    signal mailNeeded(url source)
    // Save in the nested level: a file that is here, with its name.
    signal nestedSaveRequested(url source, string name)
    // Code: "Wrap lines" (the footer's switch).
    property bool wrapLines: false
    readonly property bool textKind: shownKind === "text" || shownKind === "code"
    readonly property bool needsText: shownPhase === "ready" && textKind && String(shownSource) !== ""
    readonly property bool needsMail: shownPhase === "ready" && shownKind === "mail" && String(shownSource) !== ""
    onNeedsTextChanged: if (needsText && texts[shownKey] === undefined) textNeeded(shownSource)
    onShownSourceChanged: {
        if (needsText && texts[shownKey] === undefined) textNeeded(shownSource)
        if (needsMail && mails[shownKey] === undefined) mailNeeded(shownSource)
    }
    onNeedsMailChanged: if (needsMail && mails[shownKey] === undefined) mailNeeded(shownSource)
    onIndexChanged: nested = null
    onClosed: nested = null
    // The shown file's content is here: a viewer can show it.
    readonly property bool contentReady: shownPhase === "ready"
        && (!textKind || texts[shownKey] !== undefined)
        && (shownKind !== "mail" || mails[shownKey] !== undefined)
    // A thousands separator only from five digits (attachments.md rule 8).
    function number(n) { return n >= 10000 ? Number(n).toLocaleString(Format.locale, "f", 0) : String(n) }
    readonly property string kindIcon: ({ image: "image", code: "code", audio: "volume", video: "play", mail: "mail", program: "shield" })[shownKind] ?? "file"
    // The kind in words for the honest card ("Word document").
    property string kindName: typeName(file.name)
    function typeName(name) {
        const ext = name.includes(".") ? name.split(".").pop().toLowerCase() : ""
        return ({
            doc: qsTr("Word document"), docx: qsTr("Word document"), odt: qsTr("OpenDocument text"),
            xls: qsTr("Excel spreadsheet"), xlsx: qsTr("Excel spreadsheet"), ods: qsTr("OpenDocument spreadsheet"),
            ppt: qsTr("PowerPoint presentation"), pptx: qsTr("PowerPoint presentation"), odp: qsTr("OpenDocument presentation"),
            zip: qsTr("ZIP archive"), "7z": qsTr("7-Zip archive"), rar: qsTr("RAR archive"), gz: qsTr("Gzip archive"), tar: qsTr("Tar archive"),
            ics: qsTr("Calendar file"), exe: qsTr("Windows program"), msi: qsTr("Windows installer"),
            deb: qsTr("Debian package"), rpm: qsTr("RPM package"), appimage: qsTr("AppImage program")
        })[ext] ?? (ext !== "" ? qsTr("%1 file").arg(ext.toUpperCase()) : qsTr("File"))
    }
    function localPhase(info) {
        if (info.damaged) return "cannotRead"
        if (info.kind === "program") return "blocked"
        if (info.kind === "image" && info.width * info.height > 100e6) return "imageTooLarge"
        if (info.kind === "other") return "unsupported"
        return "ready"
    }
    // A GIF or WebP: it may move.
    property bool animated: false
    // Loading: "1.2 MB of 4.0 MB" and the share, once known; the line waits for delay-spinner.
    property string progressText
    property real progress: 0
    // Busy: the time the server takes it again ("09:52").
    property string retryAt
    // A file that can run a program: no Open in app, no Open with (S12).
    property bool runsCode: false
    // Save was pressed while the file downloads: it saves when the file arrives.
    property bool savePending: false
    // The file was saved in this run: Show in folder works.
    property bool saved: false
    // The tile the previewer grows from and shrinks back to; null fades only.
    property Item origin: null
    // A window under width-medium.
    readonly property bool compact: fullScreen || (parent ? parent.width < Theme.widthMedium : false)

    readonly property bool offline: shownPhase === "offline"
    readonly property bool gone: shownPhase === "gone"
    readonly property string unavailable: gone ? qsTr("This file is no longer on the server.")
        : offline ? qsTr("Connect to the internet to preview this file.") : ""
    readonly property string position: qsTr("%1 of %2").arg(index + 1).arg(files.length)
    readonly property Item viewer: stageLoader.item && stageLoader.item.isViewer ? stageLoader.item.viewer : null

    // The toast over the stage, for tests.
    readonly property alias toast: toast

    signal navigate(int index)
    signal saveRequested()
    signal saveAllRequested()
    signal openInAppRequested()
    signal openWithRequested()
    signal copyRequested()
    signal showInFolderRequested()
    // Try again, Download and preview.
    signal downloadRequested()
    // A link in the file (a PDF): the owner opens http, https and mailto in the browser.
    signal linkActivated(url link)

    // Video full screen (F): the panel takes the whole window.
    property bool fullScreen: false
    onShownKindChanged: fullScreen = false
    function save() {
        if (gone || offline) return
        if (nested) nestedSaveRequested(nested.source, nested.name)
        else saveRequested()
    }
    // Focus back on the stage, after a dialog the previewer opened (Save) closes.
    function focusStage() { if (visible) stage.forceActiveFocus(Qt.PopupFocusReason) }
    function step(by) {
        if (multi) navigate((index + by + files.length) % files.length)
    }
    // A toast over the stage, above the footer; `run` runs on its action.
    function showToast(message, action, tone, run) {
        toast.message = message
        toast.action = action ?? ""
        toast.tone = tone ?? ""
        toast.icon = tone === "error" ? "alert" : "check"
        toast.run = run ?? null
        toast.show()
    }

    parent: T.Overlay.overlay
    x: 0
    y: 0
    width: parent ? parent.width : 0
    height: parent ? parent.height : 0
    padding: 0
    modal: true
    focus: true
    closePolicy: T.Popup.NoAutoClose
    T.Overlay.modal: Item {}

    onAboutToShow: {
        aim()
        stage.forceActiveFocus(Qt.PopupFocusReason)
    }
    onAboutToHide: aim()
    // The scale starts from the origin tile, in the panel's coordinates.
    function aim() {
        if (!origin || !origin.visible || compact) {
            grow.origin.x = panel.width / 2
            grow.origin.y = panel.height / 2
            return
        }
        const p = origin.mapToItem(panel, origin.width / 2, origin.height / 2)
        grow.origin.x = p.x
        grow.origin.y = p.y
    }
    readonly property bool scaled: !compact && Theme.motionScale > 0

    enter: Transition {
        ParallelAnimation {
            NumberAnimation { property: "opacity"; from: 0; to: 1; duration: Theme.fade(Theme.duration.base); easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
            NumberAnimation { target: grow; properties: "xScale,yScale"; from: root.scaled ? 0.96 : 1; to: 1; duration: Theme.duration.base * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
        }
    }
    exit: Transition {
        ParallelAnimation {
            NumberAnimation { property: "opacity"; from: 1; to: 0; duration: Theme.fade(Theme.duration.exit); easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.exit }
            NumberAnimation { target: grow; properties: "xScale,yScale"; from: 1; to: root.scaled ? 0.96 : 1; duration: Theme.duration.exit * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.exit }
        }
    }

    background: Rectangle {
        color: Theme.scrim
    }

    contentItem: FocusScope {
        id: scope
        Accessible.role: Accessible.Dialog
        Accessible.name: qsTr("Preview, %1").arg(root.shownName) + (root.multi && !root.nested ? ", " + root.position : "")

        // The previewer's keymap keys are its own while it shows, before any shortcut of the window.
        Keys.onShortcutOverride: event => event.accepted = ["preview.saveAll", "attachment.save", "attachment.copy",
            "attachment.openInApp", "view.zoomIn", "view.zoomOut", "view.zoomReset", "preview.actualSize",
            "preview.playPause", "preview.fullScreen"].some(a => Keymap.matches(a, event))
        // Keys the focused control did not take.
        Keys.onPressed: event => {
            const shift = (event.modifiers & Qt.ShiftModifier) !== 0
            const plain = !(event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))
            const v = root.viewer
            if (event.key === Qt.Key_Escape) {
                if (root.nested) root.nested = null
                else root.close()
            } else if (plain && !shift && event.key === Qt.Key_Left && root.multi && !root.nested) {
                root.step(-1)
            } else if (plain && !shift && event.key === Qt.Key_Right && root.multi && !root.nested) {
                root.step(1)
            } else if (Keymap.matches("preview.saveAll", event)) {
                if (root.multi) root.saveAllRequested()
            } else if (Keymap.matches("attachment.save", event)) {
                root.save()
            } else if (Keymap.matches("attachment.copy", event)) {
                if (v && v.selectedText) v.copySelection()
                else if (!root.nested && String(root.source) !== "") root.copyRequested()
            } else if (Keymap.matches("attachment.openInApp", event)) {
                if (!root.runsCode && !root.gone && !root.nested) root.openInAppRequested()
            } else if (v && v.zoomIn && Keymap.matches("view.zoomIn", event)) {
                v.zoomIn()
            } else if (v && v.zoomOut && Keymap.matches("view.zoomOut", event)) {
                v.zoomOut()
            } else if (v && v.fit && Keymap.matches("view.zoomReset", event)) {
                v.fit()
            } else if (v && v.actualSize && Keymap.matches("preview.actualSize", event)) {
                v.actualSize()
            } else if (v && v.toggle && ((plain && event.key === Qt.Key_Space) || Keymap.matches("preview.playPause", event))) {
                v.toggle()
            } else if (v && v.toggle && root.shownKind === "video" && Keymap.matches("preview.fullScreen", event)) {
                root.fullScreen = !root.fullScreen
            } else if (plain && v && v.pageDown && (event.key === Qt.Key_PageDown || (event.key === Qt.Key_Space && !shift))) {
                v.pageDown()
            } else if (plain && v && v.pageUp && (event.key === Qt.Key_PageUp || (event.key === Qt.Key_Space && shift))) {
                v.pageUp()
            } else if (plain && v && v.goToPage && event.key === Qt.Key_Home) {
                v.goToPage(0)
            } else if (plain && v && v.goToPage && event.key === Qt.Key_End) {
                v.goToPage(v.pageCount - 1)
            } else if (event.key === Qt.Key_Space) {
                // Space does nothing here, and never closes the previewer (owner).
            } else {
                return
            }
            event.accepted = true
        }

        // The scrim: a press and a release both on it close the previewer, so a pan or a selection
        // that ends outside the panel does not.
        MouseArea {
            id: scrim
            anchors.fill: parent
            enabled: !root.compact
            property bool armed: false
            onPressed: armed = true
            onReleased: mouse => {
                if (armed && containsMouse) root.close()
                armed = false
            }
            onCanceled: armed = false
        }

        // .hb-qv: 85% of the window, at most 1440 × 960; the whole window when compact. A modal
        // places itself (docs/adr/0003).
        Item {
            id: panel
            anchors.centerIn: parent
            width: root.compact ? parent.width : Math.min(Math.round(parent.width * 0.85), 1440)
            height: root.compact ? parent.height : Math.min(Math.round(parent.height * 0.85), 960)
            transform: Scale { id: grow }

            Surface {
                anchors.fill: parent
                level: root.compact ? null : Theme.shadow.popover
                radius: root.compact ? 0 : Theme.radiusXl
                color: Theme.surfaceRaised
            }
            // Presses on the panel stay on the panel (never the scrim's).
            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.AllButtons
                onWheel: wheel => wheel.accepted = true
            }

            ColumnLayout {
                anchors.fill: parent
                spacing: 0

                // .hb-qv__bar: 52px, padding 0 10px 0 16px, gap 8px (compact: 0 6px 0 12px, gap 2px).
                RowLayout {
                    id: header
                    Layout.fillWidth: true
                    Layout.preferredHeight: 52
                    Layout.leftMargin: root.compact ? 12 : 16
                    Layout.rightMargin: root.compact ? 6 : 10
                    spacing: root.compact ? 2 : 8

                    IconButton {
                        objectName: "previewBack"
                        visible: root.nested !== null
                        Layout.leftMargin: -6
                        icon.name: "chevron-left"
                        text: qsTr("Back to %1").arg(root.file.name)
                        kbd: "Esc"
                        onClicked: root.nested = null
                    }
                    Icon {
                        name: root.kindIcon
                        size: 16
                        color: Theme.fgMuted
                    }
                    Label {
                        Layout.fillWidth: true
                        Layout.maximumWidth: Math.ceil(implicitWidth)
                        Layout.leftMargin: root.compact ? 6 : 0
                        style: Theme.text.label
                        elide: Text.ElideRight
                        text: Format.fileName(root.shownName)
                    }
                    Label {
                        visible: !root.compact && root.meta !== ""
                        style: Theme.text.caption
                        color: Theme.fgSubtle
                        font.features: { "tnum": 1 }
                        text: root.meta
                    }
                    Label {
                        visible: root.multi && !root.nested
                        Layout.leftMargin: 4
                        style: Theme.text.caption
                        color: Theme.fgSubtle
                        font.features: { "tnum": 1 }
                        text: root.position
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text
                    }
                    Item { Layout.fillWidth: true }
                    Button {
                        id: saveButton
                        objectName: "previewSave"
                        visible: !root.compact
                        icon.name: "download"
                        kbd: Keymap.hint("attachment.save")
                        text: qsTr("Save")
                        enabled: root.unavailable === ""
                        forceState: root.savePending ? "active" : ""
                        tooltip: root.unavailable !== "" ? root.unavailable
                            : root.savePending ? qsTr("Saves when the download ends") : ""
                        onClicked: root.save()
                    }
                    IconButton {
                        id: moreButton
                        objectName: "previewMore"
                        icon.name: "more"
                        text: qsTr("More actions")
                        active: menu.visible
                        onClicked: menu.popup(moreButton, 0, moreButton.height + Theme.space1)
                    }
                    IconButton {
                        objectName: "previewPrevious"
                        visible: root.multi && !root.compact && !root.nested
                        icon.name: "chevron-left"
                        text: qsTr("Previous file · %1 of %2").arg((root.index + root.files.length - 1) % root.files.length + 1).arg(root.files.length)
                        kbd: "Left"
                        onClicked: root.step(-1)
                    }
                    IconButton {
                        objectName: "previewNext"
                        visible: root.multi && !root.compact && !root.nested
                        icon.name: "chevron-right"
                        text: qsTr("Next file · %1 of %2").arg((root.index + 1) % root.files.length + 1).arg(root.files.length)
                        kbd: "Right"
                        onClicked: root.step(1)
                    }
                    // .hb-qv__sep: 1 × 20px, margin 0 2px.
                    Rectangle {
                        Layout.preferredWidth: 1
                        Layout.preferredHeight: 20
                        Layout.leftMargin: 2
                        Layout.rightMargin: 2
                        color: Theme.line
                    }
                    IconButton {
                        objectName: "previewClose"
                        icon.name: "x"
                        text: qsTr("Close")
                        kbd: "Esc"
                        onClicked: root.close()
                    }
                }
                Separator { Layout.fillWidth: true }

                // .hb-qv__stage: surface; the file centered and fit. Each viewer keeps the 24px
                // padding itself (a PDF scrolls under it), the cards get it here.
                FocusScope {
                    id: stage
                    objectName: "previewStage"
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    focus: true
                    activeFocusOnTab: true

                    Rectangle {
                        anchors.fill: parent
                        color: Theme.surface
                        bottomLeftRadius: footer.visible || root.compact ? 0 : Theme.radiusXl
                        bottomRightRadius: bottomLeftRadius
                    }
                    Loader {
                        id: stageLoader
                        anchors.fill: parent
                        focus: true
                        sourceComponent: root.contentReady && ["image", "pdf", "text", "code", "audio", "video", "mail"].includes(root.shownKind) ? viewerStage
                            : root.shownPhase === "loading" || root.shownPhase === "ready" ? loadingStage : cardStage
                    }
                    FocusRing {
                        visible: stage.activeFocus && stage.focusReason === Qt.TabFocusReason
                        radius: 0
                    }
                    Toast {
                        id: toast
                        property var run: null
                        onActionClicked: if (run) run()
                        parent: stage
                        y: stage.height - height - 16 // .hb-qv__toast: bottom 16px
                    }
                }

                Separator { Layout.fillWidth: true; visible: footer.visible }
                // .hb-qv__foot: 52px, padding 0 10px, gap 8px; per type. Compact with 2 or more
                // files: Previous and Next at its ends.
                RowLayout {
                    id: footer
                    readonly property bool zoomable: root.shownPhase === "ready" && root.viewer !== null && root.viewer.zoomLabel !== undefined
                        && !root.viewer.needsPassword && !root.viewer.failed
                    readonly property bool media: root.shownPhase === "ready" && root.viewer !== null && root.viewer.isMedia === true && !root.viewer.noPlayer
                    readonly property bool code: root.shownPhase === "ready" && root.shownKind === "code" && root.viewer !== null
                    visible: zoomable || media || code || (root.compact && root.multi && !root.nested)
                    Layout.fillWidth: true
                    Layout.preferredHeight: 52
                    Layout.leftMargin: 10
                    Layout.rightMargin: 10
                    spacing: 8

                    IconButton {
                        visible: root.compact && root.multi && !root.nested
                        icon.name: "chevron-left"
                        text: qsTr("Previous file")
                        kbd: "Left"
                        onClicked: root.step(-1)
                    }
                    Item { Layout.fillWidth: true }
                    RowLayout {
                        visible: footer.zoomable
                        spacing: 2
                        // .hb-qv__pages: "Page 2 of 6".
                        Label {
                            visible: root.shownKind === "pdf"
                            Layout.rightMargin: 6
                            style: Theme.text.labelSm
                            color: Theme.fgMuted
                            font.features: { "tnum": 1 }
                            text: root.shownKind === "pdf" && root.viewer ? qsTr("Page %1 of %2").arg(root.viewer.currentPage + 1).arg(root.viewer.pageCount) : ""
                        }
                        Rectangle {
                            visible: root.shownKind === "pdf"
                            Layout.preferredWidth: 1
                            Layout.preferredHeight: 16
                            Layout.rightMargin: 6
                            color: Theme.line
                        }
                        IconButton {
                            size: "sm"
                            icon.name: "zoom-out"
                            text: qsTr("Zoom out")
                            kbd: Keymap.hint("view.zoomOut")
                            onClicked: root.viewer.zoomOut()
                        }
                        Label {
                            Layout.minimumWidth: 44
                            horizontalAlignment: Text.AlignHCenter
                            style: Theme.text.labelSm
                            color: Theme.fgMuted
                            font.features: { "tnum": 1 }
                            text: root.viewer ? root.viewer.zoomLabel ?? "" : ""
                        }
                        IconButton {
                            size: "sm"
                            icon.name: "zoom-in"
                            text: qsTr("Zoom in")
                            kbd: Keymap.hint("view.zoomIn")
                            onClicked: root.viewer.zoomIn()
                        }
                        IconButton {
                            size: "sm"
                            icon.name: "fit"
                            text: qsTr("Fit")
                            kbd: Keymap.hint("view.zoomReset")
                            active: root.viewer ? root.viewer.zoom === 0 : false
                            onClicked: root.viewer.fit()
                        }
                    }
                    // The player (P4, P5): play, the seek bar (Left and Right on it: 5 s), the time,
                    // mute, and full screen for a video.
                    RowLayout {
                        visible: footer.media
                        Layout.fillWidth: true
                        Layout.maximumWidth: 640
                        spacing: 8
                        IconButton {
                            objectName: "previewPlay"
                            icon.name: root.viewer?.playing ? "pause" : "play"
                            text: root.viewer?.playing ? qsTr("Pause") : qsTr("Play")
                            kbd: Keymap.hint("preview.playPause")
                            onClicked: root.viewer.toggle()
                        }
                        // .hb-qv__scrub: 4px, control-off track, fg fill.
                        Item {
                            id: scrub
                            objectName: "previewSeek"
                            Layout.fillWidth: true
                            Layout.preferredHeight: 20
                            Layout.leftMargin: 8
                            Layout.rightMargin: 8
                            activeFocusOnTab: true
                            readonly property real share: root.viewer && root.viewer.duration > 0 ? root.viewer.position / root.viewer.duration : 0
                            Accessible.role: Accessible.Slider
                            Accessible.name: qsTr("Position")
                            Accessible.description: timeLabel.text
                            Keys.onLeftPressed: root.viewer.seek(root.viewer.position - 5000)
                            Keys.onRightPressed: root.viewer.seek(root.viewer.position + 5000)
                            Rectangle {
                                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter }
                                height: 4
                                radius: 2
                                color: Theme.controlOff
                                Rectangle {
                                    width: parent.width * scrub.share // a progress fill: a share of the track
                                    height: parent.height
                                    radius: 2
                                    color: Theme.fg
                                }
                            }
                            FocusRing {
                                visible: scrub.activeFocus
                                radius: 4
                            }
                            TapHandler {
                                onTapped: eventPoint => root.viewer.seek(eventPoint.position.x / scrub.width * root.viewer.duration)
                            }
                        }
                        Label {
                            id: timeLabel
                            style: Theme.text.caption
                            color: Theme.fgMuted
                            font.features: { "tnum": 1 }
                            text: root.viewer?.isMedia ? root.viewer.clock(root.viewer.position) + " / " + root.viewer.clock(root.viewer.duration) : ""
                        }
                        IconButton {
                            size: "sm"
                            icon.name: "volume"
                            text: root.viewer?.muted ? qsTr("Unmute") : qsTr("Mute")
                            active: root.viewer?.muted ?? false
                            onClicked: root.viewer.toggleMute()
                        }
                        IconButton {
                            visible: root.shownKind === "video"
                            size: "sm"
                            icon.name: "fit"
                            text: qsTr("Full screen")
                            kbd: Keymap.hint("preview.fullScreen")
                            active: root.fullScreen
                            onClicked: root.fullScreen = !root.fullScreen
                        }
                    }
                    Switch {
                        visible: footer.code
                        text: qsTr("Wrap lines")
                        checked: root.wrapLines
                        onToggled: root.wrapLines = checked
                    }
                    Item { Layout.fillWidth: true }
                    IconButton {
                        visible: root.compact && root.multi && !root.nested
                        icon.name: "chevron-right"
                        text: qsTr("Next file")
                        kbd: "Right"
                        onClicked: root.step(1)
                    }
                }
            }
        }

        // Zoom input, anywhere on the previewer: Ctrl with the wheel or a two-finger scroll, and a
        // touchpad pinch. Above every part, so it goes to the file shown from the bar and the
        // stage's padding too, and never to the window below (GestureSink): the reader's mail page
        // zoomed in place of the file. A file with no zoom takes it and does nothing.
        GestureSink {
            id: zoomInput
            anchors.fill: parent
            readonly property Item target: footer.zoomable ? root.viewer : null
            // The scale `next` around the point `at` of this item.
            function zoomTo(next, at) {
                if (!target) return
                const p = target.mapFromItem(zoomInput, at)
                target.setZoom(next, p.x, p.y)
            }
            WheelHandler {
                acceptedModifiers: Qt.ControlModifier
                // A touchpad too: WheelHandler takes only a mouse wheel by default.
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: event => {
                    if (zoomInput.target) zoomInput.zoomTo(zoomInput.target.scale * Math.pow(1.0015, event.angleDelta.y), point.position)
                }
            }
            PinchHandler {
                target: null
                property real base: 1
                onActiveChanged: if (active && zoomInput.target) base = zoomInput.target.scale
                onActiveScaleChanged: if (active) zoomInput.zoomTo(base * activeScale, centroid.position)
            }
        }
    }

    // The "…" menu: Open in app, Open with, Copy, Save all, Show in folder (and Save when
    // compact). A file that can run a program never offers Open in app or Open with.
    Menu {
        id: menu
        objectName: "previewMenu"
        MenuItem {
            visible: root.compact
            height: visible ? implicitHeight : 0
            text: qsTr("Save")
            icon.name: "download"
            kbd: Keymap.hint("attachment.save")
            enabled: root.unavailable === ""
            reason: root.unavailable
            onTriggered: root.save()
        }
        MenuItem {
            visible: !root.shownRunsCode && !root.nested
            height: visible ? implicitHeight : 0
            text: qsTr("Open in app")
            icon.name: "external"
            kbd: Keymap.hint("attachment.openInApp")
            enabled: root.unavailable === ""
            reason: root.unavailable
            onTriggered: root.openInAppRequested()
        }
        MenuItem {
            visible: !root.shownRunsCode && !root.nested
            height: visible ? implicitHeight : 0
            text: qsTr("Open with…")
            icon.name: "external"
            enabled: root.unavailable === ""
            reason: root.unavailable
            onTriggered: root.openWithRequested()
        }
        MenuItem {
            text: qsTr("Copy")
            icon.name: "copy"
            kbd: Keymap.hint("attachment.copy")
            enabled: root.unavailable === ""
            reason: root.unavailable
            onTriggered: root.copyRequested()
        }
        MenuItem {
            visible: root.multi
            height: visible ? implicitHeight : 0
            text: qsTr("Save all")
            icon.name: "download"
            kbd: Keymap.hint("preview.saveAll")
            onTriggered: root.saveAllRequested()
        }
        MenuItem {
            visible: root.saved
            height: visible ? implicitHeight : 0
            text: qsTr("Show in folder")
            icon.name: "folder"
            onTriggered: root.showInFolderRequested()
        }
    }

    // A file that opened: the viewer for its kind, crossfading in over duration-fast.
    Component {
        id: viewerStage
        Item {
            readonly property bool isViewer: true
            readonly property Item viewer: viewerLoader.item
            opacity: 0
            Component.onCompleted: opacity = 1
            Behavior on opacity {
                NumberAnimation { duration: Theme.duration.fast * Theme.motionScale; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.standard }
            }
            Loader {
                id: viewerLoader
                anchors.fill: parent
                focus: true
                sourceComponent: ({ pdf: pdfViewer, image: imageViewer, text: textViewer, code: textViewer,
                    audio: mediaViewer, video: mediaViewer, mail: mailViewer })[root.shownKind] ?? null
            }
            // A file that does not open (S10), or a PDF that asks for its password (S9).
            PreviewCard {
                anchors.fill: parent
                visible: phase !== ""
                phase: !viewerLoader.item ? ""
                    : viewerLoader.item.needsPassword ? "password"
                    : viewerLoader.item.failed ? "cannotRead"
                    : viewerLoader.item.noPlayer ? "noPlayer"
                    : viewerLoader.item.tooLarge ? "imageTooLarge" : ""
                kind: root.shownKind
                name: root.shownName
                passwordError: viewerLoader.item?.wrongPassword ? qsTr("The password is not correct.") : ""
                onPasswordEntered: text => viewerLoader.item.password = text
                onSaveRequested: root.saveRequested()
                onOpenInAppRequested: root.openInAppRequested()
            }
        }
    }
    Component {
        id: imageViewer
        PreviewImage {
            // .hb-qv__stage padding: 24px (compact 16px 12px).
            anchors { fill: parent; leftMargin: root.compact ? 12 : 24; rightMargin: root.compact ? 12 : 24; topMargin: root.compact ? 16 : 24; bottomMargin: root.compact ? 16 : 24 }
            focus: true
            source: root.shownSource
            animated: root.animated && !root.nested
        }
    }
    Component {
        id: textViewer
        PreviewText {
            focus: true
            readonly property var file: root.texts[root.shownKey] ?? ({ text: "", cut: false })
            text: file.text
            cut: file.cut
            prose: root.shownKind === "text"
            wrap: root.wrapLines
            blocked: root.shownRunsCode
        }
    }
    Component {
        id: mediaViewer
        PreviewMedia {
            focus: true
            source: root.shownSource
            video: root.shownKind === "video"
            name: root.shownName
        }
    }
    Component {
        id: mailViewer
        PreviewMail {
            focus: true
            mail: root.mails[root.shownKey] ?? null
            onPreviewRequested: i => {
                const f = mail.files[i]
                root.nested = { name: f.name, size: Format.size(f.size), kind: f.info.kind,
                    source: Format.fileUrl(f.path),
                    format: f.info.format, runsCode: f.info.kind === "program", damaged: f.info.damaged }
            }
        }
    }
    Component {
        id: pdfViewer
        PreviewPdf {
            focus: true
            source: root.shownSource
            onLinkActivated: link => root.linkActivated(link)
        }
    }

    // S2: at once, the large type icon at its place; after delay-spinner, one thin progress line
    // and "Downloading · 1.2 MB of 4.0 MB". No spinner, no skeleton.
    Component {
        id: loadingStage
        Item {
            id: loading
            property bool lineShown: false
            Timer {
                running: true
                interval: Theme.timing.delaySpinner
                onTriggered: loading.lineShown = true
            }
            ColumnLayout {
                anchors.centerIn: parent
                width: Math.min(parent.width - 48, 420)
                spacing: 12
                Icon {
                    Layout.alignment: Qt.AlignHCenter
                    name: root.kindIcon
                    size: 40
                    color: Theme.fgMuted
                }
                // .hb-qv__progress: 240 × 2px, line track, accent fill.
                ProgressLine {
                    Layout.alignment: Qt.AlignHCenter
                    Layout.preferredWidth: 240
                    Layout.preferredHeight: 2
                    opacity: loading.lineShown ? 1 : 0
                    value: root.progress > 0 ? root.progress : -1
                    Accessible.name: qsTr("Downloading %1").arg(root.shownName)
                }
                Label {
                    Layout.fillWidth: true
                    horizontalAlignment: Text.AlignHCenter
                    style: Theme.text.body
                    color: Theme.fgMuted
                    font.features: { "tnum": 1 }
                    opacity: loading.lineShown ? 1 : 0
                    text: root.progressText !== "" ? qsTr("Downloading · %1").arg(root.progressText) : qsTr("Downloading…")
                    Accessible.role: Accessible.StatusBar
                    Accessible.name: text
                }
            }
        }
    }

    // The honest cards: every state that is not the file itself (S3–S12, P7).
    Component {
        id: cardStage
        PreviewCard {
            anchors.fill: parent
            phase: root.shownPhase
            kind: root.shownKind
            name: root.shownName
            detail: root.kindName !== "" && !root.nested ? root.kindName + " · " + root.shownSize : ""
            size: root.shownSize
            retryAt: root.retryAt
            onDownloadRequested: root.downloadRequested()
            onSaveRequested: root.save()
            onOpenInAppRequested: root.openInAppRequested()
            onOpenWithRequested: root.openWithRequested()
        }
    }
}
