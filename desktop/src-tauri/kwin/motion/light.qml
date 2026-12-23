// The light Window Warp draws on the desktop: the trail behind a window it
// moves, and, while a workspace opens, the portal its windows come out of.
// Everything here is only looked at. It never takes a click or the focus, and
// each overlay is gone as soon as its animation ends.
import QtQuick 2.15
// KWin has a Window of its own.
import QtQuick.Window 2.15 as Quick
import org.kde.kwin @KWIN@

Item {
    id: root
    // Filled in by the app. Portals has one entry for each saved window.
    readonly property var app: (@APP@)
    readonly property var portals: (@PORTALS@)
    readonly property string ticket: @TICKET@
    // How much slower or faster than usual the user has set animations.
    readonly property real pace: @PACE@

    readonly property bool modern: typeof Workspace !== "undefined"
    readonly property var space: modern ? Workspace : workspace
    readonly property real lean: 0.27
    // The rim's place in the portal pictures.
    readonly property real rimAt: 0.55
    // A window that belongs to an item waits for that item to be shown.
    readonly property QtObject owner: QtObject {}
    property var flights: ({})
    property var watched: []
    property var gates: []
    property bool closed: false

    function mix(a, b, p) { return a + (b - a) * p; }
    function span(t, from, to) { return Math.max(0, Math.min(1, (t - from) / (to - from))); }
    function windows() { return Array.prototype.slice.call(modern ? space.stackingOrder : space.clientList()); }
    function screens() {
        var found = [];
        if (modern) found = Array.prototype.slice.call(space.screens);
        else for (let i = 0; i < space.numScreens; i++) found.push({ id: i, name: String(i), geometry: space.clientArea(KWin.ScreenArea, i, space.currentDesktop) });
        return found.sort(function (a, b) { return a.geometry.x - b.geometry.x || a.geometry.y - b.geometry.y; });
    }
    function area(screen) { return space.clientArea(KWin.MaximizeArea, modern ? screen : screen.id, space.currentDesktop); }

    // warp.js marks a window only while it moves it, so nothing here runs when
    // the user drags or resizes one.
    function watch(window) {
        if (!window || !window.skipCloseAnimationChanged || !window.frameGeometryChanged) return;
        function moved(first, second) { root.moved(window, second === undefined ? first : second); }
        var listening = false;
        function marked() {
            if (!!window.skipsCloseAnimation === listening) return;
            listening = !listening;
            if (listening) window.frameGeometryChanged.connect(moved);
            else window.frameGeometryChanged.disconnect(moved);
        }
        window.skipCloseAnimationChanged.connect(marked);
        marked();
        // KWin does not end these connections when it unloads a script.
        watched.push(function () {
            try {
                window.skipCloseAnimationChanged.disconnect(marked);
                if (listening) window.frameGeometryChanged.disconnect(moved);
            } catch (error) { /* The window has closed since. */ }
        });
    }
    function moved(window, before) {
        if (window.move || window.resize || window.minimized || window.deleted) return;
        var id = String(window.internalId), now = Date.now(), last = flights[id];
        var to = window.frameGeometry, from = before;
        to = { x: to.x, y: to.y, width: to.width, height: to.height };
        var gate = gates.filter(function (g) { return to.x + to.width / 2 >= g.area.x && to.x + to.width / 2 < g.area.x + g.area.width && to.y + to.height / 2 >= g.area.y && to.y + to.height / 2 < g.area.y + g.area.height; })[0] || null;
        // Without a portal of its own, this script leaves those to the other.
        if (portals.length ? !gate : windows().some(function (w) { return String(w.caption) === "Window Warp portal"; })) return;
        if (last && now - last.at < 700 * root.pace) {
            if (Math.abs(last.to.x - to.x) + Math.abs(last.to.y - to.y) + Math.abs(last.to.width - to.width) + Math.abs(last.to.height - to.height) < 3) return;
            if (now - last.at < 70) from = last.from;
            if (last.trail) last.trail.finish();
        } else if (gate) gate.leave();
        from = { x: from.x, y: from.y, width: from.width, height: from.height };
        var far = Math.abs(from.x + from.width / 2 - to.x - to.width / 2) + Math.abs(from.y + from.height / 2 - to.y - to.height / 2);
        if (!gate && far < 12) return;
        var next = {};
        for (let key in flights) if (now - flights[key].at < 700 * root.pace) next[key] = flights[key];
        next[id] = { at: now, from: from, to: to, trail: trail.createObject(owner, { from: from, to: to, gate: gate }) };
        flights = next;
    }

    Component {
        id: trail
        Quick.Window {
            id: overlay
            property var from
            property var to
            property var gate: null
            // KWin passes the pointer through an overlay with this property.
            property bool outputOnly: true
            property real clock
            readonly property real time: (gate ? 620 : 340) * root.pace
            readonly property real landing: time * (gate ? .9 : .7)
            readonly property real length: landing + 320 * root.pace
            function finish() { visible = false; destroy(); }
            // The same path and stretch as in effect.js.
            readonly property real dx: to.x + to.width / 2 - (gate ? gate.x : from.x + from.width / 2)
            readonly property real dy: to.y + to.height / 2 - (gate ? gate.y : from.y + from.height / 2)
            readonly property real far: Math.max(1, Math.sqrt(dx * dx + dy * dy))
            function pose(ms) {
                var p = root.span(ms, 0, time), q = 1 - Math.pow(1 - p, 4), across = gate ? (p < .5 ? 4 * p * p * p : 1 - Math.pow(2 - 2 * p, 3) / 2) : q;
                var pull = (1 - Math.cos(root.span(ms, 0, time * .85) * 2 * Math.PI)) / 2 * (gate ? .16 : .36) * Math.min(1, far / 700);
                var start = gate ? { x: gate.x - to.width * .05, y: gate.y - to.height * .1, width: to.width * .1, height: to.height * .1 } : from;
                var w = root.mix(start.width, to.width, q), h = root.mix(start.height, to.height, q);
                var along = Math.abs(dx) / far, up = Math.abs(dy) / far;
                return { x: root.mix(start.x + start.width / 2, to.x + to.width / 2, across), y: root.mix(start.y + start.height / 2, to.y + to.height / 2, q),
                    width: w * (1 + pull * along - pull * .6 * up), height: h * (1 + pull * up - pull * .6 * along) };
            }
            // The trail's two ends: where the window was a moment ago and its
            // back edge now, or the window and the portal it came out of.
            readonly property var ends: {
                var here = pose(clock);
                if (gate) return { ax: here.x, ay: here.y + here.height * .3, bx: gate.x, by: gate.y + gate.rx * root.lean * .62, wide: gate.rx * 1.56 };
                var there = pose(clock - 210 * root.pace), c = dx / far, s = dy / far;
                function depth(p) { return Math.abs(p.width * c) + Math.abs(p.height * s); }
                return { ax: there.x - c * depth(there) * .5, ay: there.y - s * depth(there) * .5, bx: here.x - c * depth(here) * .44, by: here.y - s * depth(here) * .44, wide: (Math.abs(here.width * s) + Math.abs(here.height * c)) * .9 };
            }
            readonly property real margin: 60
            readonly property real left: Math.min(gate ? gate.x - gate.rx * 1.2 : from.x, to.x) - margin
            readonly property real top: Math.min(gate ? to.y : from.y, to.y) - margin
            x: left; y: top
            width: Math.max(gate ? gate.x + gate.rx * 1.2 : from.x + from.width, to.x + to.width) + margin - left
            height: Math.max(gate ? gate.y + gate.rx * .5 : from.y + from.height, to.y + to.height) + margin - top
            title: "Window Warp trail"
            color: "transparent"
            flags: Qt.FramelessWindowHint | Qt.BypassWindowManagerHint | Qt.WindowTransparentForInput | Qt.WindowDoesNotAcceptFocus
            visible: true

            Image {
                source: "../wake.png"
                smooth: true
                visible: !overlay.gate
                readonly property real dx: overlay.ends.bx - overlay.ends.ax
                readonly property real dy: overlay.ends.by - overlay.ends.ay
                width: Math.max(1, Math.sqrt(dx * dx + dy * dy))
                height: overlay.ends.wide
                x: overlay.ends.ax - overlay.left
                y: overlay.ends.ay - overlay.top - height / 2
                transformOrigin: Item.Left
                rotation: Math.atan2(dy, dx) * 180 / Math.PI
                opacity: root.span(overlay.clock, 0, 40 * root.pace) * (1 - root.span(overlay.clock, overlay.time * .7, overlay.time * .7 + 170 * root.pace))
            }
            // Light pouring out of the portal. It leans toward the window, while
            // its foot stays level in the opening.
            Image {
                source: "../beam.png"
                smooth: true
                visible: !!overlay.gate
                width: 256; height: 512
                transform: Matrix4x4 {
                    matrix: Qt.matrix4x4(overlay.ends.wide / 256, (overlay.ends.bx - overlay.ends.ax) / 512, 0, overlay.ends.ax - overlay.left - overlay.ends.wide / 2,
                                         0, (overlay.ends.by - overlay.ends.ay) / 512, 0, overlay.ends.ay - overlay.top, 0, 0, 1, 0, 0, 0, 0, 1)
                }
                opacity: root.span(overlay.clock, 0, 90 * root.pace) * (1 - root.span(overlay.clock, overlay.time * .3, overlay.time * .72))
            }
            Repeater {
                model: [[10, .28], [2.6, .95]]
                Rectangle {
                    readonly property real p: root.span(overlay.clock, overlay.landing, overlay.length)
                    readonly property real out: (1 - Math.pow(1 - p, 3)) * 28
                    x: overlay.to.x - overlay.left - out; y: overlay.to.y - overlay.top - out
                    width: overlay.to.width + out * 2; height: overlay.to.height + out * 2
                    radius: 8 + out
                    color: "transparent"
                    border.color: "#00e5ff"; border.width: modelData[0]
                    opacity: p > 0 ? modelData[1] * Math.pow(1 - p, 2) : 0
                }
            }
            NumberAnimation on clock { from: 0; to: overlay.length; duration: overlay.length; onFinished: overlay.finish() }
        }
    }

    // One portal, as the ring a window rises through: `back` lies behind the
    // window and `front`, the near half of its rim, in front.
    Component {
        id: portal
        QtObject {
            id: gate
            property var area
            readonly property real rx: Math.max(90, Math.min(230, Math.min(area.width, area.height) * .16))
            readonly property real x: area.x + area.width / 2
            readonly property real y: area.y + area.height - rx * .62
            readonly property real side: rx * 2 / root.rimAt
            property real open: 0
            property real turn: 0
            property real pulse: 0
            property bool shut: false
            function leave() { glow.restart(); }
            function close() { if (!shut) { shut = true; opening.stop(); closing.start(); } }
            property var opening: NumberAnimation { target: gate; property: "open"; from: 0; to: 1; duration: 380 * root.pace; easing.type: Easing.OutBack; running: true }
            property var closing: NumberAnimation { target: gate; property: "open"; to: 0; duration: 260 * root.pace; easing.type: Easing.InCubic }
            property var turning: NumberAnimation { target: gate; property: "turn"; from: 0; to: 3600; duration: 30000; loops: Animation.Infinite; running: gate.open > 0 }
            property var glow: NumberAnimation { target: gate; property: "pulse"; from: 1; to: 0; duration: 420 * root.pace }
            property var back: Quick.Window {
                property bool outputOnly: true
                title: "Window Warp portal"
                color: "transparent"
                flags: Qt.FramelessWindowHint | Qt.BypassWindowManagerHint | Qt.WindowTransparentForInput | Qt.WindowDoesNotAcceptFocus
                x: gate.x - width / 2; y: gate.y - height / 2
                width: gate.side; height: gate.side * root.lean
                visible: gate.open > 0
                Item {
                    width: gate.side; height: gate.side
                    y: (parent.height - height) / 2
                    transform: Scale { origin.x: gate.side / 2; origin.y: gate.side / 2; xScale: Math.min(1.1, gate.open * 1.5, Math.max(1, gate.open)); yScale: root.lean * gate.open }
                    Image { anchors.fill: parent; source: "../hole.png"; smooth: true }
                    Image { anchors.fill: parent; source: "../arms.png"; smooth: true; rotation: gate.turn }
                    Image { anchors.fill: parent; anchors.verticalCenterOffset: 0; source: "../arms.png"; smooth: true; rotation: gate.turn * 1.6; scale: .66; opacity: .7; y: gate.side * .1 }
                    Image { anchors.fill: parent; source: "../rim.png"; smooth: true; rotation: gate.turn * .5 }
                    Image { anchors.fill: parent; source: "../rim.png"; smooth: true; rotation: -gate.turn * .7; opacity: .45 + .55 * gate.pulse; scale: 1 + .06 * gate.pulse }
                }
            }
            property var front: Quick.Window {
                property bool outputOnly: true
                title: "Window Warp portal front"
                color: "transparent"
                flags: Qt.FramelessWindowHint | Qt.BypassWindowManagerHint | Qt.WindowTransparentForInput | Qt.WindowDoesNotAcceptFocus
                x: gate.x - width / 2; y: gate.y
                width: gate.side; height: gate.side * root.lean / 2
                visible: gate.open > 0
                Item {
                    width: gate.side; height: gate.side
                    y: -height / 2
                    transform: Scale { origin.x: gate.side / 2; origin.y: gate.side / 2; xScale: Math.min(1.1, gate.open * 1.5, Math.max(1, gate.open)); yScale: root.lean * gate.open }
                    Image { anchors.fill: parent; source: "../rim.png"; smooth: true; rotation: gate.turn * .5 }
                }
            }
        }
    }

    // The app answers whether the workspace is still opening.
    DBusCall { id: ask; service: root.app.service; path: "/Control"; dbusInterface: "com.windowwarp.Control"; method: "PortalOpen"; arguments: [root.app.token] }
    DBusCall { id: ready; service: root.app.service; path: "/Control"; dbusInterface: "com.windowwarp.Control"; method: "ScriptReady"; arguments: [root.ticket] }
    Timer { interval: 200; repeat: true; running: root.gates.length > 0 && !closeSoon.running && !root.closed; onTriggered: ask.call() }
    Timer { id: closeSoon; interval: 420 * root.pace; onTriggered: { root.closed = true; root.gates.forEach(function (gate) { gate.close(); }); } }

    Component.onDestruction: watched.forEach(function (stop) { stop(); })
    Component.onCompleted: {
        var all = screens(), chosen = [];
        portals.forEach(function (saved) {
            var screen = all.filter(function (s) { return s.name === saved.name; })[0] || all[Math.min(Math.max(0, saved.monitor - 1), all.length - 1)];
            if (screen && chosen.indexOf(screen) < 0) chosen.push(screen);
        });
        gates = chosen.map(function (screen) { return portal.createObject(owner, { area: area(screen) }); });
        ask.finished.connect(function (answer) { if (!root.closed && !(answer && answer[0])) closeSoon.start(); });
        ask.failed.connect(function () { if (!root.closed) closeSoon.start(); });
        windows().forEach(watch);
        var added = modern ? space.windowAdded : space.clientAdded;
        added.connect(watch);
        watched.push(function () { added.disconnect(watch); });
        ready.call();
    }
}
