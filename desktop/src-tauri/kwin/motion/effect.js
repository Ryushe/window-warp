/* A KWin effect Window Warp loads while animations are on. Windows it moves
   stretch along their way and squash as they land. While a workspace opens,
   its windows come up out of the portal that portal.qml shows.

   warp.js marks a window it is moving by turning off its close animation, the
   one thing about a window that KWin scripts can set and effects can read. */
"use strict";

var WarpMotion = {
    portal: "Window Warp portal",
    front: "Window Warp portal front",
    rect: function (r) { return { x: r.x, y: r.y, width: r.width, height: r.height }; },
    near: function (a, b, by) {
        return Math.abs(a.x - b.x) + Math.abs(a.y - b.y) <= by && Math.abs(a.width - b.width) + Math.abs(a.height - b.height) <= by;
    },
    named: function (caption, screen) {
        return effects.stackingOrder.filter(function (w) {
            return !w.deleted && String(w.caption) === caption && (!screen || w.screen === screen);
        })[0] || null;
    },
    // Where a window looks to be, so a second push carries on from there.
    now: function (flight, time) {
        var p = Math.min(1, (time - flight.began) / flight.time), q = 1 - Math.pow(1 - p, 4), pose = {};
        ["x", "y", "width", "height"].forEach(function (key) { pose[key] = flight.from[key] + (flight.to[key] - flight.from[key]) * q; });
        return pose;
    },
    moved: function (window, before) {
        if (!window.skipsCloseAnimation || !window.managed || window.move || window.resize || window.minimized || window.deleted
            || !window.onCurrentDesktop || effects.hasActiveFullScreenEffect) return;
        var time = Date.now(), full = animationTime(340);
        if (full < 20) return;
        // KWin's own maximize animation is already moving it.
        if (window.warpState && time - window.warpState < 60) return;
        var to = WarpMotion.rect(window.geometry), from = WarpMotion.rect(before), flight = window.warpFlight;
        var gate = WarpMotion.named(WarpMotion.portal, window.screen);
        if (gate && window.warpGate === gate && !flight) gate = null;
        if (flight) {
            if (WarpMotion.near(flight.to, to, 2)) return;
            // Changing monitor and size arrives in steps: treat it as one move.
            from = time - flight.began < 70 ? flight.from : WarpMotion.now(flight, time);
            WarpMotion.stop(window);
        } else if (gate) {
            window.warpGate = gate;
            var g = gate.geometry;
            from = { width: to.width * .1, height: to.height * .1 };
            from.x = g.x + (g.width - from.width) / 2;
            from.y = g.y + g.height * .55 - from.height;
        } else if (WarpMotion.near(from, to, 12)) return;
        WarpMotion.fly(window, from, to, time, !!gate && !flight);
    },
    fly: function (window, from, to, time, out) {
        var full = out ? animationTime(620) : animationTime(340);
        var dx = to.x + to.width / 2 - from.x - from.width / 2, dy = to.y + to.height / 2 - from.y - from.height / 2;
        var far = Math.sqrt(dx * dx + dy * dy), reach = Math.min(1, far / 700), along = far ? Math.abs(dx) / far : 0, up = far ? Math.abs(dy) / far : 0;
        var pull = (out ? .16 : .36) * reach, squash = .06 * reach;
        var glide = QEasingCurve.OutQuart, spring = out ? QEasingCurve.OutBack : glide;
        window.setData(Effect.WindowForceBlurRole, true);
        effects.setElevatedWindow(window, true);
        var animations = [
            { type: Effect.Translation, from: { value1: -dx, value2: 0 }, to: { value1: 0, value2: 0 }, curve: out ? QEasingCurve.InOutCubic : glide },
            { type: Effect.Translation, from: { value1: 0, value2: -dy }, to: { value1: 0, value2: 0 }, curve: glide },
            { type: Effect.Size, from: { value1: from.width, value2: from.height }, to: { value1: to.width, value2: to.height }, curve: spring },
            // This curve goes there and back, so the window ends unchanged.
            { type: Effect.Scale, from: { value1: 1, value2: 1 }, to: { value1: 1 + pull * along - pull * .6 * up, value2: 1 + pull * up - pull * .6 * along }, curve: QEasingCurve.SineCurve, duration: full * .85 },
            { type: Effect.Scale, from: { value1: 1, value2: 1 }, to: { value1: 1 - squash * along + squash * .6 * up, value2: 1 - squash * up + squash * .6 * along }, curve: QEasingCurve.SineCurve, delay: full * .7, duration: full * .5 }
        ];
        if (out) {
            animations.push({ type: Effect.Opacity, from: 0, to: 1, duration: full * .1, curve: QEasingCurve.OutQuad });
            // The near side of the rim passes in front of it.
            var front = WarpMotion.named(WarpMotion.front, window.screen);
            if (front) { effects.setElevatedWindow(front, false); effects.setElevatedWindow(front, true); }
        }
        window.warpFlight = { from: from, to: to, began: time, time: full, until: time + full * 1.2,
            id: animate({ window: window, duration: full, animations: animations }) };
    },
    stop: function (window) {
        if (!window.warpFlight) return;
        cancel(window.warpFlight.id);
        window.warpFlight = null;
    },
    ended: function (window) {
        if (!window.warpFlight || Date.now() < window.warpFlight.until - 40) return;
        window.warpFlight = null;
        window.setData(Effect.WindowForceBlurRole, null);
        effects.setElevatedWindow(window, false);
    },
    manage: function (window) {
        window.windowFrameGeometryChanged.connect(WarpMotion.moved);
        window.windowMaximizedStateChanged.connect(WarpMotion.changed);
    },
    changed: function (window) { window.warpState = Date.now(); }
};

effect.animationEnded.connect(WarpMotion.ended);
if (effects.windowFrameGeometryChanged) {
    // Plasma 5
    effects.windowFrameGeometryChanged.connect(WarpMotion.moved);
    effects.windowMaximizedStateChanged.connect(WarpMotion.changed);
} else {
    effects.windowAdded.connect(WarpMotion.manage);
    effects.stackingOrder.forEach(WarpMotion.manage);
}
