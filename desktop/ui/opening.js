// The opening animation: loose windows are swept into the vortex from the app
// icon, then its portal opens onto the app. It draws on one canvas above the
// page, never takes input, and ends early on the first key or click.
(function (root) {
    "use strict";
    const { TAU, clamp, span, mix, smooth, ease, noise, blend, css, palette } = root.WarpDraw;
    const DURATION = 2320;
    const REVEAL = 1540;
    // Everything is measured in the icon's own 512-unit space, from the portal.
    const PORTAL = { rx: 122, ry: 36 };
    const TILT = .4;
    const LIFT = -132; // The middle of the view, seen from the portal.

    // Where each loose window starts (fractions of the view), when it is caught.
    const WINDOWS = [
        { x: -.40, y: -.34, w: 168, h: 112, at: 0, turn: 1.35, lean: -.05 },
        { x: .37, y: -.38, w: 138, h: 98, at: 70, turn: 1.6, lean: .06 },
        { x: -.33, y: .26, w: 122, h: 84, at: 150, turn: 1.45, lean: .04 },
        { x: .42, y: .16, w: 156, h: 106, at: 220, turn: 1.7, lean: -.04 },
        { x: -.10, y: -.45, w: 108, h: 76, at: 300, turn: 1.5, lean: .03 },
        { x: .16, y: .38, w: 116, h: 80, at: 360, turn: 1.8, lean: -.06 },
    ];
    const STREAKS = Array.from({ length: 84 }, (_, i) => ({
        angle: (i + noise(i) * .8) / 84 * TAU, near: .25 + noise(i, 6) * .75, size: .5 + noise(i, 3) * 1.4, tint: noise(i, 7),
    }));

    // A caught window drifts, then winds down the funnel into the portal.
    function flight(item, p, view) {
        const x = item.x * view.w, y = item.y * view.h + LIFT;
        const side = (y - LIFT) * .3 / TILT, height = y - side * TILT;
        const angle = Math.atan2(side, x) + item.turn * TAU * p ** 1.3;
        const down = smooth(p) ** 1.25, funnel = 240 * (1 - down) ** .62;
        const radius = mix(Math.hypot(x, side), funnel, smooth(clamp(p * 1.7)));
        return {
            x: Math.cos(angle) * radius, behind: Math.sin(angle) < -.05 && p > .2,
            y: mix(mix(height, -262, smooth(clamp(p * 2.2))), 2, down) + Math.sin(angle) * radius * TILT,
        };
    }
    function caught(ctx, item, p, view, colors, alpha) {
        const here = flight(item, p, view), before = flight(item, Math.max(0, p - .012), view);
        const vx = here.x - before.x, vy = here.y - before.y;
        const speed = clamp(Math.hypot(vx, vy) / 26), way = Math.atan2(vy, vx), size = mix(1, .1, p ** 1.7);
        if (p > .03) root.WarpDraw.wake(ctx, {
            at: (q) => flight(item, Math.max(0, q), view), from: p - .2 * clamp(p * 3), to: p,
            width: 26 * size, colors, alpha: alpha * clamp(p * 4),
        });
        ctx.save();
        ctx.translate(here.x, here.y);
        ctx.rotate(way); ctx.scale(1 + speed * .75, 1 - speed * .42); ctx.rotate(-way);
        ctx.rotate(item.lean + p * p * 1.4 * Math.sign(item.turn - 1.55 || 1));
        ctx.scale(size, size);
        ctx.globalAlpha = alpha;
        root.WarpDraw.pane(ctx, { w: item.w, h: item.h, colors, thin: 1 / Math.sqrt(size) });
        ctx.restore();
    }

    // Draws the exact frame at `ms`. Frames depend only on time and size.
    function frame(ctx, width, height, ms, colors) {
        const scale = Math.min(width * .92, height) * .68 / 512;
        const view = { w: width / scale, h: height / scale };
        const open = span(ms, REVEAL, DURATION - 60), wide = ease.inOut(open), time = ms / 1000;
        ctx.clearRect(0, 0, width, height);
        ctx.fillStyle = css(colors.bg); ctx.fillRect(0, 0, width, height);
        ctx.save();
        ctx.translate(width / 2, height / 2 - LIFT * scale); ctx.scale(scale, scale);

        const born = ease.back(span(ms, 60, 520), 1.4);
        const pulled = WINDOWS.map((item) => span(ms, 250 + item.at, 1010 + item.at));
        // Each window that goes through makes the portal flare for a moment.
        const flare = WINDOWS.reduce((sum, item) => sum + (ms > 990 + item.at ? Math.exp(-(ms - 990 - item.at) / 95) : 0), 0);
        const mouth = born * (1 + .06 * Math.min(1.6, flare)), power = .9 + Math.min(.7, flare * .5);

        // Light the portal throws on the ground and up the funnel.
        if (born > 0 && open < 1) {
            const glow = ctx.createRadialGradient(0, 0, 0, 0, 0, 330), strength = (colors.light ? .13 : .16) * clamp(born) * power * (1 - open);
            glow.addColorStop(0, css(colors.ring, strength)); glow.addColorStop(.45, css(colors.ring, strength * .32)); glow.addColorStop(1, css(colors.ring, 0));
            ctx.save(); ctx.scale(1, .55); ctx.fillStyle = glow; ctx.fillRect(-340, -640, 680, 980); ctx.restore();
        }

        const drain = ease.in(span(ms, REVEAL - 110, REVEAL + 230));
        const wound = ease.out(span(ms, 330, 1230));
        const spin = -TAU * 2.1 * (1 - ease.outFast(span(ms, 330, 1500))) + drain * 5;
        const settle = 1 + .07 * Math.sin(span(ms, 1130, 1500) * Math.PI) * (1 - span(ms, 1130, 1500));

        const target = Math.hypot(width, height) / 2 / scale * 1.12, middle = LIFT * wide;
        const rx = mix(PORTAL.rx, target, wide), ry = mix(PORTAL.ry, target, wide);
        const shown = smooth(span(open, .1, .5));
        if (open > 0) {
            // The app is already there: cut the portal out of the cover.
            ctx.save();
            ctx.globalCompositeOperation = "destination-out";
            ctx.fillStyle = `rgba(0,0,0,${shown})`;
            ctx.beginPath(); ctx.ellipse(0, middle, rx * .98, ry * .98, 0, 0, TAU); ctx.fill();
            ctx.restore();
        }
        const gate = { x: 0, y: middle, rx, ry, open: mouth, time, colors, power: power * (1 - span(open, .8, 1)), hole: 1 - shown, rim: mix(1, .42, wide) };
        if (born > 0) root.WarpDraw.portal(ctx, { ...gate, part: "back" });

        const behind = [], ahead = [];
        WINDOWS.forEach((item, i) => { if (pulled[i] < 1) (flight(item, pulled[i], view).behind ? behind : ahead).push(i); });
        const appear = (i) => ease.out(span(ms, i * 38, 260 + i * 38)) * (1 - span(pulled[i], .93, 1));
        for (const i of behind) caught(ctx, WINDOWS[i], pulled[i], view, colors, appear(i));
        if (wound > 0 && drain < 1) {
            ctx.save();
            ctx.translate(0, drain * 40); ctx.scale(mix(1, .25, drain), 1);
            root.WarpDraw.vortex(ctx, { from: Math.max(1 - wound, drain), spin, flare: settle * mix(.55, 1, wound), colors, alpha: 1 - span(drain, .75, 1), detail: 420 });
            ctx.restore();
        }
        if (born > 0) root.WarpDraw.portal(ctx, { ...gate, part: "front" });
        for (const i of ahead) caught(ctx, WINDOWS[i], pulled[i], view, colors, appear(i));

        const named = ease.out(span(ms, 1130, 1420)), gone = span(ms, REVEAL - 60, REVEAL + 120);
        if (named > 0 && gone < 1) {
            ctx.fillStyle = css(colors.ink, named * (1 - gone));
            ctx.font = "600 34px 'Segoe UI Variable Display', 'Segoe UI', system-ui, sans-serif";
            ctx.textAlign = "center"; ctx.textBaseline = "middle";
            ctx.fillText("Window Warp", 0, 96 + (1 - named) * 14 - gone * 30);
        }
        if (open > 0) {
            // Travelling through: streaks fly outward past the portal's rim.
            const flash = Math.sin(open * Math.PI);
            for (const s of STREAKS) {
                const a = rx * (1.04 + s.near * .5 * (1 - wide * .6)), length = target * .5 * s.near * flash ** 1.2;
                const c = Math.cos(s.angle), n = Math.sin(s.angle), k = ry / rx;
                ctx.strokeStyle = css(blend(colors.ring, colors.hot, s.tint), .8 * flash);
                ctx.lineWidth = s.size * (1 + wide * 2.4);
                ctx.beginPath(); ctx.moveTo(a * c, middle + a * n * k); ctx.lineTo((a + length) * c, middle + (a + length) * n * k); ctx.stroke();
            }
        }
        ctx.restore();
    }

    // Plays on `canvas` and calls onReveal when the portal starts to open.
    // Returns a function that hurries it to the end.
    function play(canvas, { colors, onShown, onReveal, onDone, speed = 1 } = {}) {
        let clock = 0, last = null, rate = speed, shown = false, revealed = false, finished = false, tones = null, late = 0;
        function finish() {
            if (finished) return;
            finished = true;
            if (!revealed) { revealed = true; onReveal?.(); }
            onDone?.();
        }
        if (!canvas.getContext?.("2d")) { finish(); return finish; }
        const step = (now) => {
            // A slow frame while the app loads pauses the picture, not skips it.
            // A computer that is always this slow gets the app, not the show.
            const gap = last === null ? 0 : now - last;
            clock += Math.min(48, gap) * rate;
            late += Math.max(0, gap - 48);
            last = now;
            if (!revealed && clock >= REVEAL + 90) { revealed = true; onReveal?.(); }
            if (clock >= DURATION || late > 1200) return false;
            const view = root.WarpDraw.surface(canvas);
            tones ??= colors ? palette(colors) : root.WarpDraw.pageColors(view.ctx);
            frame(view.ctx, view.w, view.h, clock, tones);
            if (!shown) { shown = true; onShown?.(); }
            return true;
        };
        const next = (now) => {
            if (finished) return;
            let more = false;
            try { more = step(now); } catch (error) { console.error(error); }
            if (more) handle = root.requestAnimationFrame(next); else finish();
        };
        let handle = root.requestAnimationFrame(next);
        return () => {
            if (finished) return;
            clock = Math.max(clock, REVEAL);
            rate = Math.max(rate, 3);
        };
    }

    // Runs the opening over this page. The page underneath is live throughout.
    async function open({ launch = false } = {}) {
        const page = root.document.documentElement, canvas = root.document.getElementById("opening");
        if (!canvas || page.dataset.opening || !root.WarpDraw.moving()) return;
        page.dataset.opening = "starting";
        // Started hidden at sign-in: wait until the window is first shown.
        if (launch) await shownOnce();
        const skips = ["keydown", "pointerdown", "wheel"];
        let hurry = null;
        hurry = play(canvas, {
            onShown() { page.dataset.opening = "covered"; },
            onReveal() { page.dataset.opening = "arriving"; },
            onDone() {
                if (hurry) for (const name of skips) root.removeEventListener(name, hurry, true);
                delete page.dataset.opening;
            },
        });
        if (page.dataset.opening) for (const name of skips) root.addEventListener(name, hurry, { capture: true, passive: true });
    }
    async function shownOnce() {
        const native = root.__TAURI__;
        try {
            const shown = new Promise((resolve) => {
                native.event.listen("warp-shown", resolve).catch(() => {});
                for (const name of ["focus", "pointermove", "keydown"]) root.addEventListener(name, resolve, { once: true });
            });
            if (!await native.window.getCurrentWindow().isVisible()) await shown;
        } catch { /* a page without the desktop app is always visible */ }
    }

    root.WarpOpening = { play, frame, palette, open, DURATION, REVEAL };
    if (root.document?.getElementById("opening")) open({ launch: true });
})(typeof window === "undefined" ? globalThis : window);
