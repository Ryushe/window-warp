import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import {parseHTML} from "linkedom";

const html = fs.readFileSync(new URL("../ui/workspace-launcher.html", import.meta.url), "utf8");
const source = fs.readFileSync(new URL("../ui/workspace-launcher.js", import.meta.url), "utf8");
const tick = () => new Promise(resolve => setImmediate(resolve));
const settle = async () => { for (let i = 0; i < 4; i++) await tick(); };
const workspace = (id, name = id, windowCount = 1) => ({id, name, windowCount});
const snapshot = value => JSON.parse(JSON.stringify(value));

async function fixture(options = {}) {
    const {window, document} = parseHTML(html);
    const calls = [], listeners = new Map();
    let data = {workspaces:options.workspaces || [workspace("work", "Work"), workspace("play", "Play", 2)], favorites:options.favorites || []};
    let selections = [...(options.selections || [])];
    let locationCalls = 0, dataCalls = 0, selectionCalls = 0, restoreCalls = 0, generation = 0;
    window.__TAURI__ = {
        core:{async invoke(command, args) {
            calls.push({command, args:snapshot(args || {})});
            if (command === "workspace_launcher_data") {
                dataCalls++;
                if (dataCalls === 1 && options.dataGate) await options.dataGate;
                if (options.dataError || dataCalls <= (options.dataFailures || 0)) throw new Error("unavailable");
                return {...snapshot(data), generation};
            }
            if (command === "take_workspace_launcher_selection") {
                if (args.generation !== generation) return null;
                const selection = selections.shift() || null;
                if (++selectionCalls === 1 && options.selectionGate) await options.selectionGate;
                return selection;
            }
            if (command === "dismiss_workspace_launcher_on_blur") return options.keepOnBlur !== true;
            if (command === "set_workspace_favorites") {
                if (options.saveGate) await options.saveGate;
                if (options.saveError) throw new Error("save failed");
                data.favorites = snapshot(args.ids);
                return;
            }
            if (command === "workspace_open_locations") {
                const index = locationCalls++;
                if (index === (options.locationGateIndex ?? 0) && options.locationGate) await options.locationGate;
                if (options.locationError || options.locationFailures?.includes(index)) throw new Error("desktop unavailable");
                const found = options.locations?.[index] || [];
                return snapshot(found);
            }
            if (command === "restore_workspace") {
                if (++restoreCalls === 1 && options.restoreGate) await options.restoreGate;
                if (options.restoreError || restoreCalls <= (options.restoreFailures || 0)) throw new Error("restore failed");
                return snapshot(options.restored || [{label:"Window", restored:true}]);
            }
            if (["workspace_go_to_desktop", "workspace_move_to_desktop", "hide_workspace_launcher", "show_workspace_manager"].includes(command)) return;
            throw new Error(`Unexpected command ${command}`);
        }},
        event:{listen(name, callback) { listeners.set(name, callback); return Promise.resolve(() => {}); }}
    };
    vm.runInNewContext(source, {window, document, console:{error() {}}});
    await settle();
    const press = async selector => {
        const control = document.querySelector(selector);
        assert.ok(control, `Missing ${selector}`);
        control.click();
        await settle();
    };
    const show = async selected => {
        generation += 1;
        if (selected) selections.push(selected);
        listeners.get("workspace-launcher-open")({payload:generation});
        await settle();
    };
    return {window, document, calls, press, show, data:() => snapshot(data)};
}

test("search and Enter open the first matching workspace after checking locations", async () => {
    const app = await fixture();
    const search = app.document.querySelector("#launcher-search");
    search.value = "pla";
    search.dispatchEvent(new app.window.Event("input"));
    assert.equal(app.document.querySelectorAll('[data-action="open"]').length, 1);
    assert.match(app.document.querySelector('[data-action="open"]').textContent, /Play/);
    const enter = new app.window.Event("keydown", {bubbles:true, cancelable:true});
    enter.key = "Enter";
    search.dispatchEvent(enter);
    await settle();
    assert.deepEqual(app.calls.filter(call => ["workspace_open_locations", "restore_workspace", "hide_workspace_launcher"].includes(call.command)), [
        {command:"workspace_open_locations", args:{workspaceId:"play"}},
        {command:"restore_workspace", args:{id:"play"}},
        {command:"hide_workspace_launcher", args:{generation:0}}
    ]);
});

test("favorites can be reordered, added, and removed in their saved order", async () => {
    const app = await fixture({workspaces:[workspace("a", "Alpha"), workspace("b", "Beta"), workspace("c", "Gamma")], favorites:["b", "a"]});
    await app.press('[data-action="up"][data-id="a"]');
    await app.press('[data-action="favorite"][data-id="c"]');
    await app.press('[data-action="favorite"][data-id="a"]');
    assert.deepEqual(app.calls.filter(call => call.command === "set_workspace_favorites").map(call => call.args.ids), [
        ["a", "b"], ["a", "b", "c"], ["b", "c"]
    ]);
    assert.equal(app.document.querySelector('[data-action="favorite"][data-id="a"]').getAttribute("aria-pressed"), "false");
    assert.match(app.document.querySelector("#launcher-status").textContent, /saved/i);
});

