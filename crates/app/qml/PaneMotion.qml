import QtQuick
import Hyperbox.Ui

// The thread pane opens, closes and takes the list's place (Full view) in one motion: the reader's
// near edge moves from where it is to where it goes, over the list. The change resizes the list
// and lays out the open mail again, which no frame has room for, so the app does it once under
// stills of the panes, and only the stills move, on the render thread (Animators).
//     PaneMotion { id: motion; list: listPane; reader: shownReader; able: true }
//     motion.run(true, () => paneOpen = true)
// A run in the middle of another one goes on from what is on the screen.
Rectangle {
    id: root

    required property Item list
    // The pane in the reader's place, or null when the list is alone.
    required property Item reader
    // The reader is under the list, not beside it.
    property bool vertical: false
    // The panes are on the screen, and a motion may show.
    property bool able: true
    property bool islands: false
    property real gap: 0
    // The reader's top row: it stays at the near edge, and the centered column under it moves.
    property real barHeight: 48

    readonly property bool running: phase !== ""
    readonly property color ground: islands ? Theme.island : Theme.canvas
    readonly property real corner: islands ? Theme.radiusMd : 0

    // "": at rest. stills: the panes' pictures are being taken. layout: the change is done, and
    // the panes take their new sizes. moving.
    property string phase: ""
    property var change: null
    property bool entering: false
    property real startedAt: 0

    visible: running
    clip: true

    function run(enter, apply, moving = true) {
        settle()
        if (!moving || !able || Theme.motionScale === 0) {
            finish()
            apply()
            return
        }
        if (!running) {
            const edge = edgeOf(reader)
            cover.x = vertical ? 0 : edge
            cover.y = vertical ? edge : 0
            oldList.x = 0
            oldBody.x = reader ? reader.width / 2 : 0
            oldReader.source = null
        }
        entering = enter
        change = apply
        oldList.take(list.visible ? list : null)
        // A reader that is going out stays in the picture when it comes back in.
        if (reader) oldReader.take(reader)
        phase = "stills"
        late.restart()
    }
    // Does the change that waits for the stills.
    function settle() {
        if (phase !== "stills") return
        if (motion.running) {
            const at = a => Motion.value(a.from, a.to, Theme.easing.enter, startedAt, a.duration)
            const edgeX = at(coverX), edgeY = at(coverY), listX = at(newList.sourceItem ? newListX : oldListX), middle = at(newBodyX)
            motion.stop()
            cover.x = edgeX
            cover.y = edgeY
            oldList.x = listX
            oldBody.x = middle
        }
        oldList.opacity = 1
        newList.opacity = 0
        newReader.opacity = 0
        const apply = change
        change = null
        phase = "layout"
        apply()
        newList.sourceItem = list.visible ? list : null
        newReader.source = reader
        late.restart()
    }
    function begin() {
        phase = "moving"
        const time = Theme.fade(entering ? Theme.duration.push : Theme.duration.pop)
        const edge = edgeOf(reader)
        const was = oldReader.source !== null
        coverX.from = cover.x
        coverX.to = vertical ? 0 : edge
        coverY.from = cover.y
        coverY.to = vertical ? edge : 0
        const middle = reader ? reader.width / 2 : oldBody.x
        for (const a of [oldBodyX, newBodyX]) {
            a.from = was ? oldBody.x : middle
            a.to = middle
        }
        // The list goes a little aside under a reader that takes its place, and comes back.
        const from = oldList.sourceItem ? oldList.x : -Theme.pushOffset
        for (const a of [oldListX, newListX]) {
            a.from = from
            a.to = newList.sourceItem || vertical ? 0 : -Theme.pushOffset
        }
        // Of two lists the smaller one is on top: it comes in or goes out over the other.
        const smaller = newList.sourceItem && oldList.sourceItem && list.width * list.height > oldList.width * oldList.height ? oldList : newList
        oldList.z = smaller === oldList ? 1 : 0
        newList.opacity = smaller === oldList || !oldList.sourceItem ? 1 : 0
        listFade.target = smaller
        listFade.from = smaller.opacity
        listFade.to = smaller === oldList ? 0 : 1
        readerFade.from = reader && !was ? 1 : 0
        readerFade.to = reader ? 1 : 0
        for (const a of [coverX, coverY, oldBodyX, newBodyX, oldListX, newListX]) a.duration = time
        startedAt = Date.now()
        motion.start()
    }
    // To the end at once.
    function finish() {
        settle()
        motion.stop()
        end()
    }
    function end() {
        phase = ""
        late.stop()
        oldList.sourceItem = null
        newList.sourceItem = null
        oldReader.source = null
        newReader.source = null
    }
    function next() {
        if (phase === "stills") settle()
        else if (phase === "layout") begin()
    }

    // Where the reader begins; past the end when there is none.
    function edgeOf(item) {
        if (!item) return (vertical ? height : width) + gap
        const at = item.mapToItem(root, 0, 0)
        return Math.round(vertical ? at.y : at.x)
    }
    onWidthChanged: if (phase === "moving") finish()
    onHeightChanged: if (phase === "moving") finish()
    onAbleChanged: if (!able) finish()

    // A frame takes the stills, or gives the panes their new sizes; the next one goes on.
    FrameAnimation {
        running: root.phase === "stills" || root.phase === "layout"
        property string seen: ""
        onTriggered: {
            const second = seen === root.phase
            seen = root.phase
            if (!second) return
            seen = ""
            root.next()
        }
        onRunningChanged: seen = ""
    }
    // A window that draws no frames.
    Timer {
        id: late
        interval: 150
        onTriggered: root.next()
    }

    component ListStill: ShaderEffectSource {
        // One picture of the list as it is, at its own size.
        function take(item) {
            sourceItem = item
            if (!item) return
            width = item.width
            height = item.height
            scheduleUpdate()
        }
    }
    component ReaderStill: Item {
        id: still
        property Item source: null
        property alias live: bar.live
        // Set by hand for a picture: the pane it came from changes size under it.
        property size frame: source ? Qt.size(source.width, source.height) : Qt.size(0, 0)
        property alias body: body
        anchors.fill: parent
        function take(item) {
            source = item
            frame = Qt.size(item.width, item.height)
            bar.scheduleUpdate()
            column.scheduleUpdate()
        }
        Rectangle {
            anchors.fill: parent
            color: root.ground
            radius: root.corner
        }
        Item {
            id: body
            y: root.barHeight
            ShaderEffectSource {
                id: column
                x: -Math.round(width / 2)
                width: still.frame.width
                height: Math.max(0, still.frame.height - root.barHeight)
                sourceItem: still.source
                sourceRect: Qt.rect(0, root.barHeight, width, height)
                live: bar.live
            }
        }
        ShaderEffectSource {
            id: bar
            width: still.frame.width
            height: root.barHeight
            sourceItem: still.source
            sourceRect: Qt.rect(0, 0, width, height)
        }
    }

    ListStill { id: oldList; live: false }
    ListStill {
        id: newList
        width: sourceItem?.width ?? 0
        height: sourceItem?.height ?? 0
    }
    Rectangle {
        id: cover
        width: root.width
        height: root.height
        z: 2
        color: root.ground
        radius: root.corner
        ReaderStill { id: oldReader; live: false }
        ReaderStill { id: newReader }
        // The line, or the gap between two islands, before the reader.
        Rectangle {
            x: root.vertical ? 0 : -width
            y: root.vertical ? -height : 0
            width: root.vertical ? parent.width : root.islands ? root.gap : 1
            height: !root.vertical ? parent.height : root.islands ? root.gap : 1
            color: root.islands ? root.color : Theme.line
        }
    }
    // The islands' round corners at the stage's sides.
    Rectangle {
        anchors { fill: parent; margins: -border.width }
        z: 3
        visible: root.islands
        color: "transparent"
        radius: root.corner + border.width
        border { width: root.corner; color: root.color }
    }

    readonly property Item oldBody: oldReader.body
    readonly property Item newBody: newReader.body
    component Move: XAnimator { easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
    ParallelAnimation {
        id: motion
        onFinished: if (root.phase === "moving") root.end()
        Move { id: coverX; target: cover }
        YAnimator { id: coverY; target: cover; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.enter }
        Move { id: oldBodyX; target: root.oldBody }
        Move { id: newBodyX; target: root.newBody }
        Move { id: oldListX; target: oldList }
        Move { id: newListX; target: newList }
        OpacityAnimator { id: listFade; duration: Theme.fade(Theme.duration.exit) }
        OpacityAnimator { id: readerFade; target: newReader; duration: Theme.fade(Theme.duration.exit) }
    }
}
