// Shows a shortcut as keycaps held inside a portal. A new key pops out of it,
// a deleted one is swallowed, and it shuts when no keys are left. The real
// input and buttons underneath stay in charge and work without this.
(() => {
    const draw = window.WarpDraw;
    const LABELS = {Left:"←", Right:"→", Up:"↑", Down:"↓", Semicolon:";", Quote:"'", Backquote:"`", Comma:",", Period:".", Slash:"/", Backslash:"\\", Minus:"-", Equal:"=", BracketLeft:"[", BracketRight:"]"};
    const GAP = 9, SWALLOW = 270, resets = new WeakMap();
    const spring = (s, goal, step, stiff = .16, drag = .3) => { s.v += (goal - s.p) * stiff * step - s.v * Math.min(1, drag * step); s.p += s.v * step; };
    const still = (s, goal) => Math.abs(s.p - goal) < .002 && Math.abs(s.v) < .002;

    function attach(root, input, remove) {
        if (!draw || !input || !window.MutationObserver || !window.ResizeObserver) return;
        const box = document.createElement("span"), canvas = document.createElement("canvas"), layer = document.createElement("span");
        box.className = "key-box"; layer.className = "key-caps";
        canvas.setAttribute("aria-hidden", "true"); layer.setAttribute("aria-hidden", "true");
        input.replaceWith(box);
        box.append(input, canvas, layer);
        let caps = [], stop = null, colors = null, clock = 0, last = 0, flare = -1e4, wasSeen = false;
        const open = {p:0, v:0}, reach = {p:40, v:0};

        // The keys to show, taken from the controls this decorates.
        function names() {
            const mods = [...root.querySelectorAll("[data-mod]")].filter(button => button.getAttribute("aria-pressed") === "true").map(button => button.dataset.mod);
            const key = root.dataset.shortcutKey || "";
            return key ? [...mods, key] : mods.length ? [...mods, ""] : [];
        }
        function cap(name) {
            const el = document.createElement("span"), modifier = SHORTCUT_MODS.includes(name);
            el.className = `keycap${name ? modifier ? "" : " main" : " waiting"}`;
            el.textContent = name ? LABELS[name] || name : "key";
            if (name) {
                const cross = document.createElement("span");
                cross.className = "keycap-remove"; cross.textContent = "×"; cross.title = `Remove ${name}`;
                cross.addEventListener("click", (event) => { event.preventDefault(); if (!input.disabled) remove(name, modifier); });
                el.append(cross);
            }
            layer.append(el);
            return {name, el, width:el.offsetWidth, x:null, size:{p:0, v:0}, left:null};
        }
        function update() {
            const next = names(), kept = caps.filter(c => c.left === null);
            const same = next.length === kept.length && next.every((name, i) => kept[i].name === name);
            if (!same) {
                const pool = [...kept];
                const order = next.map(name => {
                    const i = pool.findIndex(c => c.name === name);
                    return i < 0 ? cap(name) : pool.splice(i, 1)[0];
                });
                for (const c of pool) c.left = clock;
                caps = [...order, ...caps.filter(c => c.left !== null)];
            }
            run();
        }
        function clear() { layer.replaceChildren(); caps = []; open.p = open.v = 0; }
        function paint(ms) {
            const step = Math.min(3, Math.max(0, ms - last) / 16.7);
            last = ms; clock = ms;
            const view = draw.surface(canvas);
            if (!view || !view.w) return false;
            const {ctx, w, h} = view, {ease, span, clamp, mix} = draw;
            colors ??= draw.pageColors(ctx);
            const live = caps.filter(c => c.left === null), full = live.reduce((sum, c) => sum + c.width + GAP, -GAP);
            let at = w / 2 - full / 2, busy = false;
            for (const c of live) {
                const goal = at + c.width / 2;
                c.x ??= {p:mix(w / 2, goal, .35), v:0};
                spring(c.x, goal, step, .14, .34); spring(c.size, 1, step, .17, .27);
                if (!still(c.x, goal) || !still(c.size, 1)) busy = true;
                c.el.style.transform = `translate(${c.x.p.toFixed(2)}px, ${(h / 2 + (1 - Math.min(1, c.size.p)) * 12).toFixed(2)}px) translate(-50%, -50%) scale(${Math.max(0, c.size.p).toFixed(3)})`;
                c.el.style.opacity = clamp(c.size.p * 3).toFixed(2);
                at += c.width + GAP;
            }
            for (const c of caps.filter(c => c.left !== null)) {
                // Down it goes: pulled to the middle, stretched thin and turned.
                const p = span(ms, c.left, c.left + SWALLOW), q = ease.in(p) * .8 + p * .2, side = Math.sign((c.x?.p ?? w / 2) - w / 2) || 1;
                c.el.style.transform = `translate(${mix(c.x?.p ?? w / 2, w / 2, q).toFixed(2)}px, ${(h / 2 + Math.sin(p * Math.PI) * -7 + q * 6).toFixed(2)}px) translate(-50%, -50%) rotate(${(side * q * 95).toFixed(1)}deg) scale(${((1 - q) * (1 + p * .5)).toFixed(3)}, ${((1 - q) * (1 - p * .35)).toFixed(3)})`;
                c.el.style.opacity = clamp((1 - q) * 4).toFixed(2);
                if (p >= 1) { c.el.remove(); caps.splice(caps.indexOf(c), 1); flare = ms; }
                busy = true;
            }
            // It stays open until the last key is through.
            const goal = caps.length ? 1 : 0, wide = Math.min(w / 2 - 14, Math.max(live.length ? full / 2 + 34 : reach.p * .8, 44));
            spring(open, goal, step, .12, .3); spring(reach, wide, step, .12, .32);
            if (!still(open, goal) || Math.abs(reach.p - wide) > .3) busy = true;
            const hot = Math.exp(-Math.max(0, ms - flare) / 130);
            if (hot > .02) busy = true;
            ctx.clearRect(0, 0, w, h);
            if (open.p > .03) draw.portal(ctx, {x:w / 2, y:h / 2, rx:reach.p * (1 + hot * .06), ry:h * .37 * (1 + hot * .1), open:Math.max(0, open.p), time:ms / 1000, colors, power:.85 + hot * .7, rim:.62, alpha:clamp(open.p * 3)});
            // It keeps turning only while this field is taking keys.
            return busy || (document.hasFocus() && document.activeElement === input);
        }
        function run() {
            if (!draw.moving()) { stop?.(); stop = null; if (caps.length) clear(); return; }
            if (!canvas.clientWidth || stop) return;
            const from = clock;
            stop = draw.animate(ms => { const more = paint(from + ms); if (!more) stop = null; return more; });
        }
        new MutationObserver(update).observe(root, {attributes:true, subtree:true, attributeFilter:["aria-pressed", "data-shortcut-key"]});
        // Keys pop out again each time the field comes into view.
        new ResizeObserver(() => {
            const seen = canvas.clientWidth > 0;
            if (seen && !wasSeen) { clear(); colors = null; update(); }
            else if (seen) run();
            wasSeen = seen;
        }).observe(box);
        input.addEventListener("focus", run);
        resets.set(root, () => { clear(); colors = null; stop?.(); stop = null; });
    }
    // Empties the portal, so the next shortcut shown opens it again.
    window.WarpKeys = {attach, reset(root) { resets.get(root)?.(); }};
})();
