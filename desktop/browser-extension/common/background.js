/* Tab data is shared only for a requested capture, an update, or live sharing. */
const api = globalThis.browser || globalThis.chrome;
const firefox = api.runtime.getURL("").startsWith("moz-extension:");
const alarmPeriod = firefox ? 0.1 : 0.5;
const bridgePort = "43871";
let pending;
let pollTimer;
let liveEnabled = false;
let lastRequest = "";
let polling = null;
let pollAgain = false;
let installation;
const closingWindows = new Set();
const forgettingWindows = new Map();
let closingReady = Promise.resolve();
let closingTail = Promise.resolve();
let lastLiveState = "";
const inFlightRequests = new Set();
const inFlightLiveSnapshots = new Set();
const inFlightMutations = new Set();
let bridgeTail = Promise.resolve();
let openingSavedInCurrent = false;
let liveBlockedAfterOpen = false;
const fallbackSessionId = crypto.randomUUID();
let sessionIdPromise;
let clientIdPromise;
const bridgeEncoder = new TextEncoder();
const bridgeDecoder = new TextDecoder();
const bridgeProof = "window-warp-bridge-proof-v1";
const bridgePlaintextLimit = 4 * 1024 * 1024;

function bridgeHex(bytes) {
    return Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
}
function bridgeUnhex(value, length) {
    if (typeof value !== "string" || value.length !== length * 2 || !/^[0-9a-f]+$/.test(value)) throw new Error("Invalid secure bridge value");
    return Uint8Array.from(value.match(/../g), part => parseInt(part, 16));
}
function bridgeBase64(bytes) {
    let binary = "";
    for (let offset = 0; offset < bytes.length; offset += 8192) binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
    return btoa(binary);
}
function bridgeUnbase64(value, limit) {
    if (typeof value !== "string" || value.length > Math.ceil(limit / 3) * 4 || value.length % 4 !== 0) throw new Error("Invalid secure bridge response");
    const padding = value.endsWith("==") ? 2 : value.endsWith("=") ? 1 : 0;
    for (let index = 0; index < value.length - padding; index++) {
        const char = value.charCodeAt(index);
        if (!((char >= 65 && char <= 90) || (char >= 97 && char <= 122) || (char >= 48 && char <= 57) || char === 43 || char === 47)) throw new Error("Invalid secure bridge response");
    }
    const binary = atob(value);
    if (binary.length > limit) throw new Error("Secure bridge response is too large");
    return Uint8Array.from(binary, char => char.charCodeAt(0));
}
function bridgeAad(direction, client, challenge, requestIv = "") {
    return bridgeEncoder.encode(`window-warp/bridge/v1/${direction}/${client}/${challenge}${requestIv ? `/${requestIv}` : ""}`);
}
async function bridgePost(body, timeoutMs = 5000) {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), timeoutMs);
    try {
        const response = await fetch(`http://127.0.0.1:${bridgePort}/bridge`, {
            method:"POST", headers:{"Content-Type":"text/plain"}, body:JSON.stringify(body),
            redirect:"error", credentials:"omit", cache:"no-store", signal:controller.signal
        });
        if (!response.ok && response.ok !== undefined) throw new Error("Bridge request failed");
        const limit = body.action === "challenge" ? 4096 : Math.ceil((bridgePlaintextLimit + 16) / 3) * 4 + 4096;
        const advertised = response.headers?.get("content-length");
        if (advertised && Number(advertised) > limit) { await response.body?.cancel(); throw new Error("Bridge response too large"); }
        const reader = response.body?.getReader();
        if (!reader) throw new Error("Cannot read secure bridge response");
        const chunks = []; let total = 0;
        while (true) {
            const part = await reader.read();
            if (part.done) break;
            total += part.value.byteLength;
            if (total > limit) { await reader.cancel(); throw new Error("Bridge response too large"); }
            chunks.push(part.value);
        }
        const bytes = new Uint8Array(total); let offset = 0;
        for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
        return JSON.parse(bridgeDecoder.decode(bytes));
    } finally { clearTimeout(timeout); }
}