test("failed saves and the eight-favorite limit preserve the current favorites", async () => {
    const failed = await fixture({favorites:["work"], saveError:true});
    await failed.press('[data-action="favorite"][data-id="play"]');
    assert.equal(failed.document.querySelector('[data-action="favorite"][data-id="play"]').getAttribute("aria-pressed"), "false");
    assert.deepEqual(failed.data().favorites, ["work"]);
    assert.match(failed.document.querySelector("#launcher-status").textContent, /couldn't save/i);

    const all = Array.from({length:9}, (_, index) => workspace(String(index)));
    const limited = await fixture({workspaces:all, favorites:all.slice(0, 8).map(item => item.id)});
    await limited.press('[data-action="favorite"][data-id="8"]');
    assert.equal(limited.calls.some(call => call.command === "set_workspace_favorites"), false);
    assert.match(limited.document.querySelector("#launcher-status").textContent, /up to 8/i);
});

test("existing windows on another desktop require an explicit choice", async () => {
    const desktop = {id:"desk-2", name:"Desktop 2", windowCount:2, current:false};
    const app = await fixture({locations:[[desktop]]});
    await app.press('[data-action="open"][data-id="work"]');
    assert.equal(app.document.querySelector("#launcher-choice").hidden, false);
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    await app.press('[aria-label="Go to Desktop 2"]');
    assert.deepEqual(app.calls.find(call => call.command === "workspace_go_to_desktop").args, {workspaceId:"work", desktopId:"desk-2"});
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), true);
});

test("moving windows checks again before opening the workspace", async () => {
    const first = {id:"d2", name:"Desktop 2", windowCount:1, current:false};
    const second = {id:"d3", name:"Desktop 3", windowCount:1, current:false};
    const app = await fixture({locations:[[first, second], [second], []]});
    await app.press('[data-action="open"][data-id="work"]');
    await app.press('[aria-label="Move windows from Desktop 2 here"]');
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    assert.match(app.document.querySelector("#launcher-choice").textContent, /Desktop 3/);
    await app.press('[aria-label="Move windows from Desktop 3 here"]');
    assert.deepEqual(app.calls.filter(call => call.command === "workspace_move_to_desktop").map(call => call.args), [
        {workspaceId:"work", desktopId:"d2"}, {workspaceId:"work", desktopId:"d3"}
    ]);
    assert.equal(app.calls.filter(call => call.command === "restore_workspace").length, 1);
});

test("location and partial restore failures remain visible without claiming success", async () => {
    const failed = await fixture({locationError:true});
    await failed.press('[data-action="open"][data-id="work"]');
    assert.match(failed.document.querySelector("#launcher-status").textContent, /couldn't check/i);
    assert.equal(failed.calls.some(call => call.command === "restore_workspace"), false);

    const partial = await fixture({restored:[{label:"Editor", restored:false, error:"App not found"}]});
    await partial.press('[data-action="open"][data-id="work"]');
    assert.match(partial.document.querySelector("#launcher-status").textContent, /opened 0 of 1/i);
    assert.match(partial.document.querySelector("#launcher-results").textContent, /Editor: App not found/);
    assert.equal(partial.calls.some(call => call.command === "hide_workspace_launcher"), false);
});

test("closing a successful restore notice returns to the workspace", async () => {
    const app = await fixture({restored:[{label:"Firefox", restored:true, warning:"Check the selected browser tab."}]});
    await app.press('[data-action="open"][data-id="work"]');
    assert.match(app.document.querySelector("#launcher-results").textContent, /Check the selected browser tab/);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), false);
    assert.equal(app.document.querySelector("#launcher-results button").textContent, "Close");
    await app.press("#launcher-results button");
    assert.equal(app.calls.filter(call => call.command === "hide_workspace_launcher").length, 1);
});

test("a hold-menu selection uses the same safe open flow on load and on later shows", async () => {
    const desktop = {id:"d2", name:"Desktop 2", windowCount:1, current:false};
    const app = await fixture({selections:["work"], locations:[[desktop], [desktop]]});
    assert.equal(app.document.querySelector("#launcher-choice").hidden, false);
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    await app.show("play");
    assert.match(app.document.querySelector("#launcher-choice-description").textContent, /Play/);
    assert.deepEqual(app.calls.filter(call => call.command === "workspace_open_locations").map(call => call.args.workspaceId), ["work", "play"]);
    assert.equal(app.calls.filter(call => call.command === "take_workspace_launcher_selection").length, 2);
});

test("overlapping open events keep the pending hold-menu selection", async () => {
    let release;
    const dataGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({dataGate});
    await app.show("play");
    release();
    await settle();
    assert.deepEqual(app.calls.filter(call => call.command === "restore_workspace").map(call => call.args.id), ["play"]);
    assert.equal(app.calls.filter(call => call.command === "take_workspace_launcher_selection").length, 1);
});

