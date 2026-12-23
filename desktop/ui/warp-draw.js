// Shared drawing for Window Warp's animations: the portal, the vortex from the
// app icon, and the light behind a moving window. Every function draws one
// moment from its arguments alone, so callers own the clock.
(function (root) {
    "use strict";
    const TAU = Math.PI * 2;
    const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
    const span = (t, from, to) => clamp((t - from) / (to - from));
    const mix = (a, b, p) => a + (b - a) * p;
    const smooth = (p) => p * p * (3 - 2 * p);
    const ease = {
        out: (p) => 1 - (1 - p) ** 3,
        outFast: (p) => 1 - (1 - p) ** 5,
        in: (p) => p ** 3,
        inOut: (p) => p < .5 ? 4 * p ** 3 : 1 - (-2 * p + 2) ** 3 / 2,
        // Overshoots, then settles: this is what makes things feel springy.
        back: (p, over = 1.7) => 1 + (over + 1) * (p - 1) ** 3 + over * (p - 1) ** 2,
    };
    // Fixed pseudo-random numbers, so nothing flickers between frames.
    const noise = (i, salt = 1) => { const v = Math.sin((i + 1) * 12.9898 * salt) * 43758.5453; return v - Math.floor(v); };

    function parse(color) {
        const hex = /^#([0-9a-f]{6})$/i.exec(String(color).trim());
        if (hex) return [0, 2, 4].map((i) => parseInt(hex[1].slice(i, i + 2), 16));
        const parts = String(color).match(/[\d.]+/g);
        return parts && parts.length >= 3 ? parts.slice(0, 3).map(Number) : [28, 27, 25];
    }
    const blend = (a, b, p) => a.map((v, i) => mix(v, b[i], p));
    const css = (c, alpha = 1) => `rgba(${c.map(Math.round).join(",")},${alpha})`;

    function palette(colors = {}) {
        const bg = parse(colors.bg || "#1c1b19"), ink = parse(colors.text || "#f3efe6");
        const light = bg[0] * .3 + bg[1] * .59 + bg[2] * .11 > 128;
        return {
            bg, ink, light,
            accent: parse(colors.chord || "#e4c07a"),
            ring: light ? [0, 158, 188] : [0, 229, 255],
            hot: light ? [0, 196, 226] : [214, 251, 255],
            back: light ? blend(bg, ink, .34) : blend(bg, ink, .17),
            pane: blend(bg, ink, light ? .05 : .13),
            deep: light ? [8, 44, 56] : [4, 16, 22],
        };
    }
    // The theme's colors, read from the page and turned into numbers.
    function pageColors(ctx) {
        const style = root.getComputedStyle(root.document.documentElement);
        const read = (name) => {
            const value = style.getPropertyValue(name).trim();
            if (!value) return undefined;
            ctx.fillStyle = "#000"; ctx.fillStyle = value;
            return ctx.fillStyle;
        };
        return palette({ bg: read("--bg"), text: read("--text"), chord: read("--chord") });
    }

    // How far the rim wanders at this angle: slow swells with quick licks on top.
    function wander(angle, time, rough) {
        return 1 + rough * (.5 * Math.sin(angle * 2 + time * 1.3) + .34 * Math.sin(angle * 5 - time * 2.6) + .26 * Math.sin(angle * 9 + time * 4.1));
    }

    // A portal: a hole with depth, light winding down into it, and a live rim.
    // `part` draws only what is behind ("back") or in front of ("front") a thing
    // coming through it. `open` runs from a shut line (0) to fully open (1).
    function portal(ctx, { x, y, rx, ry, open = 1, time = 0, colors, power = 1, part = "all", alpha = 1, hole = 1, rim = 1 }) {
        rx *= clamp(open * 1.5, 0, 1 + Math.max(0, open - 1)); ry *= Math.max(.02, open);
        if (rx < .6 || alpha <= 0) return;
        const small = rx < 26, steps = small ? 40 : 84, lean = Math.max(.02, ry / rx), flat = Math.min(1, lean), rough = small ? .05 : .035;
        ctx.save();
        ctx.translate(x, y);
        const base = ctx.globalAlpha * alpha;
        const outline = (scale, salt = 0, drop = 0) => {
            for (let i = 0; i <= steps; i++) {
                const a = i / steps * TAU, r = scale * wander(a, time + salt, rough);
                ctx.lineTo(Math.cos(a) * rx * r, Math.sin(a) * ry * r + drop);
            }
            ctx.closePath();
        };
        if (part !== "front") {
            // Light spilling out around the opening.
            ctx.save();
            ctx.scale(1, lean);
            const reach = rx * 1.75, halo = ctx.createRadialGradient(0, 0, rx * .72, 0, 0, reach);
            halo.addColorStop(0, css(colors.ring, 0)); halo.addColorStop(.27, css(colors.ring, .4)); halo.addColorStop(.48, css(colors.ring, .15)); halo.addColorStop(1, css(colors.ring, 0));
            ctx.globalAlpha = base * clamp(power);
            ctx.fillStyle = halo; ctx.beginPath(); ctx.arc(0, 0, reach, 0, TAU); ctx.fill();
            ctx.restore();
            // The hole, its walls and the light winding down into it.
            const depth = (1 - flat) * rx * .5;
            ctx.save();
            ctx.beginPath(); outline(.97); ctx.clip();
            ctx.globalAlpha = base * hole;
            ctx.fillStyle = css(colors.deep); ctx.fillRect(-rx * 1.2, -ry * 1.2, rx * 2.4, ry * 2.4);
            ctx.scale(1, lean);
            const sink = depth / lean, glow = ctx.createRadialGradient(0, sink * .5, rx * .12, 0, 0, rx);
            glow.addColorStop(0, css(colors.ring, 0)); glow.addColorStop(.55, css(colors.ring, .1)); glow.addColorStop(1, css(colors.ring, .5));
            ctx.globalAlpha = base * hole * clamp(power);
            ctx.fillStyle = glow; ctx.beginPath(); ctx.arc(0, 0, rx * 1.1, 0, TAU); ctx.fill();
            const walls = small ? 0 : 5;
            for (let i = 0; i < walls; i++) {
                // Rings travel inward: the eye reads them as a tunnel.
                const p = (i + (time * .9) % 1) / walls, r = (1 - p) ** 1.25;
                ctx.globalAlpha = base * hole * .3 * Math.sin(p * Math.PI) * clamp(power);
                ctx.strokeStyle = css(colors.ring); ctx.lineWidth = Math.max(.5, rx * .03 * (1 - p));
                ctx.beginPath(); ctx.arc(0, sink * p, rx * r, 0, TAU); ctx.stroke();
            }
            // Each arm is one tapered shape, brightest where it leaves the rim.
            const arms = small ? 4 : 9, bits = small ? 9 : 18;
            for (let k = 0; k < arms; k++) {
                const turn = (k + noise(k, 2) * .5) / arms * TAU + time * mix(1.5, 2.5, noise(k, 3)), sweep = mix(1.9, 3.1, noise(k)), wide = mix(.1, .3, noise(k, 4)) * (small ? 1.5 : 1);
                const bright = k % 3 === 0, fade = ctx.createRadialGradient(0, sink, 0, 0, 0, rx);
                fade.addColorStop(0, css(colors.ring, 0)); fade.addColorStop(.3, css(colors.ring, .12));
                fade.addColorStop(.8, css(bright ? blend(colors.ring, colors.hot, .5) : colors.ring, bright ? .7 : .4)); fade.addColorStop(1, css(bright ? colors.hot : colors.ring, bright ? .9 : .55));
                const edge = (p, side) => {
                    const a = turn + p * sweep + side * wide * (1 - p) ** .7, r = mix(1.04, .04, p ** .8);
                    ctx.lineTo(Math.cos(a) * rx * r, Math.sin(a) * rx * r + sink * p);
                };
                ctx.globalAlpha = base * hole * clamp(power);
                ctx.fillStyle = fade; ctx.beginPath();
                for (let i = 0; i <= bits; i++) edge(i / bits, 0);
                for (let i = bits; i >= 0; i--) edge(i / bits, 1);
                ctx.closePath(); ctx.fill();
            }
            ctx.restore();
        }
        // The rim. Its near half goes in front of whatever is coming through.
        ctx.save();
        if (part !== "all") {
            const wide = rx * 2;
            ctx.beginPath(); ctx.rect(-wide, part === "front" ? 0 : -wide, wide * 2, wide); ctx.clip();
        }
        const heat = clamp(power, 0, 1.6), body = Math.max(small ? 1.3 : 1.6, rx * (small ? .13 : .07) * rim);
        for (const [grow, width, light, tone, salt] of [[1.02, 3.1, .16, 0, 0], [1.005, 1.7, .38, 0, .6], [1, 1, .95, 0, 0], [.99, .36, .9, 1, .3]]) {
            ctx.globalAlpha = base * light * clamp(heat);
            ctx.strokeStyle = css(blend(colors.ring, colors.hot, tone ? clamp(.35 + heat * .5) : 0));
            ctx.lineWidth = body * width * Math.sqrt(Math.max(.25, flat) ** .5); ctx.lineJoin = "round";
            ctx.beginPath(); outline(grow, salt); ctx.stroke();
        }
        if (!small) {
            // Licks of light thrown off the turning rim.
            for (let i = 0; i < 15; i++) {
                const life = (time * (.55 + noise(i, 3) * .5) + noise(i, 2)) % 1, a = noise(i) * TAU + time * 1.5 + life * .9;
                const r = 1 + life * (.1 + noise(i, 5) * .22), tail = .16 + noise(i, 7) * .2;
                ctx.globalAlpha = base * Math.sin(life * Math.PI) * .85 * clamp(heat);
                ctx.strokeStyle = css(blend(colors.ring, colors.hot, noise(i, 4))); ctx.lineCap = "round";
                ctx.lineWidth = Math.max(.7, rx * .022 * (1 - life * .6));
                ctx.beginPath();
                for (let j = 0; j <= 6; j++) {
                    const b = a - tail * j / 6, q = r - (r - 1) * j / 6;
                    ctx.lineTo(Math.cos(b) * rx * q, Math.sin(b) * ry * q);
                }
                ctx.stroke();
            }
        }
        ctx.restore();
        ctx.restore();
    }

    // One point on the vortex ribbon: t runs from the open top (0) to the tip
    // (1), in the icon's own 512-unit space measured from its portal. At spin 0
    // it settles into the pose of the app icon.
    const TILT = .4;
    function ribbon(t, spin, flare) {
        const angle = -.33 + spin - t * TAU * 3.12;
        const radius = 199 * (1 - t) ** .6 * flare;
        const taper = smooth(clamp(t / .17)) * clamp((1 - t) / .2) ** .8;
        const band = Math.min(radius * .92, mix(90, 50, t) * taper * flare), rise = mix(11, 13, t) * taper;
        const y = -292 + 266 * t + 34 * smooth(span(t, .88, 1)), x = -5;
        const c = Math.cos(angle), s = Math.sin(angle);
        return {
            depth: s, wall: mix(58, 26, t) * taper,
            ox: x + radius * c, oy: y + radius * TILT * s + rise,
            ix: x + (radius - band) * c, iy: y + (radius - band) * TILT * s - rise,
        };
    }
    function quad(ctx, color, ax, ay, bx, by, cx, cy, dx, dy) {
        ctx.fillStyle = ctx.strokeStyle = color;
        ctx.beginPath(); ctx.moveTo(ax, ay); ctx.lineTo(bx, by); ctx.lineTo(cx, cy); ctx.lineTo(dx, dy);
        ctx.closePath(); ctx.fill(); ctx.stroke();
    }
    function vortex(ctx, { from = 0, to = 1, spin = 0, flare = 1, colors, alpha = 1, detail = 260 }) {
        if (to - from < .004) return;
        const steps = Math.max(12, Math.round(detail * (to - from)));
        const points = Array.from({ length: steps + 1 }, (_, i) => ribbon(mix(from, to, i / steps), spin, flare));
        ctx.save();
        ctx.globalAlpha *= alpha;
        ctx.lineWidth = .9;
        // Far side first, showing the dark inside of the funnel, then the near
        // side. Higher turns cover the lower ones and shade them.
        for (const layer of ["wall", "far", "near"]) {
            for (let i = steps - 1; i >= 0; i--) {
                // Overlap the next piece, so no seams show between them.
                const a = points[i], b = points[Math.min(steps, i + 2)], depth = (a.depth + points[i + 1].depth) / 2;
                if ((depth > 0) !== (layer === "near")) continue;
                if (layer === "wall") {
                    const hang = smooth(clamp(-depth * 1.6));
                    quad(ctx, css(colors.back), a.ix, a.iy, b.ix, b.iy, b.ix, b.iy + b.wall * hang, a.ix, a.iy + a.wall * hang);
                    continue;
                }
                if (layer === "near") {
                    const under = a.wall * .42 * smooth(clamp(depth * 1.8));
                    quad(ctx, css(colors.back), a.ox, a.oy, b.ox, b.oy, b.ox, b.oy + under, a.ox, a.oy + under);
                }
                const hidden = smooth(clamp(-depth * 1.5)) * mix(.12, 1, smooth(span(mix(from, to, i / steps), .24, .42)));
                quad(ctx, css(blend(colors.ink, colors.back, layer === "far" ? hidden : 0)), a.ox, a.oy, b.ox, b.oy, b.ix, b.iy, a.ix, a.iy);
            }
        }
        ctx.restore();
    }

    const box = (ctx, x, y, w, h, r) => ctx.roundRect ? ctx.roundRect(x, y, w, h, r) : ctx.rect(x, y, w, h);
    // A loose window: a frame, a title bar and a hint of content.
    function pane(ctx, { w, h, colors, thin = 1, glass = 1, r = 9 }) {
        const bar = Math.min(19, h * .24);
        const base = ctx.globalAlpha;
        ctx.globalAlpha = base * glass;
        ctx.beginPath(); box(ctx, -w / 2, -h / 2, w, h, r);
        ctx.fillStyle = css(colors.pane); ctx.fill();
        ctx.fillStyle = css(blend(colors.back, colors.ink, .16));
        ctx.beginPath(); box(ctx, -w / 2 + 1, -h / 2 + 1, w - 2, bar, [r - 1, r - 1, 0, 0]); ctx.fill();
        ctx.globalAlpha = base;
        ctx.beginPath(); box(ctx, -w / 2, -h / 2, w, h, r);
        ctx.strokeStyle = css(blend(colors.back, colors.ink, .5)); ctx.lineWidth = 1.8 * thin; ctx.stroke();
        ctx.fillStyle = css(colors.accent); ctx.beginPath(); ctx.arc(-w / 2 + 12, -h / 2 + bar / 2, Math.min(3.4, bar * .2), 0, TAU); ctx.fill();
        ctx.fillStyle = css(blend(colors.back, colors.ink, .3), .8);
        if (h > 40) { ctx.fillRect(-w / 2 + 14, -h / 2 + bar + 14, w * .52, 5); ctx.fillRect(-w / 2 + 14, -h / 2 + bar + 26, w * .34, 5); }
    }

    // The light a moving thing leaves along its path. `at(p)` gives the path.
    function wake(ctx, { at, from, to, width, colors, alpha = 1, pieces = 22 }) {
        if (alpha <= 0 || to <= from) return;
        const base = ctx.globalAlpha;
        let a = at(to);
        ctx.lineCap = "butt";
        for (let i = 1; i <= pieces; i++) {
            const b = at(mix(to, from, i / pieces)), fade = (1 - i / pieces) ** 1.5;
            for (const [wide, light] of [[1, .28], [.45, .4], [.12, .7]]) {
                ctx.globalAlpha = base * alpha * light * fade;
                ctx.strokeStyle = css(blend(colors.ring, colors.hot, wide < .2 ? .8 : 0));
                ctx.lineWidth = Math.max(.6, width * wide * mix(.35, 1, fade));
                ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y); ctx.stroke();
            }
            a = b;
        }
        ctx.globalAlpha = base;
    }

    // Sizes a canvas for this display and hands back its context in CSS pixels.
    function surface(canvas, limit = 2) {
        const ctx = canvas.getContext?.("2d");
        if (!ctx) return null;
        const ratio = Math.min(limit, root.devicePixelRatio || 1), w = canvas.clientWidth, h = canvas.clientHeight;
        if (canvas.width !== Math.round(w * ratio) || canvas.height !== Math.round(h * ratio)) {
            canvas.width = Math.round(w * ratio); canvas.height = Math.round(h * ratio);
        }
        ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
        return { ctx, w, h };
    }
    // Calls draw(ms) each frame until it returns false. A drawing error only
    // ends the animation. Returns a function that stops it.
    function animate(draw, { maxStep = 48 } = {}) {
        let handle = 0, clock = 0, last = null, live = true;
        const next = (now) => {
            if (!live) return;
            clock += Math.min(maxStep, last === null ? 0 : now - last);
            last = now;
            try { live = draw(clock) !== false; } catch (error) { live = false; console.error(error); }
            if (live) handle = root.requestAnimationFrame(next);
        };
        handle = root.requestAnimationFrame(next);
        return () => { live = false; root.cancelAnimationFrame(handle); };
    }
    const moving = () => root.WarpMotion?.on !== false && !root.WarpMotion?.reduced;

    root.WarpDraw = { TAU, clamp, span, mix, smooth, ease, noise, blend, css, palette, pageColors, portal, vortex, pane, wake, box, surface, animate, moving };
})(typeof window === "undefined" ? globalThis : window);