async function secureSnapshot(token, payload, allowed = null) {
    let key, client, challenge;
    try {
        key = await crypto.subtle.importKey("raw", bridgeUnhex(token, 16), {name:"AES-GCM"}, false, ["encrypt", "decrypt"]);
        client = bridgeHex(crypto.getRandomValues(new Uint8Array(32)));
        challenge = await bridgePost({action:"challenge", nonce:client});
    } catch { return {error:"Cannot reach Window Warp securely. Open the app and check the pairing code."}; }
    try {
        bridgeUnhex(challenge?.challenge, 16);
        const iv = bridgeUnhex(challenge?.iv, 12);
        const proof = bridgeUnbase64(challenge?.proof, 128);
        const verified = await crypto.subtle.decrypt({name:"AES-GCM", iv, additionalData:bridgeAad("proof", client, challenge.challenge), tagLength:128}, key, proof);
        if (bridgeDecoder.decode(verified) !== bridgeProof) throw new Error("Invalid bridge proof");
    } catch { return {error:"Cannot verify Window Warp. Update the desktop app and extension, then reconnect using the current pairing code."}; }
    let actionSent = false;
    try {
        // Browser tabs and the request payload are not read until the desktop
        // proves it knows the pairing key. The key itself is never sent.
        if (allowed && !await allowed()) return {error:"Live tab sharing is off."};
        const plaintext = bridgeEncoder.encode(JSON.stringify(await payload()));
        if (plaintext.length > bridgePlaintextLimit) return {error:"The browser request is too large. Close some tabs and try again."};
        const requestIv = bridgeHex(crypto.getRandomValues(new Uint8Array(12)));
        const encrypted = await crypto.subtle.encrypt({name:"AES-GCM", iv:bridgeUnhex(requestIv, 12), additionalData:bridgeAad("request", client, challenge.challenge), tagLength:128}, key, plaintext);
        if (allowed && !await allowed()) return {error:"Live tab sharing is off."};
        actionSent = true;
        const result = await bridgePost({action:"secure", challenge:challenge.challenge, iv:requestIv, ciphertext:bridgeBase64(new Uint8Array(encrypted))}, 120000);
        const responseIv = bridgeUnhex(result?.iv, 12);
        const response = bridgeUnbase64(result?.ciphertext, bridgePlaintextLimit + 16);
        const decrypted = await crypto.subtle.decrypt({name:"AES-GCM", iv:responseIv, additionalData:bridgeAad("response", client, challenge.challenge, requestIv), tagLength:128}, key, response);
        return JSON.parse(bridgeDecoder.decode(decrypted));
    } catch { return {error:actionSent ? "Cannot verify the Window Warp result. Check Window Warp before trying again; the action may have completed." : "Could not prepare the browser request. Try again."}; }
}

function managedInstallation() {
    installation ||= fetch(api.runtime.getURL("warp-managed.json")).then(response => response.json()).then(value => typeof value.id === "string" ? value.id : "").catch(() => "");
    return installation;
}
function browserSessionId() {
    sessionIdPromise ||= (async () => {
        if (!api.storage.session) return fallbackSessionId;
        const existing = (await api.storage.session.get("warpBrowserSession")).warpBrowserSession;
        if (typeof existing === "string" && existing.length > 0 && existing.length <= 128) return existing;
        await api.storage.session.set({warpBrowserSession:fallbackSessionId});
        return fallbackSessionId;
    })().catch(() => fallbackSessionId);
    return sessionIdPromise;
}
function browserClientId() {
    clientIdPromise ||= (async () => {
        const stored = (await api.storage.local.get("clientId")).clientId;
        if (typeof stored === "string" && stored) return stored;
        const generated = crypto.randomUUID();
        await api.storage.local.set({clientId:generated});
        return generated;
    })().catch(error => { clientIdPromise = null; throw error; });
    return clientIdPromise;
}
function newerVersion(next, current) {
    const parse = value => {
        if (typeof value !== "string" || !/^\d+(\.\d+){0,3}$/.test(value)) return null;
        const parts = value.split(".").map(Number);
        return parts.every(part => Number.isSafeInteger(part) && part <= 65535) ? parts : null;
    };
    const a = parse(next), b = parse(current);
    if (!a || !b) return false;
    for (let index=0; index<4; index++) {
        const difference = (a[index] || 0) - (b[index] || 0);
        if (difference) return difference > 0;
    }
    return false;
}
async function reloadUpdatedExtension(status) {
    if (!status.extensionVersion || !api.runtime.getManifest || !api.runtime.reload || !api.management?.getSelf || !newerVersion(status.extensionVersion, api.runtime.getManifest().version)) return false;
    try {
        const id = await managedInstallation();
        if (!id || (await api.management.getSelf()).installType !== "development") return false;
        const key = `${id}:${status.extensionVersion}`;
        if ((await api.storage.local.get("attemptedUpdate")).attemptedUpdate === key) return false;
        await api.storage.local.set({attemptedUpdate:key});
        api.runtime.reload();
        return true;
    } catch { return false; }
}

