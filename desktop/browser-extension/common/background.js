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
let lastLiveState = "";
const inFlightRequests = new Set();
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

async function secureSnapshot(token, payload) {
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
        const plaintext = bridgeEncoder.encode(JSON.stringify(await payload()));
        if (plaintext.length > bridgePlaintextLimit) return {error:"The browser request is too large. Close some tabs and try again."};
        const requestIv = bridgeHex(crypto.getRandomValues(new Uint8Array(12)));
        const encrypted = await crypto.subtle.encrypt({name:"AES-GCM", iv:bridgeUnhex(requestIv, 12), additionalData:bridgeAad("request", client, challenge.challenge), tagLength:128}, key, plaintext);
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
    const request = snapshotRequest(action, options);
    inFlightRequests.add(request);
    try { return await request; } finally { inFlightRequests.delete(request); }
}

async function snapshotRequest(action, options) {
    const settings = await api.storage.local.get(["enabled", "pairing", "profilePath", "profileName", "clientId", "liveSharing"]);
    if ((!settings.enabled && action !== "disconnect") || !settings.pairing) return {error:"Connect this browser to Window Warp first."};
    if (options.live && action === "snapshot" && !settings.liveSharing) return {error:"Live tab sharing is off."};
    const [port, token, extra] = settings.pairing.split(":");
    if (port !== bridgePort || !/^[a-f0-9]{32}$/.test(token || "") || extra !== undefined) return {error:`Use the current pairing code from Window Warp settings (port ${bridgePort}).`};
    if (!settings.clientId) {
        settings.clientId = crypto.randomUUID();
        await api.storage.local.set({clientId:settings.clientId});
    }
    try {
        const result = await secureSnapshot(token, async () => {
            const open = ["poll", "status", "disconnect", "set-live", "create-workspace", "open-workspaces", "get-saved-tabs", "get-workspace-items", "rename-saved-browser", "open-saved-browser", "open-workspace", "operation-status", "focus-result"].includes(action) ? [] : await api.windows.getAll({populate:true, windowTypes:["normal"]});
            const windows = open.filter(window => !window.incognito && !closingWindows.has(window.id)).map(window => {
                const tabs = (window.tabs || []).filter(tab => typeof tab.url === "string" && tab.url.length > 0);
                return {id:window.id, title:tabs.find(tab=>tab.active)?.title || "", x:window.left, y:window.top, width:window.width, height:window.height,
                    activeTab:Math.max(1, tabs.findIndex(tab=>tab.active)+1), tabs:tabs.map(tab=>({url:tab.url,title:tab.title || ""}))};
            }).filter(window => window.tabs.length > 0);
            const safeOptions = {...options}; delete safeOptions.token; delete safeOptions.action;
            return {action, clientId:settings.clientId, installationId:await managedInstallation(), browser:firefox ? "firefox" : "chromium", supportsFocus:true, profilePath:open.length ? settings.profilePath || "" : "", profileName:open.length ? settings.profileName || "" : "", windows, ...safeOptions};
        });
        if (["poll", "status"].includes(action) && !result.error) liveEnabled = !!result.live && !!settings.liveSharing;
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
    const result = await snapshot("snapshot", {live:true});
    const message = result.error || "";
    if ((await api.storage.local.get("liveError")).liveError !== message) await api.storage.local.set({liveError:message});
    const state = JSON.stringify({destinations:result.destinations || {},error:message});
    if (state !== lastLiveState) {
        lastLiveState = state;
        try { if (api.runtime.sendMessage) await api.runtime.sendMessage({event:"warp-live-updated"}); } catch {}
    }
    return result;
}

async function openSavedInCurrent(options) {
    if (!Number.isInteger(options.windowId)) return {error:"Choose a browser window first."};
    let window;
    try { window = await api.windows.get(options.windowId); }
    catch { return {error:"That browser window is no longer open."}; }
    if (window.incognito || (window.type && window.type !== "normal")) return {error:"Open a non-private browser window and try again."};
    const result = await snapshot("get-saved-tabs", {savedBrowserId:options.savedBrowserId});
    if (result?.error) return result;
    let opened = 0, failed = 0;
    for (const tab of result.tabs || []) {
        try { await api.tabs.create({windowId:options.windowId, url:tab.url, active:false}); opened++; }
        catch { failed++; }
    }
    return {opened, failed};
}

function poll() {
    if (polling) { pollAgain = true; return polling; }
    polling = (async () => {
        clearTimeout(pollTimer);
        let connected = false;
        try {
            do {
                pollAgain = false;
                const settings = await api.storage.local.get(["enabled", "pairing", "liveError"]);
                connected = !!settings.enabled && !!settings.pairing;
                const alarm = await api.alarms.get("connection");
                if (connected && (!alarm || alarm.periodInMinutes !== alarmPeriod)) await api.alarms.create("connection", {periodInMinutes:alarmPeriod});
                else if (!connected && alarm) await api.alarms.clear("connection");
                if (connected) {
                    const wasLive = liveEnabled;
                    const status = await snapshot("poll");
                    if (status.requestId && status.requestId !== lastRequest) {
                        const result = await snapshot("snapshot", {requestId:status.requestId});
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
    if (!liveEnabled) return;
    clearTimeout(pending);
    pending = setTimeout(async () => {
        const status = await snapshot("poll");
        if (!status.error && liveEnabled) await sendLiveSnapshot();
    }, 500);
}
for (const event of [api.tabs.onCreated, api.tabs.onUpdated, api.tabs.onActivated, api.tabs.onMoved, api.tabs.onAttached, api.tabs.onDetached, api.windows.onCreated, api.windows.onFocusChanged].filter(Boolean)) event.addListener(schedule);
api.tabs.onRemoved.addListener((_tabId, info) => { if (info?.isWindowClosing) closingWindows.add(info.windowId); schedule(); });
api.windows.onRemoved.addListener(windowId => { closingWindows.delete(windowId); schedule(); });
api.runtime.onStartup.addListener(poll);
api.runtime.onInstalled.addListener(poll);
api.storage.onChanged.addListener(changes => { if (changes.liveSharing?.newValue === false || changes.enabled?.newValue === false) lastLiveState=""; if (changes.enabled || changes.pairing || changes.liveSharing) poll(); });
api.alarms.onAlarm.addListener(alarm => { if (alarm.name === "connection") return poll(); });
api.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (!["status", "snapshot", "update", "disconnect", "set-live", "save-browser", "save-workspace", "sync-current", "suggest-sync", "update-elsewhere", "link-current", "get-saved-tabs", "get-workspace-items", "open-saved-in-current", "rename-saved-browser", "open-saved-browser", "open-workspace", "operation-status", "create-workspace", "open-workspaces"].includes(message?.action)) return false;
    const options = message.action === "snapshot" ? {explicit:true} : (message.options || {});
    const run = async () => {
        if (message.action === "open-saved-in-current") return openSavedInCurrent(options);
        if (message.action === "disconnect") {
            clearTimeout(pending);
            await Promise.allSettled([...inFlightRequests]);
        }
        return snapshot(message.action, options);
    };
    run().then(sendResponse, error => sendResponse({error:String(error)}));
    return true;
});
poll();
