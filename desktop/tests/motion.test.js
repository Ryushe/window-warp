import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import { parseHTML } from "linkedom";

const read = (file) => fs.readFileSync(new URL(`../ui/${file}`, import.meta.url), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));

// A canvas that refuses anything a real one would drop or throw on.
function context() {
    const drawn = [];
    let fillStyle = "#000000", saved = 0;
    const target = { get fillStyle() { return fillStyle; }, set fillStyle(v) { fillStyle = v; }, save() { saved++; }, restore() { saved--; assert.ok(saved >= 0); }, get saved() { return saved; }, drawn, globalAlpha: 1, lineWidth: 1 };
    return new Proxy(target, {
        get: (t, key) => key in t ? t[key] : key.startsWith?.("create") ? (...args) => { for (const v of args) assert.ok(Number.isFinite(v), `${key} got ${v}`); return { addColorStop(at) { assert.ok(at >= 0 && at <= 1, `gradient stop ${at}`); } }; }
            : (...args) => { drawn.push(key); for (const v of args) if (typeof v === "number") assert.ok(Number.isFinite(v), `${key} got ${v}`); if (key === "arc") assert.ok(args[2] >= 0, `radius ${args[2]}`); },
        set: (t, key, value) => { if (typeof value === "number") assert.ok(Number.isFinite(value), `${key} = ${value}`); t[key] = value; return true; },
    });
}

// Turned on here, as someone trying the beta would have it. null is a new user.
function page(html, scripts, { stored = "on", reduced = false, globals = {} } = {}) {
    const { window, document } = parseHTML(html);
    const store = new Map(stored ? [["window-warp-motion", stored]] : []), listeners = new Map(), calls = [], observers = [], timers = [], errors = [];
    let frames = [], now = 0;
    const contexts = new Map();
    window.HTMLCanvasElement.prototype.getContext = function () { if (!contexts.has(this)) contexts.set(this, context()); return contexts.get(this); };
    for (const [key, value] of [["clientWidth", 380], ["clientHeight", 178], ["offsetWidth", 40]]) Object.defineProperty(window.HTMLElement.prototype, key, { get() { return document.hidden ? 0 : value; }, configurable: true });
    class Observer { constructor(callback) { this.callback = callback; observers.push(this); } observe(target) { this.target = target; } disconnect() {} }
    const scope = {
        window, document, console: { error(error) { errors.push(error); } }, MutationObserver: Observer, ResizeObserver: Observer, SHORTCUT_MODS: ["Ctrl", "Alt", "Shift", "Super"],
        localStorage: { getItem: (key) => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) },
        getComputedStyle: () => ({ getPropertyValue: () => "#1c1b19" }), clearTimeout: () => {},
        setTimeout: (callback, ms) => { timers.push({ callback, ms }); return timers.length; },
        requestAnimationFrame: (callback) => { frames.push(callback); return frames.length; }, cancelAnimationFrame() {}, ...globals,
    };
    Object.assign(window, { __TAURI__: { event: { listen: async (name, callback) => { listeners.set(name, callback); } }, core: { invoke: async (...args) => { calls.push(args); } } }, matchMedia: () => ({ matches: reduced, addEventListener() {} }), MutationObserver: Observer, ResizeObserver: Observer });
    for (const name of ["requestAnimationFrame", "cancelAnimationFrame", "getComputedStyle"]) window[name] = scope[name];
    document.hasFocus = () => false;
    vm.runInNewContext(["motion.js", "warp-draw.js", ...scripts].map(read).join("\n"), scope);
    return {
        window, document, scope, listeners, calls, timers, contexts,
        changed() { for (const o of observers) o.callback(); },
        get frames() { return frames.length; },
        run(ms, step = 16) { for (const end = now + ms; now < end;) { now += step; const due = frames; frames = []; for (const f of due) f(now); } assert.deepEqual(errors, []); },
    };
}

test("a portal of any size and openness draws finite shapes and leaves the canvas balanced", () => {
    const scope = { window: {}, document: { documentElement: { dataset: {} } } };
    vm.runInNewContext(read("warp-draw.js"), scope);
    const draw = scope.window.WarpDraw, colors = draw.palette();
    for (const rx of [0, 3, 8.5, 20, 84, 300]) for (const lean of [.02, .23, 1]) for (const open of [-.1, 0, .01, .5, 1, 1.2]) for (const part of ["all", "back", "front"]) {
        const ctx = context();
        draw.portal(ctx, { x: 100, y: 100, rx, ry: rx * lean, open, time: 1.7, colors, part });
        assert.equal(ctx.saved, 0);
        if (rx >= 8 && open >= .5) assert.ok(ctx.drawn.includes("stroke"), `nothing drawn at ${rx} ${lean} ${open} ${part}`);
    }
});