async function snapshot(action = "snapshot", options = {}) {
    // Capture and send in admission order. A delayed old live capture must not
    // arrive after a later destination change or manual sync.
    const request = bridgeTail.catch(() => {}).then(() => snapshotRequest(action, options));
    bridgeTail = request;
    inFlightRequests.add(request);
    try { return await request; } finally { inFlightRequests.delete(request); }
}

async function snapshotRequest(action, options) {
    await closingReady;
    const settings = await api.storage.local.get(["enabled", "pairing", "profilePath", "profileName", "clientId", "liveSharing", "openHereGuard"]);
    if ((!settings.enabled && action !== "disconnect") || !settings.pairing) return {error:"Connect this browser to Window Warp first."};
    if (options.live && action === "snapshot" && !settings.liveSharing) return {error:"Live tab sharing is off."};
    const [port, token, extra] = settings.pairing.split(":");
    if (port !== bridgePort || !/^[a-f0-9]{32}$/.test(token || "") || extra !== undefined) return {error:`Use the current pairing code from Window Warp settings (port ${bridgePort}).`};
    const clientId = await browserClientId();
    try {
        const needsLiveConsent = (action === "snapshot" && options.live) || (action === "set-live" && options.live && (options.restoreFromLocal || options.resumeGuardId));
        const allowed = needsLiveConsent || options.reconcileOff ? async () => {
            const latest = await api.storage.local.get(["enabled", "pairing", "liveSharing", "openHereGuard", "openHereResume", "liveUserDisabled"]);
            if (!latest.enabled || latest.pairing !== settings.pairing) return false;
            if (options.reconcileOff) return !!latest.liveUserDisabled && !latest.liveSharing && !openingSavedInCurrent;
            if (latest.liveUserDisabled) return false;
            if (options.resumeGuardId) return latest.openHereGuard?.id === options.resumeGuardId && !!latest.openHereResume;
            return !!latest.liveSharing && !latest.openHereGuard && !openingSavedInCurrent && !liveBlockedAfterOpen;
        } : null;
        const result = await secureSnapshot(token, async () => {
            const sessionId = await browserSessionId();
            let open;
            if ((settings.openHereGuard && action === "snapshot") || ["poll", "status", "capture-candidates", "link-current", "forget-window", "disconnect", "set-live", "create-workspace", "open-workspaces", "get-saved-tabs", "get-workspace-items", "rename-saved-browser", "edit-saved-browser", "edit-workspace", "delete-saved-browser", "delete-workspace", "open-saved-browser", "open-workspace", "operation-status", "focus-result"].includes(action)) open = [];
            else if (["save-browser", "save-workspace"].includes(action) || (action === "snapshot" && Number.isInteger(options.windowId))) {
                try { open = Number.isInteger(options.windowId) ? [await api.windows.get(options.windowId, {populate:true})] : []; }
                catch { open = []; }
            } else open = await api.windows.getAll({populate:true, windowTypes:["normal"]});
            // A closed window may be restored under a different ID even in the
            // same session. Quarantine all tabs until the user reviews recovery.
            const windows = open.filter(window => !window.incognito && !closingWindows.has(window.id)
                && !settings.openHereGuard).map(window => {
                const tabs = (window.tabs || []).filter(tab => typeof tab.url === "string" && tab.url.length > 0);
                return {id:window.id, title:tabs.find(tab=>tab.active)?.title || "", x:window.left, y:window.top, width:window.width, height:window.height,
                    activeTab:Math.max(1, tabs.findIndex(tab=>tab.active)+1), tabs:tabs.map(tab=>({url:tab.url,title:tab.title || ""}))};
            }).filter(window => window.tabs.length > 0);
            if (["status", "capture-candidates", "link-current"].includes(action) && Number.isInteger(options.windowId)) {
                try {
                    const window = await api.windows.get(options.windowId, {populate:false});
                    if (!window.incognito && (!window.type || window.type === "normal") && !closingWindows.has(window.id)) {
                        windows.push({id:window.id, title:"", x:window.left, y:window.top, width:window.width, height:window.height, activeTab:0, tabs:[]});
                    }
                } catch { /* A closed or unavailable window has no inferred destination. */ }
            }
            const safeOptions = {...options}; delete safeOptions.token; delete safeOptions.action; delete safeOptions.windows; delete safeOptions.sessionId; delete safeOptions.restoreFromLocal; delete safeOptions.resumeGuardId; delete safeOptions.reconcileOff; delete safeOptions.operationLabel;
            return {action, clientId, sessionId, installationId:await managedInstallation(), browser:firefox ? "firefox" : "chromium", supportsFocus:true, supportsTargetedSnapshot:true, openGuard:!!settings.openHereGuard, profilePath:open.length ? settings.profilePath || "" : "", profileName:open.length ? settings.profileName || "" : "", windows, ...safeOptions};
        }, allowed);
        if (["poll", "status"].includes(action) && !result.error) {
            const latest = await api.storage.local.get(["enabled", "liveSharing", "openHereGuard"]);
            liveEnabled = !!result.live && !!latest.enabled && !!latest.liveSharing && !latest.openHereGuard;
        }
        if (action === "status" && result.extensionVersion && api.runtime.getManifest) result.updatePending = newerVersion(result.extensionVersion, api.runtime.getManifest().version);
        return result;
    } catch { return {error:"Cannot reach Window Warp. Open the app and check the pairing code."}; }
}

