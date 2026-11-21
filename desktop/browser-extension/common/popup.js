const api = globalThis.browser || globalThis.chrome;
const $ = selector => document.querySelector(selector);
const message = async (action, options = {}) => {
    try { return await api.runtime.sendMessage({action, options}); }
    catch { return {error:"The extension could not reach its background process."}; }
};
let workspaces = [], savedBrowsers = [], currentStatus = {}, activeTab = "saved", settingsOpen = false, listRendered = false;
let chooserMode = "elsewhere", pendingChoice = null, pendingRemember = false, pendingDelete = null, deleteBusy = false, pendingLive = false, chooserBusy = false, syncBusy = false, statusSequence = 0, compatible = null, pendingOpenHere = null, guardPending = false, guardSessionChanged = false;
const queries = {saved:"", workspaces:""};
let chooserTrigger = null;
let chooserSource = Promise.resolve(undefined);
let captureSequence = 0, captureWindowId = null, captureCandidates = [], captureLoading = false, saveBusy = false;
const isFirefox = () => typeof api.runtime.getURL === "function" && api.runtime.getURL("").startsWith("moz-extension:");

function feedback(element, value, {error = false, quiet = false} = {}) {
    element.textContent = value || "";
    element.classList.toggle("error", error);
    element.classList.toggle("quiet", quiet);
}
let statusTimer = null, statusGeneration = 0, statusHovered = false, statusSource = null, currentNotice = null, deferredState = null, deferredActions = [];
const operationPrefix = "warpPendingOperation:", activeOperations = new Set();
function clearStatusTimer() {
    if (statusTimer !== null && typeof clearTimeout === "function") clearTimeout(statusTimer);
    statusTimer = null;
}
function updateDismissLabel() {
    const count = deferredActions.length + (deferredState && !deferredState.options.quiet ? 1 : 0);
    const button = $("#dismiss-status");
    button.textContent = count ? `× ${count} more` : "×";
    button.setAttribute("aria-label", count ? `Dismiss message. ${count} more waiting.` : "Dismiss message");
}
function queueAction(notice) {
    if (notice.options.key) deferredActions = deferredActions.filter(item => item.options.key !== notice.options.key);
    if (notice.options.error) {
        if (!deferredActions.some(item => item.options.error && item.value === notice.value && item.options.key === notice.options.key)) deferredActions.push(notice);
    } else {
        deferredActions.push(notice);
    }
    updateDismissLabel();
}
function setStatus(value, {error = false, quiet = false, persistent = false, source = "action", key = null, onDismiss = null, completion = false} = {}) {
    const toast = $("#status-toast"), visible = !toast.hidden && !toast.classList.contains("quiet");
    const notice = {value, options:{error, quiet, persistent, source, key, onDismiss, completion}};
    if (source === "action" && key) deferredActions = deferredActions.filter(item => item.options.key !== key);
    // Errors take priority, but retain displaced action results and the latest
    // background state. A newer error appears immediately; older ones remain.
    if (source === "action" && visible && currentNotice?.options.completion && currentNotice.options.key !== key) {
        if (error) queueAction(currentNotice);
        else { queueAction(notice); return; }
    }
    if (source === "state" && visible && statusSource === "action") {
        if (!error || toast.classList.contains("error")) { deferredState = notice; updateDismissLabel(); return; }
        queueAction(currentNotice);
    } else if (source === "state" && visible && statusSource === "state" && !error && deferredActions.length) {
        deferredState = notice;
        if (toast.contains(document.activeElement)) $("#settings-toggle").focus();
        clearStatusTimer(); statusGeneration++; toast.hidden = true; statusSource = null;
        showDeferredStatus(); return;
    } else if (source === "action" && visible && toast.classList.contains("error")) {
        if (!(key && currentNotice.options.key === key)) {
            if (!error) { queueAction(notice); return; }
            if (currentNotice.value === value && currentNotice.options.key === key) return;
            if (statusSource === "state") deferredState = currentNotice;
            else queueAction(currentNotice);
        }
    } else if (source === "action" && visible && statusSource === "state") {
        deferredState = currentNotice;
    }
    if (source === "state") deferredState = null;
    clearStatusTimer();
    const generation = ++statusGeneration;
    statusSource = source; currentNotice = notice;
    if ((quiet || !value) && toast.contains(document.activeElement)) $("#settings-toggle").focus();
    toast.hidden = !value;
    toast.classList.toggle("error", error);
    toast.classList.toggle("quiet", quiet);
    $("#dismiss-status").hidden = quiet;
    const status = $("#status");
    status.tabIndex = quiet ? -1 : 0; // Long messages can be scrolled with the keyboard.
    feedback(status, value, {error});
    updateDismissLabel();
    if (!value || error || quiet || persistent || typeof setTimeout !== "function") return;
    const dismissLater = () => {
        if (generation !== statusGeneration) return;
        if (statusHovered || toast.contains(document.activeElement)) { statusTimer = setTimeout(dismissLater, 5000); return; }
        statusTimer = null; toast.hidden = true; statusHovered = false;
        currentNotice?.options.onDismiss?.();
        showDeferredStatus();
    };
    statusTimer = setTimeout(dismissLater, 5000);
}
function showDeferredStatus() {
    if (deferredActions.length) {
        const errorIndex = deferredActions.findLastIndex(item => item.options.error);
        const next = deferredActions.splice(errorIndex < 0 ? 0 : errorIndex, 1)[0];
        setStatus(next.value, next.options);
    } else if (deferredState) {
        const next = deferredState; deferredState = null; setStatus(next.value, next.options);
    }
}
$("#dismiss-status").addEventListener("click", () => {
    const restoreFocus = document.activeElement === $("#dismiss-status");
    const dismissed = currentNotice;
    clearStatusTimer(); statusGeneration++; statusHovered = false; statusSource = null; currentNotice = null;
    $("#status-toast").hidden = true;
    feedback($("#status"), "");
    dismissed?.options.onDismiss?.();
    if (restoreFocus) $("#settings-toggle").focus();
    showDeferredStatus();
});
$("#status-toast").addEventListener("mouseenter", () => { statusHovered = true; });
$("#status-toast").addEventListener("mouseleave", () => { statusHovered = false; });
async function currentWindow() {
    if (typeof api.windows?.getCurrent !== "function") return null;
    const current = await api.windows.getCurrent();
    if (!current || current.incognito || !current.type || current.type === "normal") return current;
    // Some extension hosts display the popup as its own window. Use a normal
    // window only when the browser can identify it without guessing.
    if (typeof api.windows.getAll !== "function") return null;
    const windows = (await api.windows.getAll({populate:false, windowTypes:["normal"]})).filter(win => !win.incognito && (!win.type || win.type === "normal"));
    return windows.find(win => win.focused) || (windows.length === 1 ? windows[0] : null);
}
async function currentWindowId() {
    try { const window = await currentWindow(); return window && !window.incognito ? window.id : undefined; }
    catch { return undefined; }
}
function setConnected(connected) {
    if (!connected) statusSequence++;
    $("#connection").checked = connected;
    $("#connection-label").textContent = connected ? "Connected" : "Connect";
    if (!connected) $("#live").checked = false;
    $("#live-label").textContent = `Live updates: ${$("#live").checked ? "On" : "Off"}`;
    $("#connected").hidden = !connected || settingsOpen;
    $("#pairing-section").hidden = connected || settingsOpen;
}
function switchesBusy(busy) {
    for (const selector of ["#connection", "#live", "#connect"]) $(selector).disabled = busy;
}
function showView(view) {
    for (const [name, selector] of [["library","#library"],["save","#save-browser-form"],["chooser","#chooser"],["open-here","#open-here-review"],["delete","#delete-review"]]) $(selector).hidden = name !== view;
}
function actionFocusTarget(trigger) {
    if (!trigger) return $("#destination");
    if (document.contains(trigger)) return trigger;
    const oldRow = trigger.closest(".library-row");
    const newRow = oldRow && [...document.querySelectorAll(".library-row")].find(row => row.dataset.itemId === oldRow.dataset.itemId && row.dataset.kind === oldRow.dataset.kind);
    const replacement = newRow && [...newRow.querySelectorAll("[data-action]")].find(node => node.dataset.action === trigger.dataset.action);
    return replacement || $("#destination");
}
function restoreActionFocus(trigger, wasFocused) {
    if (!wasFocused || $("#library").hidden || document.hasFocus?.() === false) return;
    if (document.activeElement && document.activeElement !== document.body && document.activeElement !== trigger) return;
    actionFocusTarget(trigger).focus();
}
function option(value, label) {
    const node = document.createElement("option"); node.value = value; node.textContent = label; return node;
}
function button(label, action, className = "") {
    const node = document.createElement("button"); node.type = "button"; node.textContent = label;
    if (className) node.className = className;
    node.addEventListener("click", action); return node;
}
function itemIcon(label, kind, action) {
    const node = button("", action, `row-icon${kind === "delete" ? " danger-icon" : ""}`);
    node.setAttribute("aria-label", label); node.title = label;
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    for (const [name, value] of [["viewBox","0 0 24 24"],["fill","none"],["stroke","currentColor"],["stroke-width","1.8"],["stroke-linecap","round"],["stroke-linejoin","round"],["aria-hidden","true"]]) svg.setAttribute(name, value);
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", kind === "delete" ? "M4 7h16M9 7V4h6v3m3 0-1 13H7L6 7m4 4v5m4-5v5" : "M4 20h4L19 9l-4-4L4 16v4Zm9-13 4 4");
    svg.append(path); node.append(svg);
    return node;
}
function tabList(tabs) {
    const list = document.createElement("ul"); list.className = "tab-list";
    for (const tab of tabs || []) {
        const entry = document.createElement("li");
        const title = document.createElement("span"); title.textContent = tab.title || tab.url || "Untitled tab";
        entry.append(title);
        if (tab.title && tab.url) { const url = document.createElement("small"); url.textContent = tab.url; entry.append(url); }
        list.append(entry);
    }
    if (!list.children.length) { const empty = document.createElement("li"); empty.textContent = "No saved tabs."; list.append(empty); }
    return list;
}
function workspaceContents(items) {
    const list = document.createElement("ul"); list.className = "workspace-contents";
    for (const [index, item] of (items || []).entries()) {
        const entry = document.createElement("li");
        if (!item.browser) entry.textContent = item.label || "Window";
        else {
            const tabs = tabList(item.browser.tabs);
            tabs.hidden = true;
            const expand = button(`${item.label || "Browser"} (${(item.browser.tabs || []).length} tabs)`, () => {
                tabs.hidden = !tabs.hidden; expand.setAttribute("aria-expanded", String(!tabs.hidden));
            }, "item-expand");
            expand.dataset.itemIndex = String(index);
            expand.setAttribute("aria-expanded", "false");
            entry.append(expand, tabs);
        }
        list.append(entry);
    }
    if (!list.children.length) { const empty = document.createElement("li"); empty.textContent = "No saved windows."; list.append(empty); }
    return list;
}
async function expandItem(expand, contents, kind, item, expandedChildren = []) {
    const opening = expand.getAttribute("aria-expanded") !== "true";
    const sequence = Number(contents.dataset.loadSequence || 0) + 1;
    contents.dataset.loadSequence = String(sequence);
    expand.setAttribute("aria-expanded", String(opening)); contents.hidden = !opening;
    if (!opening) return;
    contents.textContent = "Loading…";
    const result = await message(kind === "saved" ? "get-saved-tabs" : "get-workspace-items", kind === "saved" ? {savedBrowserId:item.id} : {workspaceId:item.id});
    if (contents.hidden || contents.dataset.loadSequence !== String(sequence)) return;
    contents.replaceChildren();
    if (result?.error) {
        const error = document.createElement("p"); error.className = "feedback error"; error.textContent = `${result.error} Close and expand to try again.`; contents.append(error); return;
    }
    contents.append(kind === "saved" ? tabList(result?.tabs) : workspaceContents(result?.items));
    if (kind !== "saved") for (const child of contents.querySelectorAll(".item-expand")) if (expandedChildren.includes(child.dataset.itemIndex)) child.click();
}
function selectTab(tab, focus = false) {
    queries[activeTab] = $("#list-search").value;
    activeTab = tab;
    for (const [name, selector] of [["saved","#saved-tab"],["workspaces","#workspaces-tab"]]) $(selector).setAttribute("aria-selected", String(name === tab));
    $("#saved-panel").hidden = tab !== "saved";
    $("#workspaces-panel").hidden = tab !== "workspaces";
    $("#search-label").textContent = tab === "saved" ? "Search saved tabs" : "Search workspaces";
    $("#list-search").placeholder = $("#search-label").textContent;
    $("#list-search").value = queries[tab];
    renderList();
    if (focus) $(tab === "saved" ? "#saved-tab" : "#workspaces-tab").focus();
}
function renderList() {
    listRendered = true;
    const target = $(activeTab === "saved" ? "#saved-browser-list" : "#workspace-list");
    const expanded = new Map();
    let focused = null;
    for (const row of target.querySelectorAll(".library-row")) {
        if (row.querySelector(".library-expand")?.getAttribute("aria-expanded") === "true") expanded.set(row.dataset.itemId, [...row.querySelectorAll('.item-expand[aria-expanded="true"]')].map(node => node.dataset.itemIndex));
        if (row.contains(document.activeElement)) focused = {id:row.dataset.itemId, action:document.activeElement.dataset.action || "expand"};
    }
    const needle = queries[activeTab].trim().toLocaleLowerCase();
    const items = (activeTab === "saved" ? savedBrowsers : workspaces).filter(item => item.name.toLocaleLowerCase().includes(needle));
    const noun = activeTab === "saved" ? "saved browser" : "workspace";
    $("#list-count").textContent = `${items.length} ${noun}${items.length === 1 ? "" : "s"}`;
    target.replaceChildren();
    if (!items.length) { const empty = document.createElement("p"); empty.className = "hint"; empty.textContent = needle ? "No matches. Try a different search." : `No ${noun}s yet.`; target.append(empty); if (focused) $("#list-search").focus(); return; }
    let focusReplacement = null;
    for (const item of items) {
        const row = document.createElement("article"); row.className = "library-row";
        row.dataset.itemId = item.id; row.dataset.kind = activeTab;
        const heading = document.createElement("div"); heading.className = "row-heading";
        const kind = activeTab;
        const contents = document.createElement("div"); contents.className = "row-contents"; contents.hidden = true;
        const name = button(item.name, () => expandItem(name, contents, kind, item), "library-expand");
        name.dataset.action = "expand";
        name.setAttribute("aria-expanded", "false"); heading.append(name);
        const edit = itemIcon(`Edit ${item.name} in Window Warp`, "edit", event => editInWarp(kind, item, event.currentTarget));
        edit.dataset.action = "edit";
        const remove = itemIcon(`Delete ${item.name}`, "delete", event => openDelete(kind, item, event.currentTarget));
        remove.dataset.action = "delete";
        heading.append(edit, remove);
        const count = document.createElement("span"); count.className = "row-count";
        const amount = activeTab === "saved" ? item.tabCount : item.windowCount;
        count.textContent = Number.isInteger(amount) ? `${amount} ${activeTab === "saved" ? "tab" : "window"}${amount === 1 ? "" : "s"}` : "";
        heading.append(count); row.append(heading);
        const actions = document.createElement("div"); actions.className = "row-actions";
        if (activeTab === "saved") {
            const thisKind = typeof api.runtime.getURL === "function" && api.runtime.getURL("").startsWith("moz-extension:") ? "firefox" : "chromium";
            const openNew = button("Open new window", event => item.kind && item.kind !== thisKind
                ? openDestination("open-saved-browser", {savedBrowserId:item.id}, item.name, event.currentTarget)
                : openInNewWindow(item, event.currentTarget));
            openNew.setAttribute("aria-label", `Open ${item.name} in a new window${!item.kind || item.kind === thisKind ? " using this browser profile" : ""}`);
            openNew.dataset.action = "open-new";
            if (!item.kind || item.kind === thisKind) openNew.dataset.profileHint = "Uses this browser profile";
            const openHere = button("Open here", event => openInCurrent(item, event.currentTarget));
            openHere.setAttribute("aria-label", `Open ${item.name} here using this browser profile`);
            openHere.dataset.action = "open-here";
            openHere.dataset.profileHint = "Uses this browser profile";
            actions.append(openNew, openHere);
            const sync = button("Sync tabs", event => openChooser("elsewhere", `saved:${item.id}`, event.currentTarget), "row-sync");
            sync.dataset.action = "sync"; sync.setAttribute("aria-label", `Sync current tabs to ${item.name}`); actions.append(sync);
        } else {
            const open = button("Open workspace", event => openDestination("open-workspace", {workspaceId:item.id}, item.name, event.currentTarget));
            open.dataset.action = "open"; open.setAttribute("aria-label", `Open ${item.name} workspace`); actions.append(open);
            if (item.items?.length) {
                const sync = button("Sync tabs", event => openChooser("elsewhere", `workspace:${item.id}`, event.currentTarget), "row-sync");
                sync.dataset.action = "sync"; sync.setAttribute("aria-label", `Sync current tabs to ${item.name}`); actions.append(sync);
            }
        }
        row.append(actions, contents); target.append(row);
        if (expanded.has(String(item.id))) expandItem(name, contents, kind, item, expanded.get(String(item.id)));
        if (focused?.id === String(item.id)) focusReplacement = [...row.querySelectorAll("[data-action]")].find(node => node.dataset.action === focused.action) || name;
    }
    if (focused) (focusReplacement || $("#list-search")).focus();
}
async function showStatus() {
    const sequence = ++statusSequence;
    const result = await message("status", {windowId:await currentWindowId()});
    if (sequence !== statusSequence) return true;
    if (result?.error) { currentStatus = {}; setStatus(result.error, {error:true, source:"state"}); $("#update").disabled = true; return false; }
    const settings = await api.storage.local.get(["liveSharing", "liveError", "profilePath", "profileName", "openHereGuard"]);
    const guardState = settings.openHereGuard ? await message("open-guard-state") : null;
    if (sequence !== statusSequence) return true;
    guardPending = !!settings.openHereGuard;
    guardSessionChanged = guardPending && guardState?.sessionChanged !== false;
    const previousItems = JSON.stringify(activeTab === "saved" ? savedBrowsers : workspaces);
    currentStatus = result;
    workspaces = result.workspaces || []; savedBrowsers = result.savedBrowsers || [];
    $("#live").checked = !!result.live && !!settings.liveSharing;
    $("#live-label").textContent = `Live updates: ${$("#live").checked ? "On" : "Off"}`;
    const chosen = settings.profilePath || "", profile = $("#profile"); profile.replaceChildren(); profile.append(option("", isFirefox() ? "Choose a Firefox profile" : "Browser default (profile not selected)"));
    for (const item of result.profiles || []) profile.append(option(item.path, item.name));
    if (chosen && ![...profile.options].some(item => item.value === chosen)) profile.append(option(chosen, settings.profileName || chosen));
    profile.value = chosen;
    if (!Number.isInteger(result.libraryVersion) || result.libraryVersion < 1) {
        compatible = false; showView("none"); $("#upgrade-required").hidden = false; $("#update").disabled = true;
        setStatus("Update Window Warp to use the new saved tabs and workspace controls.", {error:true, source:"state"});
        return true;
    }
    $("#upgrade-required").hidden = true;
    if (compatible === false) showView("library");
    compatible = true;
    $("#workspace").textContent = result.destination || "No saved destination yet";
    $("#sharing").textContent = $("#live").checked ? "Live tab changes are saved to the linked destination." : "Tabs are shared only when requested.";
    const destination = $("#destination"); destination.replaceChildren();
    const known = result.destination || "No current sync destination";
    destination.append(option("current", known), option("change", "Choose current sync destination…"));
    $("#update").disabled = syncBusy || !(result.destination || result.hasOwners || savedBrowsers.length || workspaces.some(item => item.items?.length));
    const selectedProfile = (result.profiles || []).find(item => item.path === chosen);
    $("#save-profile-hint").textContent = chosen
        ? `Restore profile: ${selectedProfile?.name || settings.profileName || chosen}. Change in Settings.`
        : isFirefox() ? "Restore profile: Not selected. Choose this Firefox profile in Settings before saving."
        : "Restore profile: Browser default (profile not selected). Change in Settings.";
    $("#profile-hint").textContent = isFirefox()
        ? "Choose the Firefox profile used by this window. Window Warp checks it before saving."
        : "Choose a profile to use when restoring tabs.";
    updateCaptureControls();
    if (!listRendered || previousItems !== JSON.stringify(activeTab === "saved" ? savedBrowsers : workspaces)) renderList();
    const problems = [];
    if (settings.openHereGuard) problems.push(guardSessionChanged
        ? "Firefox or the extension restarted while tabs were opening. Review your open windows and choose a current sync destination before syncing."
        : "Review the opened tabs and choose a current sync destination before syncing.");
    if (result.storageError) problems.push(result.storageError);
    if (result.windowsAvailable === false) problems.push("Window Warp cannot see open windows. Check its desktop integration.");
    if ($("#live").checked && settings.liveError) problems.push(`Live update failed: ${settings.liveError}`);
    if (problems.length) setStatus(problems.join(" "), {error:true, source:"state"});
    else if (result.updatePending) setStatus("Update ready. Reload the extension if needed.", {persistent:true, source:"state"});
    else setStatus("Connected", {quiet:true, source:"state"});
    return true;
}
async function init() {
    const settings = await api.storage.local.get(["enabled", "pairing", "liveSharing"]);
    $("#pairing").value = settings.pairing || "";
    setConnected(!!settings.enabled && !!settings.pairing);
    if (settings.enabled && settings.pairing) {
        if (!await showStatus()) { $("#pairing-section").hidden = false; $("#connected").hidden = true; }
    } else setStatus("Connect to get started.", {quiet:true});
    await resumePendingOperations();
}
async function changeLive(live) {
    const report = (value, options = {}) => setStatus(value, {...options, key:"live-updates"});
    switchesBusy(true);
    report("Updating live updates…", {persistent:true});
    try {
        if (!live) await api.storage.local.set({liveSharing:false, liveError:"", openHereResume:false, liveUserDisabled:true});
        else await api.storage.local.set({liveUserDisabled:false});
        const result = await message("set-live", {live});
        if (result?.error) { if (live) await api.storage.local.set({liveUserDisabled:true}); $("#live").checked = false; report(result.error, {error:true}); }
        else { await api.storage.local.set({liveSharing:live, liveUserDisabled:!live}); await showStatus(); report(`Live updates ${live ? "on" : "off"}.`); }
    } finally { switchesBusy(false); }
}
async function connect(live = false) {
    const pairing = $("#pairing").value.trim();
    const report = (value, options = {}) => setStatus(value, {...options, key:"connect"});
    if (!pairing) { pendingLive = live; setConnected(false); report("Enter the pairing code from Window Warp.", {error:true}); $("#pairing").focus(); return; }
    pendingLive = false; switchesBusy(true);
    report("Connecting…", {persistent:true});
    try {
        await api.storage.local.set({pairing, enabled:true, liveSharing:false, liveError:""}); setConnected(true);
        const reset = await message("set-live", {live:false});
        if (reset?.error || !await showStatus()) {
            await api.storage.local.set({enabled:false, liveSharing:false}); setConnected(false);
            if (reset?.error) report(reset.error, {error:true});
            else { deferredActions = deferredActions.filter(item => item.options.key !== "connect"); updateDismissLabel(); }
            return;
        }
        report("Connected.");
        if (live) await changeLive(true);
    } finally { switchesBusy(false); }
}
async function openDestination(action, options, name, trigger) {
    const progressKey = `${action}:${options.workspaceId || options.savedBrowserId || name}`;
    const report = (value, details = {}) => setStatus(value, {...details, key:progressKey});
    const wasFocused = document.activeElement === trigger;
    trigger.disabled = true; report(`Opening ${name}…`, {persistent:true});
    try {
        const started = await message(action, {...options, operationLabel:name});
        if (started?.error) { report(started.error, {error:true}); return; }
        if (!started?.operationId) { report("Window Warp did not start opening this item.", {error:true}); return; }
        deferredActions = deferredActions.filter(notice => notice.options.key !== progressKey);
        updateDismissLabel();
        const record = {operationId:started.operationId, action, name, startedAt:Date.now()};
        await monitorOperation(record, started.persistenceWarning);
    } finally { trigger.disabled = false; restoreActionFocus(trigger, wasFocused); }
}
function presentOperationResult(record, result) {
    const key = operationPrefix + record.operationId;
    const partial = result.failed ? ` ${result.failed} window${result.failed === 1 ? "" : "s"} could not open.` : "";
    const value = result.error ? `Could not open ${record.name}: ${result.error}`
        : `${result.failed && !result.opened ? "Could not open" : "Opened"} ${record.name}.${partial}${result.warning ? ` ${result.warning}` : ""}`;
    const warning = result.persistenceWarning ? ` ${result.persistenceWarning}` : "";
    const options = {
        error:!!result.error || !!result.failed || !!result.warning || !!result.persistenceWarning,
        key:`operation:${record.operationId}`,
        completion:true,
        onDismiss:() => { void api.storage.local.remove(key).catch(error => console.error("Removing the acknowledged opening result failed", error)); }
    };
    setStatus(value + warning, options);
}
async function monitorOperation(record, persistenceWarning = "") {
    const id = record.operationId, key = operationPrefix + id;
    if (activeOperations.has(id)) return;
    activeOperations.add(id);
    const report = (value, details = {}) => setStatus(value, {...details, key:`operation:${id}`});
    try {
        if (record.result?.done) { presentOperationResult(record, record.result); return; }
        report(`Opening ${record.name}…${persistenceWarning ? ` ${persistenceWarning}` : ""}`, {error:!!persistenceWarning, persistent:true});
        const deadline = Date.now() + 120000;
        while (Date.now() < deadline) {
            await new Promise(resolve => setTimeout(resolve, 500));
            let result = await message("operation-status", {operationId:id});
            if (result?.done) {
                if (result.persistenceWarning) {
                    try {
                        const {persistenceWarning:_, ...savedResult} = result;
                        await api.storage.local.set({[key]:{...record, result:savedResult}});
                        result = savedResult;
                    } catch { /* Keep the warning visible with the result. */ }
                }
                await showStatus();
                presentOperationResult(record, result);
                return;
            }
            if (result?.error === "That browser operation is no longer available.") {
                const missing = {done:true, error:"Window Warp no longer has the result. Check whether this item opened."};
                try { await api.storage.local.set({[key]:{...record, result:missing}}); }
                catch { missing.persistenceWarning = "The opening result may be lost if this popup closes."; }
                presentOperationResult(record, missing);
                return;
            }
            if (result?.error) {
                report(`Couldn't check ${record.name}: ${result.error} Reopen this popup to try again or check Window Warp.`, {error:true});
                return;
            }
        }
        report(`Opening ${record.name} is still in progress. Reopen this popup to check again.`, {persistent:true});
    } finally { activeOperations.delete(id); }
}
async function resumePendingOperations() {
    try {
        const stored = await api.storage.local.get(null);
        for (const [key, record] of Object.entries(stored || {})) {
            if (!key.startsWith(operationPrefix) || !record || typeof record.operationId !== "string"
                || key !== operationPrefix + record.operationId || typeof record.name !== "string"
                || !["open-workspace", "open-saved-browser"].includes(record.action)) continue;
            void monitorOperation(record);
        }
    } catch (error) {
        console.error("Reading pending opening results failed", error);
        setStatus("Couldn't check earlier opening results. Reopen the popup or check Window Warp.", {error:true, key:"pending-operations"});
    }
}
async function openInCurrent(item, trigger) {
    const report = (value, options = {}) => setStatus(value, {...options, key:`open-here:${item.id}`});
    const wasFocused = document.activeElement === trigger;
    trigger.disabled = true;
    try {
        const window = await currentWindow();
        if (!window || window.incognito || !Number.isInteger(window.id)) { report("Open a non-private browser window and try again.", {error:true}); return; }
        if ($("#live").checked) {
            pendingOpenHere = {item, windowId:window.id, trigger};
            $("#open-here-description").textContent = `Live updates will save all tabs in this window to ${item.name}, including tabs already open.`;
            showView("open-here"); $("#open-here-confirm").focus(); return;
        }
        await runOpenInCurrent(item, window.id);
    } catch { report("Could not open the saved tabs in this browser window.", {error:true}); }
    finally { trigger.disabled = false; restoreActionFocus(trigger, wasFocused); }
}
async function openInNewWindow(item, trigger) {
    const report = (value, options = {}) => setStatus(value, {...options, key:`open-new:${item.id}`});
    const wasFocused = document.activeElement === trigger;
    trigger.disabled = true;
    try {
        const result = await message("open-saved-in-new", {savedBrowserId:item.id, expectedRevision:item.itemRevision || ""});
        await showStatus();
        if (result?.error) { report(result.error, {error:true}); return; }
        const opened = result.opened || 0, failed = result.failed || 0;
        const destination = result.linked ? ` Current sync destination: ${result.destination || item.name}.` : "";
        report(`${opened ? `Opened ${opened} tab${opened === 1 ? "" : "s"} in a new window.` : "No tabs could be opened."}${destination}${result.warning ? ` ${result.warning}` : ""}`, {error:!opened || !!failed || !!result.warning});
    } finally { trigger.disabled = false; restoreActionFocus(trigger, wasFocused); }
}
async function runOpenInCurrent(item, windowId) {
    const report = (value, options = {}) => setStatus(value, {...options, key:`open-here:${item.id}`});
    try {
        const result = await message("open-saved-in-current", {savedBrowserId:item.id, windowId, expectedRevision:item.itemRevision || ""});
        if (result?.error) { await showStatus(); report(result.error, {error:true}); return; }
        const opened = result.opened || 0, failed = result.failed || 0;
        await showStatus();
        const destination = result.linked ? ` Current sync destination: ${result.destination || item.name}.` : "";
        if (!opened) { report(`No tabs could be opened.${destination}${result.warning ? ` ${result.warning}` : ""}`, {error:true}); return; }
        report(`Opened ${opened} tab${opened === 1 ? "" : "s"} beside your current tabs.${destination}${result.warning ? ` ${result.warning}` : ""}`, {error:!!failed || !!result.warning});
    } catch { report("Could not open the saved tabs in this browser window.", {error:true}); }
}
async function editInWarp(kind, item, trigger) {
    const wasFocused = document.activeElement === trigger;
    trigger.disabled = true;
    try {
        const result = await message(kind === "saved" ? "edit-saved-browser" : "edit-workspace", kind === "saved" ? {savedBrowserId:item.id} : {workspaceId:item.id});
        const error = result?.error === "Unsupported browser action." ? "Update Window Warp to edit this item." : result?.error;
        setStatus(error || `Opening ${item.name} in Window Warp…`, {error:!!error, key:`edit:${kind}:${item.id}`});
    } finally { trigger.disabled = false; restoreActionFocus(trigger, wasFocused); }
}
function openDelete(kind, item, trigger) {
    pendingDelete = {kind, item, trigger};
    $("#delete-title").textContent = kind === "saved" ? "Delete saved browser?" : "Delete workspace?";
    $("#delete-description").textContent = kind === "saved"
        ? `Delete “${item.name}” and its saved tabs? Open windows and workspaces will stay as they are.`
        : `Delete “${item.name}” and its saved contents? Open windows will stay open.`;
    feedback($("#delete-feedback"), ""); showView("delete"); $("#delete-cancel").focus();
}
function cancelDelete() {
    if (deleteBusy || !pendingDelete) return;
    const trigger = pendingDelete.trigger; pendingDelete = null; showView("library"); actionFocusTarget(trigger).focus();
}
async function prepareSave() {
    try {
        const current = await currentWindow();
        if (current?.incognito) { setStatus("Open a non-private browser window and try again.", {error:true}); return; }
        const windows = (await api.windows.getAll({populate:true, windowTypes:["normal"]})).filter(win => !win.incognito && win.tabs?.some(tab => tab.url));
        if (!windows.length) { setStatus("Open a non-private browser window with tabs to save.", {error:true}); return; }
        const select = $("#save-window"); select.replaceChildren();
        for (const win of windows) select.append(option(String(win.id), `${win.tabs.find(tab => tab.active)?.title || "Browser window"} (${win.tabs.length} tabs)`));
        const match = windows.find(win => win.id === current?.id) || (!current && windows.length === 1 ? windows[0] : null);
        if (match) select.value = String(match.id);
        else { select.prepend(option("", "Choose a browser window")); select.value = ""; }
        $("#save-window-label").hidden = windows.length === 1 && !!match; select.hidden = windows.length === 1 && !!match;
        $("#save-kind").value = "browser";
        $("#save-kind-hint").textContent = "Create a saved browser containing this window’s tabs.";
        $("#browser-name").value = typeof api.runtime.getURL === "function" && api.runtime.getURL("").startsWith("moz-extension:") ? "Firefox tabs" : "Browser tabs";
        $("#save-link").checked = !!match && !currentStatus.destination; feedback($("#save-feedback"), ""); showView("save"); $("#browser-name").focus(); $("#browser-name").select?.();
        void refreshCaptureCandidates();
    } catch { setStatus("Could not read the open browser windows. Try again.", {error:true}); }
}
function selectedCaptureCandidate() {
    const raw = $("#save-window").value;
    const selected = $("#save-native-window").value;
    if (!raw || !selected || captureWindowId !== Number(raw)) return null;
    return captureCandidates[Number(selected) - 1] || null;
}
function captureLocation(candidate) {
    const rect = candidate.rect;
    const position = rect && [rect.x, rect.y, rect.width, rect.height].every(Number.isFinite)
        ? `${rect.width} × ${rect.height} at ${rect.x}, ${rect.y}` : "Position unavailable";
    const monitor = candidate.monitorName || (Number.isInteger(candidate.monitor) ? `Monitor ${candidate.monitor}` : "Monitor unavailable");
    return `${monitor}; ${position}`;
}
function updateCaptureControls() {
    const candidate = selectedCaptureCandidate();
    $("#confirm-save-browser").disabled = saveBusy || captureLoading || !candidate || (isFirefox() && !$("#profile").value);
    $("#save-native-window").disabled = saveBusy || captureLoading || !captureCandidates.length;
    $("#refresh-native-windows").disabled = saveBusy || captureLoading || !$("#save-window").value;
    $("#settings-toggle").disabled = saveBusy;
    for (const selector of ["#save-window", "#save-kind", "#browser-name", "#save-link", "#cancel-save-browser"]) $(selector).disabled = saveBusy;
    $("#save-native-details").textContent = candidate
        ? `Application: ${candidate.appId || "Unknown application"}\nProcess: ${candidate.pid}\nExecutable: ${candidate.path || "Path not available"}\nScreen: ${captureLocation(candidate)}`
        : "";
}
function clearCaptureCandidates() {
    captureSequence++;
    captureWindowId = null; captureCandidates = []; captureLoading = false;
    $("#save-native-window").replaceChildren(option("", "Choose a desktop browser window"));
    feedback($("#save-native-feedback"), "");
    updateCaptureControls();
}
async function refreshCaptureCandidates() {
    const sequence = ++captureSequence;
    const raw = $("#save-window").value;
    captureWindowId = null; captureCandidates = []; captureLoading = !!raw;
    $("#save-native-window").replaceChildren(option("", raw ? "Checking desktop windows…" : "Choose a browser window first"));
    feedback($("#save-feedback"), "");
    feedback($("#save-native-feedback"), raw ? "Checking desktop browser windows…" : "Choose a browser window to see its desktop windows.");
    updateCaptureControls();
    if (!raw) return;
    const result = await message("capture-candidates", {windowId:Number(raw)});
    if (sequence !== captureSequence || $("#save-browser-form").hidden || $("#save-window").value !== raw) return;
    captureLoading = false;
    if (result?.error || !Array.isArray(result?.candidates)) {
        $("#save-native-window").replaceChildren(option("", "Desktop windows unavailable"));
        feedback($("#save-native-feedback"), `${result?.error || "Could not check desktop windows."} Check that Window Warp is running, then refresh.`, {error:true});
        updateCaptureControls();
        return;
    }
    captureWindowId = Number(raw);
    captureCandidates = result.candidates.filter(item => item && typeof item.id === "string" && item.id && Number.isInteger(item.pid) && item.pid > 0 && typeof item.revision === "string" && item.revision);
    const select = $("#save-native-window"); select.replaceChildren();
    if (!captureCandidates.length) {
        select.append(option("", "No desktop browser windows found"));
        feedback($("#save-native-feedback"), "No matching desktop browser windows found. Bring or move the window into view, then refresh.", {error:true});
    } else {
        select.append(option("", "Choose a desktop browser window"));
        captureCandidates.forEach((item, index) => select.append(option(String(index + 1), `${item.appId || "Unknown application"} (PID ${item.pid}); ${captureLocation(item)}`)));
        select.value = "";
        feedback($("#save-native-feedback"), "");
    }
    updateCaptureControls();
}
function fillTargets() {
    const select = $("#target-destination"); select.replaceChildren(); select.append(option("", "Choose a destination"));
    const browsers = document.createElement("optgroup"); browsers.label = "Saved browsers";
    for (const item of savedBrowsers) browsers.append(option(`saved:${item.id}`, item.name));
    const spaces = document.createElement("optgroup"); spaces.label = "Workspaces";
    for (const item of workspaces.filter(item => item.items?.length)) spaces.append(option(`workspace:${item.id}`, item.name));
    if (browsers.children.length) select.append(browsers);
    if (spaces.children.length) select.append(spaces);
    select.value = ""; fillTargetItems();
}
function fillTargetItems() {
    const value = $("#target-destination").value || "", workspace = value.startsWith("workspace:") ? workspaces.find(item => item.id === value.slice(10)) : null;
    const select = $("#target-item"); select.replaceChildren();
    $("#target-item-label").hidden = !workspace; select.hidden = !workspace;
    if (!workspace) return;
    if (workspace.items.length > 1) select.append(option("", "Choose a browser window"));
    for (const item of workspace.items) select.append(option(String(item.index), item.label || "Browser window"));
    if (workspace.items.length === 1) select.value = String(workspace.items[0].index);
}
function selectedChoice() {
    const value = $("#target-destination").value || "";
    if (value.startsWith("saved:")) {
        const item = savedBrowsers.find(item => item.id === value.slice(6));
        return item ? {label:item.name, options:{savedBrowserId:item.id, expectedRevision:item.itemRevision || ""}} : null;
    }
    if (value.startsWith("workspace:")) {
        const workspace = workspaces.find(item => item.id === value.slice(10));
        const raw = $("#target-item").value;
        const item = raw === "" ? null : workspace?.items.find(item => String(item.index) === raw);
        return workspace && item ? {label:`${workspace.name} / ${item.label || "Browser window"}`, options:{workspaceId:workspace.id, itemIndex:item.index, expectedRevision:item.revision || ""}} : null;
    }
    return null;
}
function singleSyncTarget() {
    const targets = savedBrowsers.map(item => `saved:${item.id}`);
    for (const workspace of workspaces) for (const _item of workspace.items || []) targets.push(`workspace:${workspace.id}`);
    return targets.length === 1 ? targets[0] : "";
}
function openChooser(mode, target = "", trigger = null, itemIndex = null, sourceWindowId = null, remember = false) {
    chooserMode = mode; pendingChoice = null; pendingRemember = false; showView("chooser"); fillTargets(); feedback($("#chooser-feedback"), "");
    chooserTrigger = trigger;
    chooserSource = Number.isInteger(sourceWindowId) ? Promise.resolve(sourceWindowId) : currentWindowId();
    $("#chooser-confirm").hidden = true; $("#chooser-actions").hidden = false;
    $("#chooser-remember-row").hidden = !remember;
    $("#chooser-remember").checked = remember;
    $("#chooser-remember").disabled = false;
    $("#chooser-title").textContent = mode === "link" ? "Current sync destination" : "Sync tabs";
    $("#chooser-hint").textContent = mode === "link" ? "Choose where future syncs for this window should go." : "Update a different saved browser or workspace once. Your current sync destination stays the same.";
    $("#chooser-review").textContent = mode === "link" ? "Use destination" : "Review update";
    if (target) {
        $("#target-destination").value = target; fillTargetItems();
        if (itemIndex !== null && !$("#target-item").hidden) $("#target-item").value = String(itemIndex);
        if (selectedChoice()) { reviewChoice(); return; }
        if (!$("#target-item").hidden) { $("#target-item").focus(); return; }
    }
    $("#target-destination").focus();
}
async function suggestSyncDestination(trigger) {
    const windowId = await currentWindowId();
    if (!Number.isInteger(windowId)) { setStatus("Open a non-private browser window and try again.", {error:true, key:"sync-current"}); return; }
    const result = await message("suggest-sync", {windowId});
    const candidates = (result?.suggestions || []).filter(candidate => {
        if (candidate.target?.startsWith("saved:")) return savedBrowsers.some(item => item.id === candidate.target.slice(6));
        if (candidate.target?.startsWith("workspace:")) return workspaces.some(item => item.id === candidate.target.slice(10) && item.items?.some(window => window.index === candidate.itemIndex));
        return false;
    });
    const unique = candidates.length === 1 ? candidates[0] : null;
    openChooser(guardPending ? "link" : "elsewhere", unique?.target || (!candidates.length ? singleSyncTarget() : ""), trigger, unique?.itemIndex ?? null, windowId, !guardPending);
    if (candidates.length > 1) $("#chooser-hint").textContent = `Possible matches: ${candidates.map(item => item.label).join(", ")}. Choose a destination to review.`;
    else if (result?.error) feedback($("#chooser-feedback"), "Could not suggest a match. Choose a destination to review.");
}
function closeChooser() {
    showView("library");
    actionFocusTarget(chooserTrigger).focus();
    chooserTrigger = null;
}
function reviewChoice() {
    pendingChoice = selectedChoice();
    if (!pendingChoice) { feedback($("#chooser-feedback"), "Choose a destination and browser window.", {error:true}); return; }
    feedback($("#chooser-feedback"), "");
    const remember = chooserMode === "elsewhere" && !$("#chooser-remember-row").hidden && $("#chooser-remember").checked;
    pendingRemember = remember;
    if (chooserMode === "link" && !$("#live").checked && !guardPending) { applyChoice(); return; }
    $("#chooser-confirm-text").textContent = chooserMode === "link" ? (guardPending
        ? `Tabs were interrupted while opening. Review all open browser windows, then confirm that this window should sync to ${pendingChoice.label}.`
        : `Live updates may replace the saved tabs in ${pendingChoice.label}. Change the current destination?`) : remember
            ? `${guardPending ? "Review all open browser windows. " : ""}Replace the saved tabs in ${pendingChoice.label} and use it as this window’s current sync destination?`
            : `Replace the saved tabs in ${pendingChoice.label} with tabs from this window? This is a one-time update.`;
    $("#chooser-confirm-button").textContent = chooserMode === "link" ? "Change destination" : "Update saved tabs";
    $("#chooser-remember").disabled = true;
    $("#chooser-actions").hidden = true; $("#chooser-confirm").hidden = false; $("#chooser-confirm-button").focus();
}
async function applyChoice() {
    if (!pendingChoice || chooserBusy) return;
    const controls = ["#chooser-review", "#chooser-confirm-button", "#chooser-cancel", "#chooser-keep", "#chooser-back", "#target-destination", "#target-item"];
    const restoreFocus = $("#chooser").contains(document.activeElement);
    chooserBusy = true; for (const selector of controls) $(selector).disabled = true;
    try {
        const id = await chooserSource;
        if (!Number.isInteger(id)) { feedback($("#chooser-feedback"), "Open a non-private browser window and try again.", {error:true}); return; }
        const remember = pendingRemember;
        const recovery = chooserMode === "link" && guardPending ? {confirmInterruptedOpen:true} : {};
        let result = await message(chooserMode === "link" ? "link-current" : "update-elsewhere", {...pendingChoice.options, windowId:id, ...recovery});
        if (result?.error) { feedback($("#chooser-feedback"), result.error, {error:true}); return; }
        const warning = result.warning;
        if (remember) {
            if (!result?.updated || typeof result.itemRevision !== "string") { feedback($("#chooser-feedback"), "Tabs were synced once. Reopen the popup to choose the current destination.", {error:true}); return; }
            result = await message("link-current", {...pendingChoice.options, windowId:id, expectedRevision:result.itemRevision});
            if (result?.error) { feedback($("#chooser-feedback"), `Tabs were synced once, but the destination was not remembered: ${result.error}`, {error:true}); return; }
        }
        const label = pendingChoice.label, mode = chooserMode, trigger = chooserTrigger;
        const targetKey = pendingChoice.options.savedBrowserId ? `saved:${pendingChoice.options.savedBrowserId}` : `workspace:${pendingChoice.options.workspaceId}:${pendingChoice.options.itemIndex ?? ""}`;
        showView("library"); await showStatus();
        if (restoreFocus && (document.activeElement === document.body || $("#chooser").contains(document.activeElement))) actionFocusTarget(trigger).focus();
        chooserTrigger = null;
        setStatus((mode === "link" ? `Current sync destination: ${label}.` : remember ? `Synced tabs to ${label}. Current sync destination: ${label}.` : `Updated ${label} once. The current sync destination stays the same.`) + (warning || result.warning ? ` ${warning || result.warning}` : ""), {error:!!(warning || result.warning), key:trigger === $("#update") ? "sync-current" : `${mode}:${targetKey}`});
    } finally { chooserBusy = false; for (const selector of controls) $(selector).disabled = false; }
}