const field = `<!doctype html><html><body><div id="picker"><button data-mod="Ctrl" aria-pressed="false"></button><button data-mod="Alt" aria-pressed="false"></button><input id="keys"></div></body></html>`;
function keys(options) {
    const p = page(field, ["keycaps.js"], options), root = p.document.querySelector("#picker"), removed = [];
    p.window.WarpKeys.attach(root, p.document.querySelector("#keys"), (...args) => removed.push(args));
    return { ...p, root, removed, press(mods, key) { root.querySelectorAll("[data-mod]").forEach((b) => b.setAttribute("aria-pressed", mods.includes(b.dataset.mod))); if (key) root.dataset.shortcutKey = key; else delete root.dataset.shortcutKey; p.changed(); },
        caps: () => [...p.document.querySelectorAll(".keycap")].map((c) => c.childNodes[0].textContent) };
}

test("recorded keys arrive in the portal, and a deleted one is swallowed before it is gone", () => {
    const k = keys();
    k.press(["Ctrl"], "");
    k.run(400);
    assert.deepEqual(k.caps(), ["Ctrl", "key"]);
    k.press(["Ctrl", "Alt"], "Left");
    k.run(600);
    assert.deepEqual(k.caps().sort(), ["Alt", "Ctrl", "←"]);
    k.press(["Alt"], "Left");
    k.run(120);
    assert.equal(k.caps().length, 3, "the deleted key is still on its way down");
    k.run(400);
    assert.deepEqual(k.caps().sort(), ["Alt", "←"]);
    k.press([], "");
    k.run(4000);
    assert.deepEqual(k.caps(), []);
});

test("a keycap's cross removes exactly that key", () => {
    const k = keys();
    k.press(["Ctrl"], "J");
    k.run(600);
    const crosses = [...k.document.querySelectorAll(".keycap-remove")];
    for (const cross of crosses) cross.dispatchEvent(new k.window.Event("click"));
    assert.deepEqual(k.removed, [["Ctrl", true], ["J", false]]);
});

test("without animations the recorder keeps its plain field", () => {
    for (const options of [{ stored: null }, { stored: "off" }, { reduced: true }]) {
        const k = keys(options);
        k.press(["Ctrl"], "J");
        k.run(300);
        assert.deepEqual(k.caps(), []);
        assert.ok(k.document.querySelector("#keys"));
    }
});

test("the status light opens and closes, then stops drawing", () => {
    const p = page(`<!doctype html><html><body><button id="toggle"><span class="dot"></span></button></body></html>`, ["status-light.js"]), button = p.document.querySelector("#toggle");
    p.run(3000);
    assert.equal(p.frames, 0, "a resting light must not keep drawing");
    for (const on of [true, false]) {
        button.classList.toggle("is-on", on);
        p.changed();
        assert.ok(p.frames > 0);
        p.run(5000);
        assert.equal(p.frames, 0);
    }
});

const area = { x: 0, y: 0, width: 1920, height: 1040 }, other = { x: 1920, y: 0, width: 1080, height: 1920 };
function flight(options) {
    const p = page(`<!doctype html><html><body><div id="card"></div></body></html>`, ["workspace-flight.js"], options);
    const send = (payload) => p.listeners.get("workspace-progress")({ payload: { id: "a", ...payload } });
    return { ...p, send, shown: () => p.document.querySelectorAll(".workspace-flight").length, watch: () => p.window.WarpFlight.watch("a", p.document.querySelector("#card")) };
}

test("a workspace's flight follows its real progress and then leaves", async () => {
    const f = flight(), show = f.watch();
    assert.equal(f.shown(), 0, "nothing shows before the workspace starts to open");
    f.send({ step: "start", items: [{ label: "A", rect: { x: 0, y: 0, width: 960, height: 1040 }, workArea: area }, { label: "B", rect: null, workArea: other }, { label: "C", rect: { x: -9000, y: 0, width: 0, height: 0 }, workArea: area }] });
    assert.equal(f.shown(), 1);
    f.run(500);
    f.send({ step: "item", index: 0, restored: true });
    f.send({ step: "item", index: 1, restored: true });
    f.send({ step: "item", index: 2, restored: false });
    f.run(900);
    show.end();
    f.run(3000);
    f.timers.filter((t) => t.ms === 240).forEach((t) => t.callback());
    assert.equal(f.shown(), 0);
});

test("a flight nobody needed shows nothing", () => {
    const f = flight(), show = f.watch();
    show.end();
    f.send({ step: "start", items: [{ label: "A", rect: area, workArea: area }] });
    assert.equal(f.shown(), 0);
    for (const stored of [null, "off"]) assert.equal(flight({ stored }).watch(), null);
    const empty = flight(), waiting = empty.watch();
    empty.send({ step: "start", items: [{ label: "A", rect: null, workArea: null }] });
    waiting.end();
    assert.equal(empty.shown(), 0, "an empty map is taken away again");
});

