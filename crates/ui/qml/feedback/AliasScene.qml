import QtQuick
import QtQuick.Shapes
import Hyperbox.Ui

// What an alias does, in one picture: your inbox (the Hyperbox box) stands under a glass dome, your
// address stays inside, and the person outside sees only the alias.
//     AliasScene { mode: "plan"; address: account.address; alias: "sleepy.otter42@…"; seenBy: qsTr("City Flats sees") }
// `mode`:
// - plan: the dome closes over the box, your address rises under it, and the alias shows as a
//   dashed card outside.
// - check: the plan goes, and a letter falls into the box now and then.
// - yours: the inbox is checked; nothing falls.
// - wait: the plan again, quiet: the alias is not made yet.
// - ready: your card goes up through the glass and comes out as the alias; mail falls through it.
// Every move starts from where the picture is, so a quick change of mode never jumps. At motion
// scale 0 the picture is still, and nothing runs while the scene or its window is hidden. The
// glass is a ShaderEffect over the picture; with no shaders the dome is an outline.
Item {
    id: root

    property string mode: "plan"
    property string address
    property string alias
    // "City Flats sees", over the alias.
    property string seenBy
    // The surface that the scene sits on.
    property color ground: Theme.surfaceRaised

    implicitWidth: 272
    implicitHeight: Math.round(implicitWidth * 304 / 324)
    Accessible.role: Accessible.Graphic
    Accessible.name: qsTr("Your inbox under a glass dome")

    // Units of the 128-unit brand grid: the view starts at (-98, -122) and is 324 × 304.
    readonly property real u: width / 324
    function px(x) { return (x + 98) * u }
    function py(y) { return (y + 122) * u }
    readonly property bool dark: Theme.surfaceRaised.hslLightness < 0.5
    readonly property bool still: Theme.motionScale === 0
    readonly property bool running: visible && WindowExposure.exposed && !still

    // Where a card is, from the middle of the box to outside the glass.
    readonly property real inBox: 62
    readonly property real underGlass: 35
    readonly property real outside: -72

    property real rise: 0
    property real cardY: inBox
    property real plan: 0
    property real words: 0
    // The ripple's time in seconds, and where it starts.
    property real hitTime: -1
    property point hit: Qt.point(64, -14)

    function part(v) { return Math.max(0, Math.min(1, v)) }
    function smooth(v) { const t = part(v); return t * t * (3 - 2 * t) }
    function mix(a, b, k) { return a + (b - a) * k }
    // An address that must fit: the part before the @ gets shorter first.
    function fit(metrics, text, room) {
        if (metrics.advanceWidth(text) <= room) return text
        const at = text.lastIndexOf("@")
        let name = text.slice(0, at)
        const rest = "…" + text.slice(at)
        while (name.length > 3 && metrics.advanceWidth(name + rest) > room) name = name.slice(0, -1)
        return name + rest
    }

    // Moves to the picture of `mode`; `fresh` starts from the open box.
    function play(fresh) {
        const planned = mode === "plan" || mode === "wait"
        const worded = planned || mode === "ready"
        const at = { rise: 1, cardY: mode === "ready" ? outside : underGlass, plan: planned ? 1 : 0, words: worded ? 1 : 0 }
        for (const run of [riseRun, cardRun, planRun, wordsRun, hitRun]) run.stop()
        hitTime = -1
        if (still) {
            Object.assign(root, at)
            return
        }
        if (fresh) Object.assign(root, { rise: 0, cardY: inBox, plan: 0, words: 0 })
        const scale = Theme.motionScale
        const start = (run, pause, move, to, wait, time) => {
            pause.duration = wait * scale
            move.to = to
            move.duration = time * scale
            run.start()
        }
        const out = mode === "ready" && !fresh
        if (rise !== at.rise) start(riseRun, risePause, riseMove, at.rise, 350, 600)
        if (cardY !== at.cardY) {
            cardMove.easing.type = out ? Easing.InOutQuad : Easing.OutQuart
            start(cardRun, cardPause, cardMove, at.cardY, out ? 40 : 100, out ? 780 : 700)
        }
        if (plan !== at.plan) start(planRun, planPause, planMove, at.plan, fresh ? 900 : 0, at.plan ? 200 : 100)
        if (words !== at.words) start(wordsRun, wordsPause, wordsMove, at.words, fresh ? 850 : out ? 440 : 0, at.words ? 250 : 100)
        if (fresh || out) ripple(fresh ? Qt.point(64, 140) : Qt.point(64, -14), fresh ? 690 : 400)
    }
    function ripple(at, wait) {
        hitRun.stop()
        hit = at
        hitPause.duration = wait * Theme.motionScale
        hitMove.duration = 1050 * Theme.motionScale
        hitRun.start()
    }
    onModeChanged: play(false)
    Component.onCompleted: play(true)
    Connections {
        target: Theme
        function onMotionScaleChanged() { root.play(false) }
    }

    SequentialAnimation {
        id: riseRun
        PauseAnimation { id: risePause }
        NumberAnimation { id: riseMove; target: root; property: "rise"; easing.type: Easing.OutQuart }
    }
    SequentialAnimation {
        id: cardRun
        PauseAnimation { id: cardPause }
        NumberAnimation { id: cardMove; target: root; property: "cardY" }
    }
    SequentialAnimation {
        id: planRun
        PauseAnimation { id: planPause }
        NumberAnimation { id: planMove; target: root; property: "plan"; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.standard }
    }
    SequentialAnimation {
        id: wordsRun
        PauseAnimation { id: wordsPause }
        NumberAnimation { id: wordsMove; target: root; property: "words"; easing.type: Easing.BezierSpline; easing.bezierCurve: Theme.easing.standard }
    }
    SequentialAnimation {
        id: hitRun
        PauseAnimation { id: hitPause }
        NumberAnimation { id: hitMove; target: root; property: "hitTime"; from: 0; to: 1.05 }
        PropertyAction { target: root; property: "hitTime"; value: -1 }
    }

    // A letter falls: 0 outside the glass, 1 in the box; then the box gives a little.
    property real fall: 0
    property real squash: 0
    SequentialAnimation {
        id: falling
        running: root.running && (root.mode === "check" || root.mode === "ready")
        loops: Animation.Infinite
        // A letter on its way lands before the scene goes quiet.
        alwaysRunToEnd: true
        PauseAnimation { duration: 1500 * Theme.motionScale }
        ParallelAnimation {
            NumberAnimation { target: root; property: "fall"; from: 0; to: 1; duration: 1150 * Theme.motionScale }
            SequentialAnimation {
                PauseAnimation { duration: 600 * Theme.motionScale }
                ScriptAction { script: root.ripple(Qt.point(64, -14), 0) }
            }
        }
        PropertyAction { target: root; property: "fall"; value: 0 }
        NumberAnimation { target: root; property: "squash"; from: 0; to: 1; duration: 150 * Theme.motionScale; easing.type: Easing.OutSine }
        NumberAnimation { target: root; property: "squash"; to: 0; duration: 150 * Theme.motionScale; easing.type: Easing.InSine }
        PauseAnimation { duration: 2100 * Theme.motionScale }
    }

    FontMetrics { id: small; font.family: Theme.fontSans; font.pixelSize: 11; font.weight: 500 }
    FontMetrics { id: large; font.family: Theme.fontSans; font.pixelSize: 12; font.weight: 500 }

    // One card: a raised surface with a hard edge, as the kit's own.
    component Card: Rectangle {
        color: root.dark ? Theme.surfaceRaisedSelected : Theme.surfaceRaised
        border.width: 1
        border.color: Theme.controlHover
    }

    Item {
        id: picture
        anchors.fill: parent

        Rectangle { anchors.fill: parent; color: root.ground }
        // The accent's glow behind the box.
        Shape {
            preferredRendererType: Shape.CurveRenderer
            ShapePath {
                strokeColor: "transparent"
                fillGradient: RadialGradient {
                    centerX: root.px(64); centerY: root.py(74); centerRadius: 106 * root.u
                    focalX: centerX; focalY: centerY
                    GradientStop { position: 0; color: Qt.alpha(Theme.accentSolid, root.dark ? 0.20 : 0.12) }
                    GradientStop { position: 1; color: Qt.alpha(Theme.accentSolid, 0) }
                }
                PathRectangle { width: root.width; height: root.height }
            }
        }

        Label {
            anchors.horizontalCenter: parent.horizontalCenter
            y: root.py(-104) - height / 2
            width: Math.min(implicitWidth, 250 * root.u)
            opacity: root.words
            style: Theme.text.labelSm
            color: Theme.fgMuted
            elide: Text.ElideMiddle
            text: root.seenBy
        }
        Label {
            anchors.horizontalCenter: parent.horizontalCenter
            y: root.py(164) - height / 2
            style: Theme.text.labelSm
            color: Theme.fgMuted
            text: qsTr("Your inbox")
        }

        Item {
            anchors.fill: parent
            transform: Scale {
                origin.x: root.px(64); origin.y: root.py(126)
                xScale: 1 + 0.012 * root.squash; yScale: 1 - 0.024 * root.squash
            }
            Image {
                x: root.px(0); y: root.py(0)
                width: 128 * root.u; height: width
                source: "../images/alias-box@2x.png"
                mipmap: true
                asynchronous: true
            }
            // The letter, behind the box's front edge when it is in.
            Card {
                x: root.px(64) - width / 2
                y: root.py(root.mix(root.outside, 70, root.fall * root.fall * 0.7 + root.fall * 0.3)) - height / 2
                width: 46 * root.u; height: 18 * root.u
                radius: 4 * root.u
                visible: root.fall > 0
                opacity: root.part(root.fall / 0.12)
                Rectangle {
                    x: 5 * root.u; anchors.verticalCenter: parent.verticalCenter
                    width: 8 * root.u; height: width; radius: width / 2
                    color: Theme.accent
                }
                Rectangle {
                    x: 17 * root.u; y: 5 * root.u
                    width: 18 * root.u; height: 2.5 * root.u; radius: height / 2
                    color: Theme.fgMuted
                }
                Rectangle {
                    x: 17 * root.u; y: 10.8 * root.u
                    width: 23 * root.u; height: 2.3 * root.u; radius: height / 2
                    color: Theme.fgSubtle
                    opacity: 0.5
                }
            }
            Image {
                z: 1
                x: root.px(0); y: root.py(0)
                width: 128 * root.u; height: width
                source: "../images/alias-box-front@2x.png"
                mipmap: true
                asynchronous: true
            }
            // Your address: in the box, then under the glass, then outside as the alias.
            Card {
                id: card
                readonly property real y0: root.cardY
                readonly property real out: root.smooth((-24 - y0) / 30)
                readonly property string own: root.fit(small, root.address, 102)
                readonly property string other: root.fit(large, root.alias, 262 * root.u)
                z: y0 > root.underGlass + 6 ? 0 : 2
                scale: root.mix(0.6, 1, root.part((root.inBox - y0) / (root.inBox - root.underGlass)))
                x: root.px(64) - width / 2
                y: root.py(y0) - height / 2
                width: Math.round(root.mix(small.advanceWidth(own) + 12, Math.max(154 * root.u, large.advanceWidth(other) + 24), out) / 2) * 2
                height: Math.round(root.mix(20, 28, out) * root.u / 2) * 2
                radius: root.mix(Theme.radiusSm, Theme.radiusMd, out)
                visible: y0 < root.inBox
                Label {
                    anchors.centerIn: parent
                    opacity: root.smooth(card.y0 / 20)
                    visible: opacity > 0
                    style: Theme.text.labelSm
                    font.pixelSize: 11
                    text: card.own
                }
                Label {
                    anchors.centerIn: parent
                    opacity: root.smooth((-44 - card.y0) / 14)
                    visible: opacity > 0
                    style: Theme.text.labelSm
                    font.pixelSize: 12
                    text: card.other
                }
            }
        }

        // The alias that comes: a dashed card outside the glass.
        Item {
            id: ghost
            anchors.horizontalCenter: parent.horizontalCenter
            y: root.py(root.outside) - height / 2
            width: Math.round(Math.max(154 * root.u, large.advanceWidth(ghostText.text) + 24) / 2) * 2
            height: Math.round(14 * root.u) * 2
            opacity: root.plan
            visible: opacity > 0
            Shape {
                preferredRendererType: Shape.CurveRenderer
                ShapePath {
                    fillColor: "transparent"
                    strokeColor: Theme.controlHover
                    strokeWidth: 1.25
                    strokeStyle: ShapePath.DashLine
                    dashPattern: [2.7, 2.7]
                    PathRectangle { x: 0.6; y: 0.6; width: ghost.width - 1.2; height: ghost.height - 1.2; radius: Theme.radiusMd }
                }
            }
            Label {
                id: ghostText
                anchors.centerIn: parent
                style: Theme.text.labelSm
                font.pixelSize: 12
                color: root.mode === "wait" ? Theme.fgMuted : Theme.fg
                text: root.fit(large, root.alias, 262 * root.u)
            }
        }

        // The dome with no shaders: its outline.
        Shape {
            visible: !Graphics.shaders
            opacity: root.rise
            preferredRendererType: Shape.CurveRenderer
            ShapePath {
                scale: Qt.size(root.u, root.u)
                fillColor: Qt.alpha(Theme.accentSolid, 0.05)
                strokeColor: Theme.accent
                strokeWidth: 1
                PathSvg { path: "M82 220V188A80 80 0 0 1 242 188V220A80 46 0 0 1 82 220Z" }
            }
        }
    }

    ShaderEffectSource {
        id: shot
        anchors.fill: parent
        visible: false
        sourceItem: Graphics.shaders ? picture : null
        hideSource: true
    }
    ShaderEffect {
        anchors.fill: parent
        visible: Graphics.shaders
        readonly property var source: shot
        readonly property real unit: root.u * (root.Window.window?.devicePixelRatio ?? 1)
        readonly property vector2d origin: Qt.vector2d(-98, -122)
        readonly property vector2d span: Qt.vector2d(324, root.height / root.u)
        readonly property real rise: root.rise
        readonly property real dark: root.dark ? 1 : 0
        readonly property vector2d hit: Qt.vector2d(root.hit.x, root.hit.y)
        readonly property real hitTime: root.hitTime
        readonly property vector2d card: Qt.vector2d(root.cardY, card.width / 2 / root.u)
        readonly property color rim: root.dark ? Theme.accentOnSoft : Theme.accent
        // Resolved here, from this file, as SendEdge does.
        fragmentShader: Qt.resolvedUrl("../foundation/shaders/aliasdome.frag.qsb")
    }
}