async function focusRequestedTab(command) {
    let success = false;
    try {
        const windows = await api.windows.getAll({populate:true, windowTypes:["normal"]});
        const window = windows.find(item => item.id === command.windowId && !item.incognito && !closingWindows.has(item.id));
        const tabs = (window?.tabs || []).filter(tab => typeof tab.url === "string" && tab.url.length > 0);
        if (Array.isArray(command.expectedUrls) && tabs.length === command.expectedUrls.length
            && tabs.every((tab, index) => tab.url === command.expectedUrls[index])
            && Number.isInteger(command.tabIndex) && tabs[command.tabIndex]?.id != null) {
            await api.tabs.update(tabs[command.tabIndex].id, {active:true});
            success = true;
        }
    } catch { /* The browser window or tab may have closed. */ }
    await snapshot("focus-result", {requestId:command.id, name:success ? "ok" : "failed"});
}

async function sendLiveSnapshot() {
    if (openingSavedInCurrent || liveBlockedAfterOpen) return {deferred:true};
    const flight = (async () => {
        const result = await snapshot("snapshot", {live:true});
        const message = result.error || "";
        if ((await api.storage.local.get("liveError")).liveError !== message) await api.storage.local.set({liveError:message});
        const state = JSON.stringify({destinations:result.destinations || {},error:message});
        if (state !== lastLiveState) {
            lastLiveState = state;
            try { if (api.runtime.sendMessage) await api.runtime.sendMessage({event:"warp-live-updated"}); } catch {}
        }
        return result;
    })();
    inFlightLiveSnapshots.add(flight);
    try { return await flight; } finally { inFlightLiveSnapshots.delete(flight); }
}

