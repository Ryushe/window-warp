import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import { parseHTML } from "linkedom";

const read = (file) => fs.readFileSync(new URL(`../ui/${file}`, import.meta.url), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));

function context(fail) {
    let fillStyle = "#000000", saved = 0;
    const target = { get fillStyle() { return fillStyle; }, set fillStyle(v) { fillStyle = v; }, save() { saved++; }, restore() { saved--; }, get saved() { return saved; } };
    return new Proxy(target, {
        get: (t, key) => key in t ? t[key] : key.startsWith?.("create") ? () => ({ addColorStop(at) { assert.ok(at >= 0 && at <= 1, `gradient stop ${at}`); } })
            : (...args) => { if (fail) throw new Error("no canvas"); for (const v of args) if (typeof v === "number") assert.ok(Number.isFinite(v), `${key} got ${v}`); },
        set: (t, key, value) => { t[key] = value; return true; },
    });
}

// Turned on here, as someone trying the beta would have it. null is a new user.
function page({ stored = "on", reduced = false, visible = true, canvas = "ok" } = {}) {
    const { window, document } = parseHTML(read("index.html"));
    const store = new Map(stored ? [["window-warp-motion", stored]] : []);
    const listeners = new Map(), emitted = [];
    let frames = [], now = 0;
    const surface = document.querySelector("#opening");
    for (const [key, value] of [["clientWidth", 1050], ["clientHeight", 760]]) Object.defineProperty(surface, key, { value });
    surface.getContext = () => canvas === "missing" ? null : context(canvas === "broken");
    const native = {
        event: { listen: async (name, callback) => { listeners.set(name, callback); }, emit: async (name, value) => emitted.push([name, value]) },
        window: { getCurrentWindow: () => ({ isVisible: async () => visible }) },
    };
    Object.assign(window, { __TAURI__: native, matchMedia: () => ({ matches: reduced }) });
    const scope = {
        window, document, console: { error() {} },
        localStorage: { getItem: (key) => store.get(key) ?? null, setItem: (key, value) => store.set(key, value) },
        getComputedStyle: () => ({ getPropertyValue: () => "#1c1b19" }),
        requestAnimationFrame: (callback) => { frames.push(callback); return frames.length; }, cancelAnimationFrame() {},
    };
    for (const name of ["requestAnimationFrame", "cancelAnimationFrame", "getComputedStyle"]) window[name] = scope[name];
    vm.runInNewContext(["motion.js", "warp-draw.js", "opening.js"].map(read).join("\n"), scope);
    return {
        window, document, store, listeners, emitted,
        get state() { return document.documentElement.dataset.opening; },
        run(ms, step = 16) { for (const end = now + ms; now < end;) { now += step; const due = frames; frames = []; for (const f of due) f(now); } },
    };
}

test("every frame of the opening draws finite shapes and leaves the canvas balanced", () => {
    const scope = {};
    vm.runInNewContext(read("warp-draw.js") + "\n" + read("opening.js"), scope);
    const { frame, palette, DURATION } = scope.WarpOpening;
    for (const colors of [{}, { bg: "#f4f1eb", text: "#1d1b18", chord: "#8a5a12" }]) {
        for (const [width, height] of [[1050, 760], [760, 560], [2560, 1440], [1, 1]]) {
            for (let ms = 0; ms <= DURATION; ms += 37) { const ctx = context(); frame(ctx, width, height, ms, palette(colors)); assert.equal(ctx.saved, 0); }
        }
    }
});

test("the opening plays once at launch, reveals the page and removes itself", async () => {
    const p = page();
    await tick(); await tick();
    assert.equal(p.state, "starting");
    p.run(40); assert.equal(p.state, "covered");
    p.run(1640); assert.equal(p.state, "arriving");
    p.run(800); assert.equal(p.state, undefined);
});

test("a key or click hurries the opening without being swallowed", async () => {
    const p = page();
    await tick(); await tick();
    p.run(200);
    const event = new p.window.Event("keydown", { cancelable: true });
    p.window.dispatchEvent(event);
    assert.equal(event.defaultPrevented, false);
    p.run(340); assert.equal(p.state, undefined);
});

test("slow frames while loading never keep the page covered for long", async () => {
    const p = page();
    await tick(); await tick();
    p.run(2000, 400); assert.equal(p.state, undefined);
    // One long pause is only the app still loading.
    const once = page();
    await tick(); await tick();
    once.run(40); once.run(900, 900); assert.equal(once.state, "covered");
    once.run(1700); assert.equal(once.state, "arriving");
});

test("animations off, reduced motion, or no canvas all open straight to the page", async () => {
    for (const options of [{ stored: null }, { stored: "off" }, { reduced: true }, { canvas: "missing" }, { canvas: "broken" }]) {
        const p = page(options);
        await tick(); await tick();
        p.run(20);
        assert.equal(p.state, undefined, JSON.stringify(options));
    }
});

test("after a hidden start at sign-in the opening waits until the window is shown", async () => {
    const p = page({ visible: false });
    await tick(); await tick();
    p.run(4000); assert.equal(p.state, "starting");
    p.listeners.get("warp-shown")({});
    await tick(); p.run(40); assert.equal(p.state, "covered");
});

test("the warp animations are a beta that starts turned off", () => {
    const p = page({ stored: null }), box = p.document.querySelector("#motion");
    assert.equal(p.window.WarpMotion.on, false);
    assert.equal(box.hasAttribute("checked"), false);
    assert.match(box.parentElement.textContent, /beta/);
    // Turning the beta off must leave the app's ordinary small transitions alone.
    assert.doesNotMatch(read("style.css"), /data-motion="off"\] \*/);
    p.window.WarpMotion.set(true);
    assert.equal(p.window.WarpMotion.on, true);
    assert.equal(p.store.get("window-warp-motion"), "on");
});

test("the animation choice is saved and shared with the other windows", async () => {
    const p = page();
    p.window.WarpMotion.set(false);
    assert.equal(p.document.documentElement.dataset.motion, "off");
    assert.equal(p.store.get("window-warp-motion"), "off");
    assert.deepEqual(p.emitted, [["warp-motion", false]]);
    p.listeners.get("warp-motion")({ payload: true });
    assert.equal(p.document.documentElement.dataset.motion, "on");
    for (const file of ["index.html", "quick.html", "radial.html", "workspace-launcher.html", "sync-status.html"]) assert.match(read(file), /<script src="motion\.js"><\/script>/, file);
});
