// While a workspace opens, its page shows a small map of the monitors with a
// portal under it. Each window flies out to its place when it really opens, so
// the picture is also the progress.
(() => {
    const draw = window.WarpDraw;
    const FLIGHT = 640, HEIGHT = 178;
    const shows = new Map();

    function layout(items, w) {
        const screens = [];
        for (const { workArea: a } of items) {
            if (a?.width > 0 && a.height > 0 && !screens.some((s) => s.x === a.x && s.y === a.y && s.width === a.width && s.height === a.height)) screens.push(a);
        }
        if (!screens.length) return null;
        const left = Math.min(...screens.map((s) => s.x)), top = Math.min(...screens.map((s) => s.y));
        const wide = Math.max(...screens.map((s) => s.x + s.width)) - left, tall = Math.max(...screens.map((s) => s.y + s.height)) - top;
        const room = HEIGHT - 72, scale = Math.min((w - 28) / wide, room / tall);
        const place = (r, inset) => ({
            x: w / 2 + (r.x + r.width / 2 - left - wide / 2) * scale, y: 8 + room / 2 + (r.y + r.height / 2 - top - tall / 2) * scale,
            w: Math.max(14, r.width * scale - inset), h: Math.max(10, r.height * scale - inset),
        });
        return { screens: screens.map((s) => place(s, 4)), slots: items.map(({ rect, workArea }) => place(rect?.width > 0 && rect.height > 0 ? rect : workArea, 11)) };
    }

    function start(show, items) {
        const { canvas } = show, { ease, span, mix, clamp, css } = draw;
        const plan = layout(items, canvas.clientWidth || 380);
        if (!plan) return;
        show.flights = new Map();
        show.failed = new Map();
        show.stop?.();
        show.stop = draw.animate((ms) => {
            show.now = ms;
            const view = draw.surface(canvas);
            if (!view) return false;
            const { ctx, w, h } = view, colors = show.colors ||= draw.pageColors(ctx), time = ms / 1000;
            ctx.clearRect(0, 0, w, h);
            const over = show.ended === null ? 0 : ms - Math.max(show.ended, show.last + FLIGHT) - 420;
            const born = span(ms, 0, 300), shut = ease.in(span(over, 0, 260));
            const gate = { x: w / 2, y: h - 27, rx: Math.min(84, w * .22), ry: Math.min(84, w * .22) * .23, open: ease.back(span(ms, 60, 460), 1.9) * (1 - shut), time, colors };
            for (const s of plan.screens) {
                ctx.beginPath(); draw.box(ctx, s.x - s.w / 2, s.y - s.h / 2, s.w, s.h, 6);
                ctx.globalAlpha = born; ctx.fillStyle = css(colors.back, .32); ctx.fill();
                ctx.strokeStyle = css(colors.ink, .22); ctx.lineWidth = 1.2; ctx.stroke();
            }
            ctx.globalAlpha = 1;
            // Where the windows still to come will land.
            plan.slots.forEach((s, i) => {
                const since = show.failed.has(i) ? span(ms - show.failed.get(i), 0, 260) : 0;
                if (show.flights.has(i) && ms > show.flights.get(i) + FLIGHT * .7) return;
                ctx.setLineDash?.([4, 4]);
                ctx.beginPath(); draw.box(ctx, s.x - s.w / 2, s.y - s.h / 2, s.w, s.h, 4);
                ctx.strokeStyle = since ? css([231, 160, 151], mix(.3, .95, since)) : css(colors.ring, .3 * born); ctx.lineWidth = 1.2; ctx.stroke();
                ctx.setLineDash?.([]);
                if (since) { ctx.beginPath(); ctx.moveTo(s.x, s.y - 6); ctx.lineTo(s.x, s.y + 1.5); ctx.moveTo(s.x, s.y + 5.2); ctx.lineTo(s.x, s.y + 6); ctx.lineCap = "round"; ctx.lineWidth = 2; ctx.stroke(); }
            });
            let push = 0;
            for (const at of show.flights.values()) push = Math.max(push, 1 - Math.abs(ms - at - 110) / 200);
            gate.power = 1 + .6 * Math.max(0, push);
            draw.portal(ctx, { ...gate, part: "back" });
            const flying = [...show.flights].filter(([, at]) => ms >= at).map(([i, at]) => ({ slot: plan.slots[i], p: (ms - at) / FLIGHT }));
            for (const { slot, p } of flying) {
                const q = ease.out(clamp(p)), from = { x: gate.x, y: gate.y + 12 }, turn = { x: mix(gate.x, slot.x, .12), y: Math.min(slot.y, gate.y - 60) };
                const at = (k) => ({ x: mix(mix(from.x, turn.x, k), mix(turn.x, slot.x, k), k), y: mix(mix(from.y, turn.y, k), mix(turn.y, slot.y, k), k) });
                const size = mix(.14, 1, ease.back(clamp(p * 1.05), 1.5)), here = at(q), speed = 1 - q;
                ctx.save();
                if (p < .5) {
                    // Hidden until it clears the near lip of the portal.
                    ctx.beginPath(); ctx.moveTo(w, 0); ctx.lineTo(w, gate.y);
                    for (let k = 0; k <= 24; k++) { const a = k / 24 * Math.PI; ctx.lineTo(gate.x + Math.cos(a) * gate.rx * .97, gate.y + Math.sin(a) * gate.ry * .97); }
                    ctx.lineTo(0, gate.y); ctx.lineTo(0, 0); ctx.closePath(); ctx.clip();
                }
                draw.wake(ctx, { at, from: Math.max(0, q - .5), to: q, width: Math.min(slot.w, slot.h) * size * .72, colors, alpha: span(1 - p, .06, .5) });
                ctx.translate(here.x, here.y);
                const lean = (slot.x - gate.x) / w * speed;
                ctx.transform(1 - speed * .16, lean * .5, -lean * .4, 1 + speed * .3, 0, 0);
                draw.pane(ctx, { w: slot.w * size, h: slot.h * size, colors, r: 4 });
                if (p < 1.3) { ctx.beginPath(); draw.box(ctx, -slot.w * size / 2, -slot.h * size / 2, slot.w * size, slot.h * size, 4); ctx.strokeStyle = css(colors.ring, clamp(1.3 - p)); ctx.lineWidth = 1.8; ctx.stroke(); }
                ctx.restore();
                const ring = span(p, .72, 1.4);
                if (ring > 0 && ring < 1) {
                    const out = ease.out(ring) * 9;
                    ctx.beginPath(); draw.box(ctx, slot.x - slot.w / 2 - out, slot.y - slot.h / 2 - out, slot.w + out * 2, slot.h + out * 2, 4 + out);
                    ctx.strokeStyle = css(colors.ring, (1 - ring) ** 2 * .8); ctx.lineWidth = 2 * (1 - ring); ctx.stroke();
                }
            }
            draw.portal(ctx, { ...gate, part: "front" });
            if (over > 300) { finish(show); return false; }
            return true;
        });
    }
    function finish(show) {
        show.stop?.(); show.stop = null;
        clearTimeout(show.guard);
        if (shows.get(show.id) === show) shows.delete(show.id);
        show.host.classList.add("leaving");
        setTimeout(() => show.host.remove(), 240);
    }
    // Shows the flight of workspace `id` after `anchor`. Null when animations
    // are off. `landed` settles once the last window is in place.
    function watch(id, anchor) {
        if (!draw?.moving() || !anchor) return null;
        const canvas = document.createElement("canvas");
        if (!canvas.getContext) return null;
        shows.get(id)?.host.remove();
        const host = document.createElement("div");
        host.className = "workspace-flight";
        host.setAttribute("aria-hidden", "true");
        host.append(canvas);
        const show = { id, anchor, host, canvas, now: 0, last: -FLIGHT, ended: null, flights: new Map(), failed: new Map(), stop: null };
        shows.set(id, show);
        return {
            // Call when the request is over, whether or not anything was shown.
            end() { if (!show.stop) { shows.delete(id); host.remove(); return; } show.ended ??= show.now; show.guard = setTimeout(() => finish(show), 4000); },
            landed: () => show.stop ? new Promise((done) => setTimeout(done, Math.min(1500, Math.max(0, show.last + FLIGHT + 120 - show.now)))) : Promise.resolve(),
        };
    }
    function progress(event) {
        const show = shows.get(event?.id);
        if (!show) return;
        if (event.step === "start") { show.anchor.after(show.host); start(show, event.items || []); return; }
        if (event.step === "item") {
            if (!event.restored) { show.failed.set(event.index, show.now); return; }
            // Windows that were already open would otherwise leave all at once.
            show.last = Math.max(show.now, show.last + 120);
            show.flights.set(event.index, show.last);
        }
    }
    window.__TAURI__?.event?.listen?.("workspace-progress", (event) => progress(event.payload));
    window.WarpFlight = { watch };
})();