async function beginOpenGuard(windowId) {
    const settings = await api.storage.local.get(["liveSharing", "openHereGuard", "liveUserDisabled"]);
    if (settings.openHereGuard) throw new Error("Review the opened tabs and choose a current sync destination first.");
    const guard = {id:crypto.randomUUID(), sessionId:await browserSessionId(), windowId};
    // Persist the guard before changing tabs. A background restart cannot
    // resume live sharing or sync a partially opened window.
    await api.storage.local.set({liveSharing:false, openHereGuard:guard, openHereResume:!!settings.liveSharing && !settings.liveUserDisabled, liveError:""});
    liveEnabled = false; liveBlockedAfterOpen = true;
    const stopped = await snapshot("set-live", {live:false});
    if (stopped?.error) {
        await api.storage.local.set({liveUserDisabled:true, openHereResume:false});
        throw new Error("Could not pause live updates. Reconnect Window Warp and choose the current destination before trying again.");
    }
    return guard;
}

function sameOpenGuard(left, right) {
    return !!left && !!right && left.id === right.id && left.sessionId === right.sessionId && left.windowId === right.windowId;
}

async function mayReviewOpenGuard(guard, windowId, confirmedRestart) {
    try {
        if (confirmedRestart !== true) return false;
        const windows = await api.windows.getAll({populate:false, windowTypes:["normal"]});
        const normal = windows.filter(window => !window.incognito && (!window.type || window.type === "normal"));
        if (!normal.some(window => window.id === windowId)) return false;
        if (guard.sessionId !== await browserSessionId()) return true;
        return guard.windowId === windowId || !normal.some(window => window.id === guard.windowId);
    } catch { return false; }
}

async function finishOpenGuard(guard, openedTabs, noChanges = false) {
    if (!guard || (!noChanges && (!openedTabs.length || typeof api.tabs.get !== "function"))) return false;
    const deadline = Date.now() + 8000;
    while (Date.now() < deadline) {
        const settings = await api.storage.local.get(["openHereGuard", "openHereResume", "enabled", "liveUserDisabled"]);
        if (!sameOpenGuard(settings.openHereGuard, guard) || !settings.enabled) return false;
        let ready = noChanges;
        try { if (!noChanges) {
            const tabs = await Promise.all(openedTabs.map(tab => api.tabs.get(tab.id)));
            ready = tabs.every((tab, index) => tab.status === "complete" && typeof tab.url === "string"
                && (tab.url !== "about:blank" || openedTabs[index].url === "about:blank"));
        } } catch { return false; }
        if (ready) {
            let resumeSent = false;
            if (settings.openHereResume && !settings.liveUserDisabled) {
                const resumed = await snapshot("set-live", {live:true, resumeGuardId:guard.id});
                if (resumed?.error) {
                    const current = await api.storage.local.get(["openHereResume", "liveUserDisabled"]);
                    if (current.openHereResume && !current.liveUserDisabled) return false;
                } else resumeSent = true;
            }
            const latest = await api.storage.local.get(["openHereGuard", "openHereResume", "enabled", "liveUserDisabled"]);
            if (!sameOpenGuard(latest.openHereGuard, guard) || !latest.enabled) {
                await snapshot("set-live", {live:false});
                return false;
            }
            if ((!latest.openHereResume || latest.liveUserDisabled) && resumeSent) await snapshot("set-live", {live:false});
            await api.storage.local.set({liveSharing:!!latest.openHereResume && !latest.liveUserDisabled, openHereGuard:"", openHereResume:false, liveError:""});
            const final = await api.storage.local.get(["liveUserDisabled", "enabled"]);
            if (final.liveUserDisabled || !final.enabled) {
                await api.storage.local.set({liveSharing:false});
                if (resumeSent) await snapshot("set-live", {live:false});
            }
            liveBlockedAfterOpen = false; liveEnabled = !!latest.openHereResume && !latest.liveUserDisabled && !final.liveUserDisabled && !!final.enabled;
            return true;
        }
        await new Promise(resolve => setTimeout(resolve, 250));
    }
    return false;
}