$("#connect").addEventListener("click", () => connect(pendingLive));
$("#connection").addEventListener("change", async event => {
    if (event.target.checked) { await connect(); return; }
    setConnected(false); switchesBusy(true);
    try {
        await api.storage.local.set({enabled:false, liveSharing:false, openHereResume:false, liveUserDisabled:true});
        const result = await message("disconnect");
        setStatus(result?.error ? `Disconnected locally. Window Warp could not confirm the disconnect: ${result.error}` : "Disconnected.", {error:!!result?.error, quiet:!result?.error});
    }
    finally { switchesBusy(false); }
});
$("#live").addEventListener("change", async event => {
    if (event.target.checked && !$("#connection").checked) { await connect(true); return; }
    await changeLive(event.target.checked);
});
$("#settings-toggle").addEventListener("click", () => { settingsOpen = !settingsOpen; $("#settings-panel").hidden = !settingsOpen; $("#settings-toggle").setAttribute("aria-expanded", String(settingsOpen)); setConnected($("#connection").checked); if (settingsOpen) $("#profile").focus(); });
$("#settings-back").addEventListener("click", () => { settingsOpen = false; $("#settings-panel").hidden = true; $("#settings-toggle").setAttribute("aria-expanded", "false"); setConnected($("#connection").checked); $("#settings-toggle").focus(); });
$("#profile").addEventListener("change", async event => { const selected = event.target.selectedOptions[0]; await api.storage.local.set({profilePath:selected.value, profileName:selected.value ? selected.textContent : ""}); await showStatus(); });
for (const [tab, selector] of [["saved","#saved-tab"],["workspaces","#workspaces-tab"]]) {
    $(selector).addEventListener("click", () => selectTab(tab));
    $(selector).addEventListener("keydown", event => {
        if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
        event.preventDefault(); selectTab(event.key === "Home" ? "saved" : event.key === "End" ? "workspaces" : activeTab === "saved" ? "workspaces" : "saved", true);
    });
}
$("#list-search").addEventListener("input", event => { queries[activeTab] = event.target.value; renderList(); });
$("#destination").addEventListener("change", event => {
    if (event.target.value === "change") { event.target.value = "current"; openChooser("link"); }
});
$("#save-browser").addEventListener("click", prepareSave);
$("#cancel-save-browser").addEventListener("click", () => { if (saveBusy) return; clearCaptureCandidates(); showView("library"); $("#save-browser").focus(); });
$("#save-kind").addEventListener("change", event => { $("#save-kind-hint").textContent = event.target.value === "workspace" ? "Create a workspace containing this browser window and its tabs." : "Create a saved browser containing this window’s tabs."; });
$("#save-window").addEventListener("change", () => { $("#save-link").checked = false; feedback($("#save-feedback"), ""); void refreshCaptureCandidates(); });
$("#save-native-window").addEventListener("change", () => { feedback($("#save-feedback"), ""); updateCaptureControls(); });
$("#refresh-native-windows").addEventListener("click", () => { if (!saveBusy) void refreshCaptureCandidates(); });
$("#save-browser-form").addEventListener("submit", async event => {
    if (saveBusy) { event.preventDefault(); return; }
    event.preventDefault(); const name = $("#browser-name").value.trim(), raw = $("#save-window").value;
    if (!name) { feedback($("#save-feedback"), "Give this item a name.", {error:true}); $("#browser-name").focus(); return; }
    if (!raw) { feedback($("#save-feedback"), "Choose a browser window.", {error:true}); $("#save-window").focus(); return; }
    if (isFirefox() && !$("#profile").value) { feedback($("#save-feedback"), "Choose this Firefox profile in Settings before saving.", {error:true}); $("#settings-toggle").focus(); return; }
    const candidate = selectedCaptureCandidate();
    if (!candidate || captureLoading) { feedback($("#save-feedback"), "Choose a desktop browser window before saving.", {error:true}); $("#save-native-window").focus(); return; }
    const action = $("#save-kind").value === "workspace" ? "save-workspace" : "save-browser";
    const nativeWindow = {id:candidate.id, pid:candidate.pid, revision:candidate.revision};
    saveBusy = true; updateCaptureControls(); feedback($("#save-feedback"), "Saving…");
    try {
        const result = await message(action, {name, windowId:Number(raw), makeCurrent:$("#save-link").checked, nativeWindow});
        if (!result || result.error) { feedback($("#save-feedback"), result?.error || "Could not save. Try again.", {error:true}); return; }
        clearCaptureCandidates();
        showView("library"); selectTab(action === "save-workspace" ? "workspaces" : "saved"); await showStatus();
        setStatus(`Saved ${name}.${result.warning ? ` ${result.warning}` : ""}`, {error:!!result.warning});
    } finally { saveBusy = false; updateCaptureControls(); }
});
$("#update").addEventListener("click", async () => {
    if (syncBusy) return;
    const wasFocused = document.activeElement === $("#update");
    const expectedDestinationId = currentStatus.destinationId;
    syncBusy = true; $("#update").disabled = true;
    try {
        if (!currentStatus.destination || currentStatus.windowsAvailable === false) {
            await suggestSyncDestination($("#update")); return;
        }
        const id = await currentWindowId();
        if (!Number.isInteger(id)) { setStatus("Open a non-private browser window and try again.", {error:true, key:"sync-current"}); return; }
        const options = {windowId:id};
        if (typeof expectedDestinationId === "string") options.expectedDestinationId = expectedDestinationId;
        const result = await message("sync-current", options); await showStatus();
        if (result?.error?.includes("no unique saved destination")) {
            await suggestSyncDestination($("#update"));
        } else if (result?.error) setStatus(result.error, {error:true, key:"sync-current"}); else setStatus(`Synced tabs to ${result.destination}.`, {key:"sync-current"});
    } finally { syncBusy = false; $("#update").disabled = !(currentStatus.destination || currentStatus.hasOwners || savedBrowsers.length || workspaces.some(item => item.items?.length)); if (!$("#update").disabled) restoreActionFocus($("#update"), wasFocused); }
});
$("#target-destination").addEventListener("change", fillTargetItems);
$("#chooser-cancel").addEventListener("click", closeChooser);
$("#chooser-keep").addEventListener("click", closeChooser);
$("#chooser-back").addEventListener("click", () => { $("#chooser-confirm").hidden = true; $("#chooser-actions").hidden = false; $("#chooser-remember").disabled = false; $("#chooser-review").focus(); });
$("#chooser-review").addEventListener("click", reviewChoice);
$("#chooser-confirm-button").addEventListener("click", applyChoice);
$("#open-here-cancel").addEventListener("click", () => {
    const trigger = pendingOpenHere?.trigger; pendingOpenHere = null; showView("library");
    actionFocusTarget(trigger).focus();
});
$("#open-here-confirm").addEventListener("click", async () => {
    if (!pendingOpenHere) return;
    const {item, windowId, trigger} = pendingOpenHere;
    const wasFocused = document.activeElement === $("#open-here-confirm"); pendingOpenHere = null;
    $("#open-here-confirm").disabled = true; $("#open-here-cancel").disabled = true;
    try { showView("library"); await runOpenInCurrent(item, windowId); }
    finally { $("#open-here-confirm").disabled = false; $("#open-here-cancel").disabled = false; restoreActionFocus(trigger, wasFocused); }
});
$("#delete-cancel").addEventListener("click", cancelDelete);
document.addEventListener("keydown", event => { if (event.key === "Escape" && pendingDelete && !deleteBusy) { event.preventDefault(); cancelDelete(); } });
$("#delete-confirm").addEventListener("click", async () => {
    if (!pendingDelete || deleteBusy) return;
    const {kind, item} = pendingDelete;
    if (!item.revision) { feedback($("#delete-feedback"), "Update Window Warp and reopen the extension before deleting.", {error:true}); return; }
    deleteBusy = true; $("#delete-confirm").disabled = true; $("#delete-cancel").disabled = true;
    feedback($("#delete-feedback"), "Deleting…");
    try {
        const options = kind === "saved" ? {savedBrowserId:item.id} : {workspaceId:item.id};
        const result = await message(kind === "saved" ? "delete-saved-browser" : "delete-workspace", {...options, expectedRevision:item.revision});
        if (result?.error || !result?.deleted) {
            feedback($("#delete-feedback"), result?.error === "Unsupported browser action." ? "Update Window Warp before deleting." : result?.error || "Could not confirm deletion. Try again.", {error:true});
            await showStatus();
            return;
        }
        pendingDelete = null; showView("library"); await showStatus(); $("#list-search").focus();
        setStatus(`Deleted ${item.name}.${result.warning ? ` ${result.warning}` : ""}`, {error:!!result.warning, key:`delete:${kind}:${item.id}`});
    } finally { deleteBusy = false; $("#delete-confirm").disabled = false; $("#delete-cancel").disabled = false; }
});
$("#create-workspace").addEventListener("click", async () => { const result = await message("create-workspace"); setStatus(result?.error || "Continue creating the workspace in Window Warp.", {error:!!result?.error, key:"create-workspace"}); });
$("#open-workspaces").addEventListener("click", async () => { const result = await message("open-workspaces"); setStatus(result?.error || "Opening Workspaces in Window Warp…", {error:!!result?.error, key:"open-workspaces"}); });
$("#upgrade-open-workspaces").addEventListener("click", async () => { const result = await message("open-workspaces"); if (result?.error) setStatus(result.error, {error:true, key:"open-workspaces"}); });
api.runtime.onMessage?.addListener(event => { if (event?.event === "warp-live-updated") showStatus(); });
init();