// The KWin effect, with KWin's side of it played back by the test.
function effect() {
    const source = fs.readFileSync(new URL("../src-tauri/kwin/motion/effect.js", import.meta.url), "utf8");
    const signal = () => { const list = []; return { connect: (f) => list.push(f), emit: (...args) => list.forEach((f) => f(...args)) }; };
    const clock = { now: 1000 }, runs = [], cancelled = [], raised = [];
    const constants = (names) => Object.fromEntries(names.map((name) => [name, name]));
    const effects = { stackingOrder: [], windowAdded: signal(), hasActiveFullScreenEffect: false, setElevatedWindow: (w, on) => raised.push([w, on]) };
    const scope = { effects, effect: { animationEnded: signal() }, Date: { now: () => clock.now }, Math, animationTime: (ms) => clock.off ? 0 : ms,
        animate: (run) => { runs.push(run); return runs.length; }, cancel: (id) => cancelled.push(id),
        Effect: constants(["Translation", "Size", "Scale", "Opacity", "WindowForceBlurRole"]), QEasingCurve: constants(["OutQuart", "OutBack", "InOutCubic", "SineCurve", "OutQuad"]) };
    vm.runInNewContext(source, scope);
    const add = (values = {}) => {
        const w = { managed: true, onCurrentDesktop: true, skipsCloseAnimation: true, screen: "one", caption: "App", geometry: { x: 900, y: 0, width: 800, height: 600 }, windowFrameGeometryChanged: signal(), windowMaximizedStateChanged: signal(), setData() {}, ...values };
        effects.stackingOrder.push(w); effects.windowAdded.emit(w);
        return w;
    };
    return { effects, scope, clock, runs, cancelled, raised, add, move(w, to, from = w.geometry) { w.geometry = to; w.windowFrameGeometryChanged.emit(w, from); } };
}
const home = { x: 0, y: 0, width: 800, height: 600 }, away = { x: 1000, y: 0, width: 640, height: 700 };

test("KWin only animates the windows Warp marked", () => {
    const e = effect();
    for (const values of [{ skipsCloseAnimation: false }, { move: true }, { resize: true }, { minimized: true }, { onCurrentDesktop: false }, { managed: false }]) e.move(e.add(values), away, home);
    e.effects.hasActiveFullScreenEffect = true; e.move(e.add(), away, home); e.effects.hasActiveFullScreenEffect = false;
    e.clock.off = true; e.move(e.add(), away, home); e.clock.off = false;
    e.move(e.add(), { ...home, x: 5 }, home);
    assert.equal(e.runs.length, 0);
    e.move(e.add(), away, home);
    assert.equal(e.runs.length, 1);
});

test("a pushed window starts where it was and ends exactly in place", () => {
    const e = effect(), w = e.add();
    e.move(w, away, home);
    const parts = e.runs[0].animations, moves = parts.filter((a) => a.type === "Translation");
    assert.equal(moves[0].from.value1, home.x + home.width / 2 - away.x - away.width / 2);
    assert.equal(moves[1].from.value2, home.y + home.height / 2 - away.y - away.height / 2);
    for (const m of moves) assert.deepEqual({ ...m.to }, { value1: 0, value2: 0 });
    const size = parts.find((a) => a.type === "Size");
    assert.deepEqual([size.from.value1, size.from.value2, size.to.value1, size.to.value2], [800, 600, 640, 700]);
    // The stretch must come back to nothing by itself.
    for (const a of parts.filter((a) => a.type === "Scale")) assert.equal(a.curve, "SineCurve");
    e.clock.now += 1000;
    e.scope.effect.animationEnded.emit(w);
    assert.equal(w.warpFlight, null);
    assert.deepEqual(e.raised.at(-1), [w, false]);
});

test("a second push carries on from where the window looks to be", () => {
    const e = effect(), w = e.add();
    e.move(w, away, home);
    e.clock.now += 120;
    e.move(w, home, away);
    assert.deepEqual(e.cancelled, [1]);
    const x = e.runs[1].animations[0].from.value1;
    assert.ok(x > 0 && x < away.x, `resumed at ${x}`);
    // A move that changes the size in a second step is still one flight.
    const steps = effect(), s = steps.add();
    steps.move(s, { ...away, width: 800 }, home); steps.clock.now += 20; steps.move(s, away);
    assert.equal(steps.runs[1].animations[0].from.value1, home.x + home.width / 2 - away.x - away.width / 2);
});

test("while a portal is open, windows come up out of it once", () => {
    const e = effect(), gate = e.add({ caption: "Window Warp portal", managed: false, geometry: { x: 700, y: 800, width: 800, height: 220 } });
    e.add({ caption: "Window Warp portal", managed: false, screen: "two", geometry: { x: 5000, y: 0, width: 800, height: 220 } });
    const w = e.add();
    e.move(w, away, home);
    const [x, y, size] = e.runs[0].animations;
    assert.equal(away.x + away.width / 2 + x.from.value1, gate.geometry.x + 400);
    assert.ok(away.y + away.height / 2 + y.from.value2 < gate.geometry.y + 220 && size.from.value1 === 64);
    e.clock.now += 2000; e.scope.effect.animationEnded.emit(w);
    e.move(w, home, away);
    assert.equal(e.runs[1].animations.find((a) => a.type === "Size").from.value1, 640, "the second move is an ordinary one");
});