async function openSaved(options, newWindow = false) {
    if (openingSavedInCurrent) return {error:"Wait for the other saved tabs to finish opening."};
    if (!newWindow && !Number.isInteger(options.windowId)) return {error:"Choose a browser window first."};
    openingSavedInCurrent = true;
    clearTimeout(pending);
    let guard = "", finished = false;
    try {
        // Complete older syncs and snapshots under their original owner before
        // changing either the association or the browser's tabs.
        await Promise.allSettled([...inFlightRequests, ...inFlightLiveSnapshots, ...inFlightMutations]);
        if (!newWindow) {
            let window;
            try { window = await api.windows.get(options.windowId); }
            catch { return {error:"That browser window is no longer open."}; }
            if (window.incognito || (window.type && window.type !== "normal")) return {error:"Open a non-private browser window and try again."};
        }
        const result = await snapshot("get-saved-tabs", {savedBrowserId:options.savedBrowserId});
        if (result?.error) return result;
        if (!result.tabs?.length) return {opened:0, failed:0};
        guard = await beginOpenGuard(newWindow ? null : options.windowId);
        let opened = 0, failed = 0, windowId = options.windowId; const openedTabs = [];
        let firstCreatedIndex = -1;
        if (newWindow) {
            let created;
            for (const [index, tab] of result.tabs.entries()) {
                try { created = await api.windows.create({url:tab.url, type:"normal", focused:true}); firstCreatedIndex = index; break; }
                catch { failed++; }
            }
            if (!created) return {opened:0, failed, linked:false, warning:"Could not open the tabs. Review your browser windows and choose a destination before syncing."};
            if (!Number.isInteger(created?.id)) throw new Error("Could not identify the new window. Review it before syncing.");
            windowId = created.id;
            guard = {...guard, windowId};
            await api.storage.local.set({openHereGuard:guard});
            const tabs = created.tabs || (await api.windows.get(windowId, {populate:true})).tabs;
            if (!Number.isInteger(tabs?.[0]?.id)) throw new Error("Could not identify the new window's first tab. Review it before syncing.");
            opened++; openedTabs.push({id:tabs[0].id, url:result.tabs[firstCreatedIndex].url, index:firstCreatedIndex});
        }
        for (const [index, tab] of result.tabs.entries()) {
            if (newWindow && index <= firstCreatedIndex) continue;
            try { const created = await api.tabs.create({windowId, url:tab.url, active:false}); opened++; openedTabs.push({id:created?.id, url:tab.url, index}); }
            catch { failed++; }
        }
        if (!opened) {
            try { finished = await finishOpenGuard(guard, [], true); } catch { finished = false; }
            return {opened, failed, linked:false, warning:`No tabs could be opened.${finished ? "" : " Review the current destination before syncing."}`};
        }
        const linked = await snapshot("link-current", {savedBrowserId:options.savedBrowserId, windowId,
            expectedRevision:result.itemRevision || options.expectedRevision || ""});
        if (!linked?.linked) {
            return {opened, failed, linked:false, warning:`Could not confirm the sync destination: ${linked?.error || "try again."} Review the tabs and choose a destination before syncing.`};
        }
        if (newWindow && Number.isInteger(result.activeTab) && openedTabs.length) {
            const active = openedTabs.find(tab => tab.index === result.activeTab - 1) || openedTabs[0];
            try { await api.tabs.update(active.id, {active:true}); }
            catch { failed++; }
        }
        if (!failed) {
            try { finished = await finishOpenGuard(guard, openedTabs); } catch { finished = false; }
        }
        const warning = `${failed ? `${failed} tab${failed === 1 ? "" : "s"} could not open.` : ""}${!finished ? " Review the tabs and choose a destination before syncing." : ""}`.trim();
        return {opened, failed, linked:true, windowId, destination:linked.destination || result.name || "", warning};
    } finally {
        openingSavedInCurrent = false;
        if (liveEnabled && !liveBlockedAfterOpen) schedule();
        void poll().catch(() => {});
    }
}

