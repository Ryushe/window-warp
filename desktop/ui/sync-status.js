(() => {
    const native = window.__TAURI__, draw = window.WarpDraw;
    let revision = -1, timer = null, stop = null, phase = "", finish = null;
    const colors = draw?.palette({bg:"#262421", text:"#f3efe6", chord:"#e4c07a"});
    // The app icon's vortex spins over its portal while a sync runs. Success
    // sends it down the portal, which turns to face you around a check mark.
    // Anything that needs attention shuts the portal instead.
    function paint(ms) {
        const view = draw.surface(document.querySelector("#tornado"));
        if (!view) return false;
        const {ctx, w, h} = view, {ease, span, mix, clamp} = draw, time = ms / 1000;
        const since = finish === null ? 0 : ms - finish, good = phase === "success";
        const fall = ease.inOut(span(since, 0, 340)), turn = ease.back(span(since, 230, 640), 2.4);
        const born = ease.back(span(ms, 0, 320), 1.8), wound = ease.out(span(ms, 80, 620));
        ctx.clearRect(0, 0, w, h);
        ctx.save();
        ctx.translate(w / 2, h / 2);
        const s = h / 512;
        const open = born * (good || finish === null ? 1 : 1 - ease.in(span(since, 180, 420)));
        const mark = good ? turn : 0;
        const gate = {x:0, y:mix(.33 * h, 0, clamp(mark, 0, 1.1)), rx:mix(.25, .33, mark) * h, ry:mix(.075, .33, mark) * h, open, time, colors, power:1 + .6 * Math.max(0, 1 - Math.abs(since - 300) / 260) * (finish === null ? 0 : 1)};
        draw.portal(ctx, {...gate, part:"back"});
        if (fall < 1 && wound > 0) {
            ctx.save();
            ctx.translate(0, .33 * h + fall * 6); ctx.scale(s * .98 * mix(1, .3, fall), s * .98);
            draw.vortex(ctx, {from:Math.max(1 - wound, fall), spin:-time * 7.2 - fall * 4, flare:1 + .05 * Math.sin(time * 5), colors, detail:120});
            ctx.restore();
        }
        draw.portal(ctx, {...gate, part:"front"});
        const sign = ease.back(span(since, 330, 640), 2.6);
        if (finish !== null && sign > 0) {
            ctx.save();
            ctx.scale(sign * h / 60, sign * h / 60);
            ctx.lineCap = ctx.lineJoin = "round"; ctx.lineWidth = 3.6;
            ctx.strokeStyle = ctx.fillStyle = good ? "#f3efe6" : phase === "error" ? "#e7a097" : "#e4c07a";
            ctx.beginPath();
            if (good) { ctx.moveTo(-7, .5); ctx.lineTo(-2, 5.5); ctx.lineTo(7.5, -5); ctx.stroke(); }
            else { ctx.moveTo(0, -12); ctx.lineTo(0, 3); ctx.stroke(); ctx.beginPath(); ctx.arc(0, 11, 2.4, 0, draw.TAU); ctx.fill(); }
            ctx.restore();
        }
        ctx.restore();
        // Nothing moves once the result has settled.
        return finish === null || since < (good ? 1100 : 700);
    }
    function animate(next) {
        const before = phase;
        phase = next;
        if (!draw?.moving() || !document.querySelector("#tornado")?.getContext) { stop?.(); stop = null; return; }
        // A result reuses the running clock, so the vortex never jumps.
        if (stop && before === "progress") return;
        stop?.();
        finish = null;
        // A result that arrives on its own starts with the vortex already up.
        const head = next === "progress" ? 0 : 700;
        stop = draw.animate(ms => {
            if (finish === null && phase !== "progress") finish = ms + head;
            const more = paint(ms + head);
            if (!more) stop = null;
            return more;
        });
    }
    function render(notice) {
        if (!notice || notice.revision < revision) return;
        revision = notice.revision;
        clearTimeout(timer);
        document.body.className = notice.phase;
        document.querySelector("#message").textContent = notice.message;
        animate(notice.phase);
        if (notice.phase !== "progress") timer = setTimeout(() => {
            native.core.invoke("hide_sync_notice", {id:notice.id, revision:notice.revision}).catch(() => {});
        }, notice.phase === "success" ? 5000 : 9000);
    }
    native.event.listen("warp-sync-notice", event => render(event.payload))
        .then(() => native.core.invoke("current_sync_notice"))
        .then(render).catch(() => {});
})();
