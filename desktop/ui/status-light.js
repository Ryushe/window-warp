// The sidebar's status light is a tiny portal: open while shortcuts are on,
// shut to a thin line while they are paused. It only draws while it changes or
// is pointed at, and the plain dot stays in charge without animations.
(() => {
    const draw = window.WarpDraw, button = document.querySelector("#toggle"), dot = button?.querySelector(".dot");
    if (!draw || !dot || !window.MutationObserver) return;
    const canvas = document.createElement("canvas");
    canvas.className = "status-portal"; canvas.setAttribute("aria-hidden", "true");
    dot.append(canvas);
    const open = {p:0, v:0};
    let on = null, stop = null, clock = 0, pulse = null, over = false, colors = null;
    function paint(ms, step) {
        const view = draw.surface(canvas, 3);
        if (!view || !view.w) return false;
        const {ctx, w} = view, {clamp, mix, ease, span, css, TAU} = draw, c = w / 2;
        colors ??= draw.pageColors(ctx);
        open.v += ((on ? 1 : 0) - open.p) * (on ? .15 : .2) * step - open.v * Math.min(1, (on ? .26 : .5) * step);
        open.p += open.v * step;
        const p = Math.max(0, open.p), wave = pulse === null ? 1 : span(ms, pulse, pulse + 760);
        ctx.clearRect(0, 0, w, w);
        draw.portal(ctx, {x:c, y:c, rx:mix(7.5, 8.5, p), ry:mix(.75, 8.5, p), time:ms / 1000, colors, power:mix(.75, 1, clamp(p)), alpha:mix(.6, 1, clamp(p)), hole:clamp(p * 2)});
        if (p > .05) {
            const core = ctx.createRadialGradient(c, c, 0, c, c, 6.5 * p);
            core.addColorStop(0, "rgba(130,255,170,1)"); core.addColorStop(.42, "rgba(61,190,110,1)"); core.addColorStop(1, "rgba(61,190,110,0)");
            ctx.fillStyle = core; ctx.beginPath(); ctx.arc(c, c, 6.5 * p, 0, TAU); ctx.fill();
        }
        if (wave > 0 && wave < 1) {
            const r = 9 + ease.out(wave) * (c - 10);
            ctx.strokeStyle = css(colors.ring, (1 - wave) * .85); ctx.lineWidth = 1.8 * (1 - wave) + .3;
            ctx.beginPath(); ctx.arc(c, c, r, 0, TAU); ctx.stroke();
        }
        return over || wave < 1 || Math.abs(open.p - (on ? 1 : 0)) > .003 || Math.abs(open.v) > .003;
    }
    function run() {
        if (stop || !draw.moving()) return;
        const from = clock;
        let last = 0;
        stop = draw.animate(ms => {
            clock = from + ms;
            const more = paint(clock, Math.min(3, (ms - last) / 16.7));
            last = ms;
            if (!more) stop = null;
            return more;
        });
    }
    function update() {
        const next = button.classList.contains("is-on");
        if (next === on) return;
        if (next) pulse = clock + 110;
        on = next;
        run();
    }
    new MutationObserver(update).observe(button, {attributes:true, attributeFilter:["class"]});
    // Theme and animation choices repaint it in the new look.
    new MutationObserver(() => { colors = null; run(); }).observe(document.documentElement, {attributes:true, attributeFilter:["data-theme", "data-motion", "style"]});
    button.addEventListener("pointerenter", () => { over = true; run(); });
    button.addEventListener("pointerleave", () => { over = false; });
    update();
})();