test("a later hold-menu selection supersedes an earlier location check", async () => {
    let release;
    const locationGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({locationGate});
    await app.press('[data-action="open"][data-id="work"]');
    await app.show("play");
    release();
    await settle();
    assert.deepEqual(app.calls.filter(call => call.command === "restore_workspace").map(call => call.args.id), ["play"]);
});

test("reopening during a restore keeps partial failure details visible", async () => {
    let release;
    const restoreGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({restoreGate, restored:[{label:"Editor", restored:false, error:"App not found"}]});
    await app.press('[data-action="open"][data-id="work"]');
    await app.show("play");
    release();
    await settle();
    assert.match(app.document.querySelector("#launcher-results").textContent, /Editor: App not found/);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), false);
    await app.press("#launcher-results button");
    assert.equal(app.document.querySelector("#launcher-results").hidden, true);
});

test("a queued selection cannot hide an earlier rejected restore", async () => {
    let release;
    const restoreGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({restoreGate, restoreFailures:1});
    await app.press('[data-action="open"][data-id="work"]');
    await app.show("play");
    release();
    await settle();
    assert.equal(app.calls.filter(call => call.command === "restore_workspace").length, 2);
    assert.match(app.document.querySelector("#launcher-results").textContent, /Work: Couldn't finish opening/);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), false);
});

test("reopening during a post-move recheck preserves its failure", async () => {
    let release;
    const locationGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({locationGate, locationGateIndex:1, locationFailures:[1],
        locations:[[{id:"d2", name:"Desktop 2", windowCount:1, current:false}], [], []]});
    await app.press('[data-action="open"][data-id="work"]');
    await app.press('[aria-label="Move windows from Desktop 2 here"]');
    await app.show("play");
    release();
    await settle();
    assert.match(app.document.querySelector("#launcher-results").textContent, /Work: Couldn't check/);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), false);
});

test("a hold-menu selection arriving during a favorite save opens after it finishes", async () => {
    let release;
    const saveGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({saveGate});
    await app.press('[data-action="favorite"][data-id="play"]');
    await app.show("work");
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    release();
    await settle();
    assert.deepEqual(app.data().favorites, ["play"]);
    assert.deepEqual(app.calls.filter(call => call.command === "restore_workspace").map(call => call.args.id), ["work"]);
});

test("an empty workspace list and a failed load offer a way forward", async () => {
    const empty = await fixture({workspaces:[]});
    assert.match(empty.document.querySelector("#launcher-list").textContent, /no workspaces yet/i);
    await empty.press("#launcher-manage");
    assert.equal(empty.calls.some(call => call.command === "show_workspace_manager"), true);
    const failed = await fixture({dataFailures:1});
    assert.match(failed.document.querySelector("#launcher-status").textContent, /couldn't load/i);
    await failed.press(".launcher-retry");
    assert.match(failed.document.querySelector("#launcher-list").textContent, /Work/);
});

test("Escape cancels a desktop choice before closing the launcher", async () => {
    const app = await fixture({locations:[[{id:"d2", name:"Desktop 2", windowCount:1, current:false}]]});
    await app.press('[data-action="open"][data-id="work"]');
    const escape = () => { const event = new app.window.Event("keydown", {bubbles:true, cancelable:true}); event.key = "Escape"; app.document.dispatchEvent(event); };
    escape(); await settle();
    assert.equal(app.document.querySelector("#launcher-choice").hidden, true);
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), false);
    escape(); await settle();
    assert.equal(app.calls.some(call => call.command === "hide_workspace_launcher"), true);
});

test("clicking away closes the launcher without dismissing an active save", async () => {
    const idle = await fixture();
    idle.window.dispatchEvent(new idle.window.Event("blur"));
    await settle();
    assert.equal(idle.calls.filter(call => call.command === "dismiss_workspace_launcher_on_blur").length, 1);
    assert.equal(idle.calls.filter(call => call.command === "hide_workspace_launcher").length, 1);

    const winRelease = await fixture({keepOnBlur:true});
    winRelease.window.dispatchEvent(new winRelease.window.Event("blur"));
    await settle();
    await winRelease.press('[data-action="favorite"][data-id="play"]');
    assert.deepEqual(winRelease.data().favorites, ["play"]);

    let release;
    const saveGate = new Promise(resolve => { release = resolve; });
    const saving = await fixture({saveGate});
    await saving.press('[data-action="favorite"][data-id="play"]');
    saving.window.dispatchEvent(new saving.window.Event("blur"));
    await settle();
    assert.equal(saving.calls.some(call => call.command === "dismiss_workspace_launcher_on_blur"), false);
    release();
    await settle();
    assert.deepEqual(saving.data().favorites, ["play"]);
});

test("dismissing a slow hold selection cannot reopen it on a later tap", async () => {
    let release;
    const selectionGate = new Promise(resolve => { release = resolve; });
    const app = await fixture({selections:["work"], selectionGate});
    app.window.dispatchEvent(new app.window.Event("blur"));
    await settle();
    await app.show();
    release();
    await settle();
    assert.equal(app.calls.some(call => call.command === "restore_workspace"), false);
    assert.equal(app.calls.some(call => call.command === "workspace_open_locations"), false);
});