function poll() {
    if (polling) { pollAgain = true; return polling; }
    polling = (async () => {
        clearTimeout(pollTimer);
        let connected = false;
        try {
            do {
                pollAgain = false;
                const settings = await api.storage.local.get(["enabled", "pairing", "liveError", "liveSharing", "openHereGuard"]);
                connected = !!settings.enabled && !!settings.pairing;
                const alarm = await api.alarms.get("connection");
                if (connected && (!alarm || alarm.periodInMinutes !== alarmPeriod)) await api.alarms.create("connection", {periodInMinutes:alarmPeriod});
                else if (!connected && alarm) await api.alarms.clear("connection");
                if (connected) {
                    const wasLive = liveEnabled;
                    const status = await snapshot("poll");
                    if (!status.error && closingWindows.size) await Promise.allSettled([...closingWindows].map(forgetClosedWindow));
                    const current = await api.storage.local.get(["enabled", "liveSharing", "openHereGuard", "liveUserDisabled"]);
                    if (!status.error && status.live && current.liveUserDisabled && !current.liveSharing && !openingSavedInCurrent) {
                        await snapshot("set-live", {live:false, reconcileOff:true});
                    }
                    if (!status.error && !openingSavedInCurrent && current.enabled && current.liveSharing && !current.openHereGuard
                        && status.sessionKnown === false && status.previousClientKnown === true) {
                        const restored = await snapshot("set-live", {live:true, restoreFromLocal:true});
                        if (!restored?.error) { pollAgain = true; continue; }
                    }
                    if (status.requestId && status.requestId !== lastRequest && !openingSavedInCurrent) {
                        const result = await snapshot("snapshot", {requestId:status.requestId, ...(Number.isInteger(status.requestWindowId) ? {windowId:status.requestWindowId} : {})});
                        if (!result.error) lastRequest = status.requestId;
                    } else if (!status.error && liveEnabled && (!wasLive || settings.liveError)) await sendLiveSnapshot();
                    if (!status.error && Array.isArray(status.focusCommands)) for (const command of status.focusCommands) await focusRequestedTab(command);
                    if (!status.error) await reloadUpdatedExtension(status);
                } else liveEnabled = false;
            } while (pollAgain);
        } finally {
            polling = null;
            if (connected) pollTimer = setTimeout(poll, 5000);
        }
    })();
    return polling;
}
function schedule() {
    if (!liveEnabled || openingSavedInCurrent || liveBlockedAfterOpen) return;
    clearTimeout(pending);
    pending = setTimeout(async () => {
        const status = await snapshot("poll");
        if (!status.error && liveEnabled) await sendLiveSnapshot();
    }, 500);
}
for (const event of [api.tabs.onCreated, api.tabs.onUpdated, api.tabs.onActivated, api.tabs.onMoved, api.tabs.onAttached, api.tabs.onDetached, api.windows.onCreated, api.windows.onFocusChanged].filter(Boolean)) event.addListener(schedule);
api.tabs.onRemoved.addListener((_tabId, info) => { if (info?.isWindowClosing) closingWindows.add(info.windowId); schedule(); });
function forgetClosedWindow(windowId) {
    closingWindows.add(windowId);
    if (forgettingWindows.has(windowId)) return forgettingWindows.get(windowId);
    const operation = closingTail.catch(() => {}).then(async () => {
        await closingReady;
        const sessionId = await browserSessionId();
        await api.storage.local.set({warpClosedWindows:{sessionId, ids:[...closingWindows]}});
        const result = await snapshot("forget-window", {windowId});
        if (!result?.error) {
            closingWindows.delete(windowId);
            await api.storage.local.set({warpClosedWindows:{sessionId, ids:[...closingWindows]}});
        }
    });
    closingTail = operation;
    forgettingWindows.set(windowId, operation);
    operation.finally(() => forgettingWindows.delete(windowId)).catch(() => {});
    return operation;
}
api.windows.onRemoved.addListener(windowId => { void forgetClosedWindow(windowId).catch(() => {}); schedule(); });
api.runtime.onStartup.addListener(poll);
api.runtime.onInstalled.addListener(poll);
api.storage.onChanged.addListener(changes => { if (changes.liveSharing?.newValue === false || changes.enabled?.newValue === false) { lastLiveState=""; liveEnabled=false; } if (changes.liveSharing?.newValue === true) liveBlockedAfterOpen = false; if (changes.enabled || changes.pairing || changes.liveSharing) poll(); });
api.alarms.onAlarm.addListener(alarm => { if (alarm.name === "connection") return poll(); });
const blockedWhileOpening = new Set(["snapshot", "update", "capture-candidates", "save-browser", "save-workspace", "sync-current", "update-elsewhere", "link-current", "open-saved-browser", "open-workspace", "create-workspace", "set-live", "disconnect"]);
api.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (!["status", "open-guard-state", "snapshot", "update", "disconnect", "set-live", "capture-candidates", "save-browser", "save-workspace", "sync-current", "suggest-sync", "update-elsewhere", "link-current", "get-saved-tabs", "get-workspace-items", "open-saved-in-current", "open-saved-in-new", "rename-saved-browser", "edit-saved-browser", "edit-workspace", "delete-saved-browser", "delete-workspace", "open-saved-browser", "open-workspace", "operation-status", "create-workspace", "open-workspaces"].includes(message?.action)) return false;
    const options = message.action === "snapshot" ? {explicit:true} : (message.options || {});
    const blockedDuringOpen = blockedWhileOpening.has(message.action) && message.action !== "disconnect" && !(message.action === "set-live" && options.live === false);
    const run = async () => {
        if (message.action === "open-saved-in-current" || message.action === "open-saved-in-new") return openSaved(options, message.action === "open-saved-in-new");
        if (openingSavedInCurrent && blockedDuringOpen) {
            return {error:"Wait for the saved tabs to finish opening."};
        }
        const guarded = (await api.storage.local.get("openHereGuard")).openHereGuard;
        if (message.action === "open-guard-state") return {pending:!!guarded, sessionChanged:!!guarded && guarded.sessionId !== await browserSessionId()};
        if (openingSavedInCurrent && blockedDuringOpen) {
            return {error:"Wait for the saved tabs to finish opening."};
        }
        if (guarded && (["snapshot", "update", "save-browser", "save-workspace", "sync-current", "update-elsewhere"].includes(message.action)
            || (message.action === "set-live" && options.live))) {
            return {error:"Review the opened tabs and choose a current sync destination first."};
        }
        if (guarded && message.action === "link-current" && !await mayReviewOpenGuard(guarded, options.windowId, options.confirmInterruptedOpen)) {
            return {error:"Review your open browser windows and confirm the destination in the window where tabs were opened."};
        }
        if (openingSavedInCurrent && blockedDuringOpen) {
            return {error:"Wait for the saved tabs to finish opening."};
        }
        if (message.action === "disconnect") {
            clearTimeout(pending);
            await Promise.allSettled([...inFlightRequests]);
        }
        const result = await snapshot(message.action, options);
        if (["open-saved-browser", "open-workspace"].includes(message.action) && result?.operationId) {
            try {
                const operationId = result.operationId;
                await api.storage.local.set({[`warpPendingOperation:${operationId}`]: {
                    operationId, action:message.action, name:typeof options.operationLabel === "string" ? options.operationLabel.slice(0, 240) : "item", startedAt:Date.now()
                }});
            } catch {
                result.persistenceWarning = "The opening result may be lost if this popup closes.";
            }
        }
        if (message.action === "operation-status" && result?.done && typeof options.operationId === "string") {
            try {
                const key = `warpPendingOperation:${options.operationId}`;
                const record = (await api.storage.local.get(key))[key];
                if (record) await api.storage.local.set({[key]:{...record, result}});
            } catch {
                result.persistenceWarning = "The opening result may be lost if this popup closes.";
            }
        }
        if (guarded && message.action === "link-current" && result?.linked) {
            await api.storage.local.set({openHereGuard:"", openHereResume:false});
            liveBlockedAfterOpen = false;
        }
        return result;
    };
    const operation = run();
    if (blockedWhileOpening.has(message.action)) inFlightMutations.add(operation);
    operation.then(sendResponse, error => sendResponse({error:String(error)})).finally(() => inFlightMutations.delete(operation));
    return true;
});
closingReady = (async () => {
    const {warpClosedWindows} = await api.storage.local.get("warpClosedWindows");
    if (warpClosedWindows?.sessionId === await browserSessionId() && Array.isArray(warpClosedWindows.ids)) {
        for (const id of warpClosedWindows.ids) if (Number.isInteger(id)) closingWindows.add(id);
    }
})().catch(() => {});
poll();
