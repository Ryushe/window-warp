const native = window.__TAURI__, draw = window.WarpDraw;
const CENTER = 130;
let current = null, revision = 0, slots = [], stop = null, closing = false;
const svg = (name, attrs, text) => {
    const node = document.createElementNS("http://www.w3.org/2000/svg", name);
    for (const [key,value] of Object.entries(attrs)) node.setAttribute(key, value);
    if (text !== undefined) node.textContent = text;
    return node;
};
function build(view) {
    const holder = document.querySelector("#slots");
    const count = view.labels.length, few = count <= 4, radius = few ? 88 : 100;
    const width = few ? 100 : 84, height = few ? 42 : 34;
    slots = view.labels.map((label, index) => {
        const angle = -Math.PI / 2 + index * 2 * Math.PI / count;
        // Compact the outer labels so all eight remain separate within 260px.
        const x = Math.max(width/2+1, Math.min(259-width/2, CENTER + radius * Math.cos(angle)));
        let y = CENTER + radius * Math.sin(angle);
        if (!few && index === 0) y = 18;
        if (!few && index === count/2) y = 242;
        const group = svg("g", {role:"option", "aria-label":label});
        group.append(svg("title", {}, label), svg("rect", {x:x-width/2,y:y-height/2,width,height}));
        const compact = label.trim().replace(/\s+/g," ");
        const letters = Array.from(compact);
        const limit = few ? 30 : 23;
        const short = letters.length > limit ? letters.slice(0,limit-1).join("") + "…" : compact;
        const room = few ? 14 : 11, shown = Array.from(short), space = shown.slice(0, room + 1).lastIndexOf(" ");
        const cut = shown.length <= room ? shown.length : space > 2 && shown.length - space <= room + 4 ? space : room - 1;
        const rest = shown.slice(cut).join("").trim();
        group.append(svg("text", {x,y:rest ? y-4 : y+3.5}, `${index+1}. ${shown.slice(0,cut).join("")}`));
        if (rest) group.append(svg("text", {x,y:y+10}, rest));
        return {group, x, y, width, lean:0, pace:0, chosen:false};
    });
    holder.replaceChildren(...slots.map(slot => slot.group));
}
function choose(view) {
    slots.forEach((slot, index) => {
        slot.chosen = view.selected === index;
        slot.group.setAttribute("aria-selected", slot.chosen);
        slot.group.setAttribute("class", slot.chosen ? "selected" : "");
    });
}
// Draws the portal and puts each label where it is at this moment. The labels
// can be read and chosen from the first frame; only their arrival is springy.
function paint(ms, step, shut) {
    const view = draw.surface(document.querySelector("#portal"));
    if (!view) return;
    const {ctx, w} = view, {ease, span, clamp, mix} = draw, colors = paint.colors ??= draw.pageColors(ctx);
    ctx.clearRect(0, 0, w, w);
    ctx.save();
    ctx.scale(w / 260, w / 260);
    const leave = ease.in(shut), open = ease.back(span(ms, 0, 300), 2.2) * (1 - leave);
    slots.forEach((slot, index) => {
        const p = span(ms, 20 + index * 16, 290 + index * 16), out = ease.back(p, 1.9) * (1 - leave);
        // A damped spring, so the label under the pointer bounces toward it.
        slot.pace += ((slot.chosen ? 1 : 0) - slot.lean) * step * .9 - slot.pace * Math.min(1, step * .34);
        slot.lean += slot.pace * step * .22;
        const dx = slot.x - CENTER, dy = slot.y - CENTER, far = Math.hypot(dx, dy) || 1, push = slot.lean * 5;
        const size = mix(.2, 1, clamp(ease.out(p) * (1 - leave))) * (1 + slot.lean * .045);
        // Stay inside the popup, even while springing past the end.
        const half = slot.width / 2 * size, x = clamp(CENTER + dx * out + dx / far * push, half + 1, 259 - half);
        const y = clamp(CENTER + dy * out + dy / far * push, 18 * size, 260 - 18 * size);
        slot.group.setAttribute("transform", `translate(${x.toFixed(2)} ${y.toFixed(2)}) scale(${size.toFixed(3)}) translate(${-slot.x} ${-slot.y})`);
        slot.group.setAttribute("opacity", clamp(p * 5 * (1 - leave * .8)).toFixed(2));
        const trail = (1 - span(ms, 170 + index * 16, 460 + index * 16)) * clamp(p * 4), light = Math.max(trail, clamp(slot.lean) * .75) * (1 - leave);
        draw.wake(ctx, {at:(q) => ({x:mix(CENTER, x, q), y:mix(CENTER, y, q)}), from:.12, to:1, width:9 + slot.lean * 5, colors, alpha:light, pieces:14});
    });
    draw.portal(ctx, {x:CENTER, y:CENTER, rx:20, ry:20, open, time:.6 + ms / 1000, colors, power:1 + .5 * Math.max(0, 1 - ms / 420)});
    ctx.restore();
}
function run() {
    stop?.();
    if (!draw?.moving()) {
        // Everything is simply in place, without a portal, when animations are off.
        slots.forEach(slot => { slot.group.removeAttribute("transform"); slot.group.removeAttribute("opacity"); });
        const view = draw?.surface(document.querySelector("#portal"));
        view?.ctx.clearRect(0, 0, view.w, view.h);
        stop = null;
        return;
    }
    // Start hidden inside the portal, before the popup's first frame.
    slots.forEach(slot => slot.group.setAttribute("opacity", 0));
    let last = 0, shut = null;
    stop = draw.animate(ms => {
        if (closing && shut === null) shut = ms;
        const gone = shut === null ? 0 : draw.span(ms, shut, shut + 105);
        paint(ms, Math.min(3, (ms - last) / 16.7), gone);
        last = ms;
        if (gone >= 1) { stop = null; document.querySelector("#slots").replaceChildren(); slots = []; return false; }
        return true;
    });
}
function render(view) {
    const fresh = view && (view.id !== current?.id || view.labels.join("\n") !== current.labels.join("\n"));
    const was = current;
    current = view;
    if (!view) {
        if (!was) return;
        closing = true;
        if (!stop) { document.querySelector("#slots").replaceChildren(); slots = []; }
        return;
    }
    if (fresh) { closing = false; paint.colors = null; build(view); }
    choose(view);
    if (fresh) run();
}
document.addEventListener("keydown", event => {
    if (event.key === "Escape" && current) {
        event.preventDefault();
        native.core.invoke("cancel_radial", {id:current.id}).catch(console.error);
    }
});
(async () => {
    await native.event.listen("radial-view", event => { revision++; render(event.payload); });
    const initialRevision = revision;
    const initial = await native.core.invoke("radial_view");
    if (revision === initialRevision) render(initial);
})().catch(console.error);
