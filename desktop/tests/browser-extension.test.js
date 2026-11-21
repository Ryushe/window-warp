import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import {webcrypto, createCipheriv, createDecipheriv, randomBytes} from "node:crypto";
import {parseHTML} from "linkedom";

const source = fs.readFileSync(new URL("../browser-extension/common/background.js", import.meta.url), "utf8");
const tick = () => new Promise(resolve => setImmediate(resolve));
const captureCandidate = {id:"native-42",pid:123,revision:"native-rev",title:"PRIVATE WINDOW TITLE",appId:"firefox",path:"/usr/bin/firefox",rect:{x:120,y:30,width:900,height:700},monitor:1,monitorName:"Main display"};
function event() { return {listeners:[],addListener(fn){this.listeners.push(fn);}}; }
async function fixture(firefox = false, {installType = "development", version = "0.1.1", marker = "fixture-installation", initialData = {}, sessionData = null, uuidValue = "fixture", onSet = null, onGet = null, waitForPoll = true} = {}) {
    const data = {enabled:true,pairing:"43871:0123456789abcdef0123456789abcdef",profilePath:"/profiles/work",profileName:"Work",clientId:"fixture",...initialData};
    const calls = [], wireCalls = [], activated = [], timers = new Map(); let nextTimer = 0, windowReads = 0, allWindowReads = 0, targetedWindowReads = 0, reloads = 0, alarm = null, pollBlock = null, liveBlock = null, manualBlock = null, challengeBlock = null;
    const server = {live:false,requestId:"", behavior:"normal", key:"0123456789abcdef0123456789abcdef"};
    const challenges = new Map();
    const aad = (direction, client, challenge, iv = "") => Buffer.from(`window-warp/bridge/v1/${direction}/${client}/${challenge}${iv ? `/${iv}` : ""}`);
    const encrypt = (plain, iv, associated) => {
        const cipher=createCipheriv("aes-128-gcm",Buffer.from(server.key,"hex"),Buffer.from(iv,"hex"));
        cipher.setAAD(associated); return Buffer.concat([cipher.update(plain),cipher.final(),cipher.getAuthTag()]).toString("base64");
    };
    const decrypt = (encoded, iv, associated) => {
        const bytes=Buffer.from(encoded,"base64"), decipher=createDecipheriv("aes-128-gcm",Buffer.from(server.key,"hex"),Buffer.from(iv,"hex"));
        decipher.setAAD(associated); decipher.setAuthTag(bytes.subarray(-16)); return Buffer.concat([decipher.update(bytes.subarray(0,-16)),decipher.final()]);
    };
    const respond = value => new Response(JSON.stringify(value),{headers:{"Content-Type":"application/json"}});
    const api = {
        storage:{local:{async get(keys){if(onGet) await onGet(keys);return {...data};},async set(values){if(onSet) await onSet(values);Object.assign(data,values);}},onChanged:event()},
        windows:{async getAll(options={}){if(options.populate) { windowReads++; allWindowReads++; } const windows=[
            {id:7,incognito:false,left:10,top:20,width:800,height:600,tabs:[{id:71,active:true,url:"https://one.test/",title:"One"},{id:72,active:false,url:"https://two.test/",title:"Two"}]},
            {id:8,incognito:true,tabs:[{id:81,active:true,url:"https://private.test/",title:"Private"}]}
        ]; return options.populate ? windows : windows.map(({tabs,...window})=>window);},async get(id,options={}){if(options.populate) { windowReads++; targetedWindowReads++; } if(id!==7) throw new Error("Missing window"); const window={id:7,incognito:false,left:10,top:20,width:800,height:600,tabs:[{id:71,active:true,url:"https://one.test/",title:"One"},{id:72,active:false,url:"https://two.test/",title:"Two"}]}; if(options.populate)return window; const {tabs,...rest}=window;return rest;},onRemoved:event(),onFocusChanged:event()},
        tabs:{async update(id,options){activated.push({id,options});},onCreated:event(),onRemoved:event(),onUpdated:event(),onActivated:event()},
        runtime:{getURL:part=>(firefox ? "moz-extension://fixture/" : "chrome-extension://fixture/") + part,getManifest:()=>({version}),reload:()=>{reloads++;},onStartup:event(),onInstalled:event(),onMessage:event()},
        management:{async getSelf(){return {installType};}},
        alarms:{async create(name,options){alarm={name,...options};},async get(){return alarm;},async clear(){alarm=null;return true;},onAlarm:event()}
    };
    if (sessionData) api.storage.session={async get(){return {...sessionData};},async set(values){Object.assign(sessionData,values);}};
    const globals = {crypto:{randomUUID:()=>uuidValue,getRandomValues:webcrypto.getRandomValues.bind(webcrypto),subtle:webcrypto.subtle},TextEncoder,TextDecoder,AbortController,btoa,atob,setTimeout:fn=>{const id=++nextTimer;timers.set(id,fn);return id;},clearTimeout:id=>timers.delete(id),fetch:async (url,options)=>{
        if (url.endsWith("/warp-managed.json")) { if (!marker) throw new Error("No managed marker"); return {async json(){return {id:marker};}}; }
        const body=JSON.parse(options.body); wireCalls.push({url,body,redirect:options.redirect});
        if (body.action === "challenge") {
            if (challengeBlock && --challengeBlock.remaining === 0) { challengeBlock.waiting=true; await challengeBlock.promise; }
            if (server.behavior === "network") throw new Error("unavailable");
            if (server.behavior === "legacy") return respond({error:"Invalid browser request."});
            if (server.behavior === "stale") return respond(server.previousChallenge);
            const challenge=randomBytes(16).toString("hex"),iv=randomBytes(12).toString("hex");
            challenges.set(challenge,body.nonce);
            const result={challenge,iv,proof:encrypt(Buffer.from("window-warp-bridge-proof-v1"),iv,aad("proof",body.nonce,challenge))};
            server.previousChallenge=result;
            if (server.behavior === "tamper") result.proof=Buffer.alloc(45).toString("base64");
            return respond(result);
        }
        if (body.action !== "secure") throw new Error("Plaintext bridge request");
        if (server.behavior === "swap") return respond({error:"listener replaced"});
        if (server.behavior === "replay-response") return respond(server.previousResponse);
        const client=challenges.get(body.challenge); challenges.delete(body.challenge);
        const request=JSON.parse(decrypt(body.ciphertext,body.iv,aad("request",client,body.challenge)).toString("utf8"));
        calls.push({url,body:request});
        if (request.action === "poll" && pollBlock) await pollBlock.promise;
        if (request.action === "snapshot" && request.live && liveBlock) await liveBlock.promise;
        if (request.action === "sync-current" && manualBlock) await manualBlock.promise;
        if (request.action === "set-live" && server.updateSessionKnown) { server.sessionKnown=true; server.live=request.live; }
        const {behavior,key,previousChallenge,previousResponse,...fields}=server;
        const iv=randomBytes(12).toString("hex"), response={...fields,updated:1};
        if (request.action === "link-current") {
            response.linked = !server.linkError;
            if (server.linkError) response.error = server.linkError;
        }
        const ciphertext=encrypt(Buffer.from(JSON.stringify(response)),iv,aad("response",client,body.challenge,body.iv));
        const result={iv,ciphertext}; server.previousResponse=result;
        return respond(result);
    }};
    globals[firefox ? "browser" : "chrome"] = api;
    const context=vm.createContext(globals);
    vm.runInContext(source, context);
    const initialPoll=vm.runInContext("polling", context);
    if (waitForPoll) await initialPoll;
    const send = (action,options) => new Promise(resolve => api.runtime.onMessage.listeners[0]({action,options},null,resolve));
    const runTimer = async () => {const [id,fn]=timers.entries().next().value; timers.delete(id); await fn(); await tick();};
    return {api,data,calls,wireCalls,activated,server,send,runTimer,waitInitialPoll:()=>initialPoll,clearTimers(){timers.clear();},blockPoll(){let release;const promise=new Promise(resolve=>{release=resolve;});pollBlock={promise,release};},releasePoll(){const blocked=pollBlock;pollBlock=null;blocked.release();},blockLive(){let release;const promise=new Promise(resolve=>{release=resolve;});liveBlock={promise,release};},releaseLive(){const blocked=liveBlock;liveBlock=null;blocked.release();},blockManual(){let release;const promise=new Promise(resolve=>{release=resolve;});manualBlock={promise,release};},releaseManual(){const blocked=manualBlock;manualBlock=null;blocked.release();},blockChallenge(remaining){let release;const promise=new Promise(resolve=>{release=resolve;});challengeBlock={promise,release,remaining,waiting:false};},releaseChallenge(){const blocked=challengeBlock;challengeBlock=null;blocked.release();},get challengeWaiting(){return !!challengeBlock?.waiting;},get alarm(){return alarm;},get windowReads(){return windowReads;},get allWindowReads(){return allWindowReads;},get targetedWindowReads(){return targetedWindowReads;},get reloads(){return reloads;}};
}
for (const firefox of [false,true]) {
    test(`${firefox ? "Firefox" : "Chromium"} selects only the requested matching browser tab`, async () => {
        const e=await fixture(firefox);
        e.server.focusCommands=[{id:"focus-one",windowId:7,tabIndex:1,expectedUrls:["https://one.test/","https://two.test/"]}];
        await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
        assert.equal(e.activated.length,1);
        assert.equal(e.activated[0].id,72);
        assert.equal(e.activated[0].options.active,true);
        assert.equal(e.calls.find(call=>call.body.action==='focus-result').body.name,'ok');
        assert.equal(e.calls.find(call=>call.body.action==='poll').body.supportsFocus,true);
        assert.equal(e.windowReads,1,"acknowledging focus does not capture the tabs again");
        e.server.focusCommands=[{id:"focus-stale",windowId:7,tabIndex:1,expectedUrls:["https://changed.test/","https://two.test/"]},{id:"focus-private",windowId:8,tabIndex:0,expectedUrls:["https://private.test/"]}];
        await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
        assert.equal(e.activated.length,1,"changed and private windows must not be changed");
        assert.deepEqual(e.calls.filter(call=>call.body.action==='focus-result').slice(-2).map(call=>call.body.name),['failed','failed']);
    });
}
test("the extension only contacts the fixed bridge port", async () => {
    const e=await fixture();
    assert.ok(e.calls.every(call=>call.url==="http://127.0.0.1:43871/bridge"));
    const calls=e.calls.length, reads=e.windowReads;
    for (const pairing of ["43210:0123456789abcdef0123456789abcdef", "43871:0123456789abcdef0123456789abcdef:extra"]) {
        e.data.pairing=pairing;
        assert.match((await e.send("snapshot")).error,/current pairing code.*43871/);
    }
    assert.equal(e.calls.length,calls,"an old or malformed code cannot send requests elsewhere");
    assert.equal(e.windowReads,reads,"an invalid code is rejected before reading tabs");
});
test("WebCrypto AES-GCM matches the NIST zero-key known-answer vector", async () => {
    const key=await webcrypto.subtle.importKey("raw",new Uint8Array(16),"AES-GCM",false,["encrypt"]);
    const encrypted=await webcrypto.subtle.encrypt({name:"AES-GCM",iv:new Uint8Array(12)},key,new Uint8Array(16));
    assert.equal(Buffer.from(encrypted).toString("hex"),"0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf");
});
test("an authenticated response near the bridge size limit decodes without recursive regex", async () => {
    const e=await fixture();
    e.server.payload="x".repeat(4 * 1024 * 1024 - 256);
    const result=await e.send("status");
    assert.equal(result.payload?.length,e.server.payload.length);
});
for (const firefox of [false,true]) {
    test(`${firefox ? "Firefox" : "Chromium"} withholds pairing and tabs until a fresh desktop proof and encrypts the exchange`, async () => {
        const e=await fixture(firefox);
        const secret=e.data.pairing.split(":")[1];
        const oldProof={...e.server.previousChallenge};
        for (const behavior of ["legacy", "tamper", "stale", "network"]) {
            e.server.behavior=behavior;
            if (behavior === "stale") e.server.previousChallenge=oldProof;
            const wire=e.wireCalls.length, reads=e.windowReads, handled=e.calls.length;
            const result=await e.send("snapshot");
            assert.match(result.error,/verify|securely/i);
            assert.equal(e.windowReads,reads,`${behavior}: do not even read tabs before verification`);
            assert.equal(e.calls.length,handled,`${behavior}: do not send an authenticated request`);
            assert.deepEqual(e.wireCalls.slice(wire).map(call=>call.body.action),["challenge"]);
        }
        e.server.behavior="normal";
        e.data.pairing=`43871:${"f".repeat(32)}`;
        const reads=e.windowReads;
        assert.match((await e.send("snapshot")).error,/verify/i);
        assert.equal(e.windowReads,reads,"wrong pairing key cannot read/send tabs");
        e.data.pairing=`43871:${secret}`;
        e.server.behavior="swap";
        assert.match((await e.send("snapshot")).error,/verify/i);
        const swapped=e.wireCalls.at(-1);
        assert.equal(swapped.body.action,"secure");
        assert.doesNotMatch(JSON.stringify(swapped.body),/0123456789abcdef|one\.test|two\.test|fixture-installation/);
        const nonce=e.wireCalls.at(-2).body.nonce, envelope=swapped.body;
        const ciphertext=Buffer.from(envelope.ciphertext,"base64");
        const attacker=createDecipheriv("aes-128-gcm",Buffer.alloc(16,0xff),Buffer.from(envelope.iv,"hex"));
        attacker.setAAD(Buffer.from(`window-warp/bridge/v1/request/${nonce}/${envelope.challenge}`));
        attacker.setAuthTag(ciphertext.subarray(-16));
        assert.throws(()=>{attacker.update(ciphertext.subarray(0,-16));attacker.final();},"a listener swap cannot decrypt captured tabs");
        assert.ok(e.wireCalls.every(call=>call.redirect === "error"));
        e.server.behavior="normal";
        const result=await e.send("snapshot");
        assert.equal(result.updated,1,"valid desktop exchange remains functional");
        assert.equal(e.calls.at(-1).body.windows[0].tabs[0].url,"https://one.test/");
        e.server.behavior="replay-response";
        assert.match((await e.send("snapshot")).error,/verify/i,"a response from another challenge cannot be replayed");
        assert.ok(e.wireCalls.every(call=>!JSON.stringify(call.body).includes(secret)),"the pairing secret never appears on the wire");
        const nonces=e.wireCalls.filter(call=>call.body.action === "challenge").map(call=>call.body.nonce);
        assert.equal(new Set(nonces).size,nonces.length,"every challenge uses a fresh nonce");
    });
}
test("Firefox alarm wakes an idle extension for an on-demand tab request", async () => {
    const e=await fixture(true);
    assert.equal(e.alarm.periodInMinutes,0.1);
    e.clearTimers(); // A suspended event page loses ordinary timers.
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    assert.equal(e.windowReads,0,"the wake-up alone does not share tabs");
    e.server.requestId="requested-after-idle";
    e.clearTimers();
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    assert.equal(e.windowReads,1);
    assert.equal(e.calls.filter(call=>call.body.action==='snapshot').at(-1).body.requestId,"requested-after-idle");
    e.data.enabled=false;
    e.api.storage.onChanged.listeners[0]({enabled:{newValue:false}});
    await tick();
    assert.equal(e.alarm,null,"disconnecting stops periodic wake-ups");
});
test("a targeted shortcut request reads only its linked browser window", async () => {
    const e=await fixture(true);
    e.server.requestId="targeted"; e.server.requestWindowId=7;
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    const poll=e.calls.filter(call=>call.body.action==="poll").at(-1).body;
    const captured=e.calls.filter(call=>call.body.action==="snapshot").at(-1).body;
    assert.equal(poll.supportsTargetedSnapshot,true);
    assert.equal(e.allWindowReads,0);
    assert.equal(e.targetedWindowReads,1);
    assert.deepEqual(captured.windows.map(window=>window.id),[7]);
    assert.equal(captured.windowId,7);
});
test("a guarded browser reports review needed without reading its tabs", async () => {
    const e=await fixture(true,{initialData:{openHereGuard:{id:"guard",sessionId:"old",windowId:7}}});
    e.server.requestId="guarded"; e.server.requestWindowId=7;
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    const captured=e.calls.filter(call=>call.body.action==="snapshot").at(-1).body;
    assert.equal(captured.openGuard,true);
    assert.deepEqual(captured.windows,[]);
    assert.equal(e.windowReads,0);
});
test("an alarm waits for an already-running poll before the event page can sleep", async () => {
    const e=await fixture(true);
    e.blockPoll();
    const first=e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    await tick();
    let completed=false;
    const second=e.api.alarms.onAlarm.listeners[0]({name:"connection"}).then(()=>{completed=true;});
    await tick();
    assert.equal(completed,false);
    e.releasePoll();
    await Promise.all([first,second]);
    assert.equal(completed,true);
});

test("disconnect waits for older requests so they cannot reconnect the browser", async () => {
    const e=await fixture();
    e.blockPoll();
    const poll=e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    await tick();
    e.data.enabled=false; e.data.liveSharing=false;
    let completed=false;
    const disconnect=e.send("disconnect").then(result=>{completed=true;return result;});
    await tick();
    assert.equal(completed,false);
    assert.equal(e.calls.some(call=>call.body.action==="disconnect"),false);
    e.releasePoll();
    await Promise.all([poll,disconnect]);
    assert.equal(e.calls.at(-1).body.action,"disconnect");
});
for (const firefox of [false,true]) {
    test(`${firefox ? "Firefox" : "Chromium"} shares no tab data until requested and excludes private windows`, async () => {
        const e=await fixture(firefox);
        assert.equal(e.windowReads,0);
        assert.equal(e.calls[0].body.action,"poll");
        assert.equal(e.calls[0].body.windows.length,0,"ordinary polls do not enumerate browser windows");
        assert.equal(e.calls[0].body.installationId,"fixture-installation");
        assert.equal(e.calls[0].body.profilePath,"");
        e.api.tabs.onUpdated.listeners[0](); await tick();
        assert.equal(e.windowReads,0);
        e.server.requestId="capture-1";
        await e.runTimer();
        const capture=e.calls.find(call=>call.body.action==="snapshot");
        assert.equal(capture.body.requestId,"capture-1");
        assert.equal(capture.body.browser,firefox ? "firefox" : "chromium");
        assert.equal(capture.body.windows.length,1);
        assert.deepEqual(capture.body.windows[0].tabs.map(tab=>tab.url),["https://one.test/","https://two.test/"]);
        assert.equal(capture.body.windows[0].id,7);
        assert.equal(capture.body.windows[0].activeTab,1);
        await e.runTimer();
        assert.equal(e.calls.filter(call=>call.body.action==="snapshot").length,1,"one capture request produces one snapshot");
        e.data.enabled=false;
        assert.match((await e.send("update")).error,/Connect/);
    });
}
test("live sharing requires this browser's opt-in and stops before reading tabs", async () => {
    const e=await fixture();
    e.server.live=true; await e.runTimer();
    assert.equal(e.windowReads,0,"another browser's server setting cannot start sharing here");
    e.data.liveSharing=true; await e.runTimer();
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot").length,1);
    e.data.liveSharing=false;
    e.api.tabs.onUpdated.listeners[0]();
    const reads=e.windowReads;
    // The status poll timer may run before the debounced tab event.
    await e.runTimer(); await e.runTimer();
    assert.equal(e.windowReads,reads);
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot").length,1);
});
test("turning live off during authentication prevents reading and sending tabs", async () => {
    const e=await fixture(true); e.server.live=true; e.data.liveSharing=true;
    await e.send("status"); e.clearTimers(); e.blockChallenge(2);
    const reads=e.windowReads, snapshots=e.calls.filter(call=>call.body.action==="snapshot").length;
    e.api.tabs.onCreated.listeners[0](); const sending=e.runTimer();
    for(let i=0;i<100 && !e.challengeWaiting;i++) await tick();
    assert.equal(e.challengeWaiting,true);
    e.data.liveSharing=false; e.data.liveUserDisabled=true;
    e.api.storage.onChanged.listeners[0]({liveSharing:{newValue:false}});
    e.releaseChallenge(); await sending;
    assert.equal(e.windowReads,reads);
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot").length,snapshots);
});

test("live sharing sends changed tabs and excludes a window while it is closing", async () => {
    const e=await fixture();
    e.server.live=true; e.data.liveSharing=true;
    await e.runTimer();
    e.clearTimers();
    e.api.tabs.onCreated.listeners[0]();
    await e.runTimer();
    let snapshots=e.calls.filter(call=>call.body.action==="snapshot");
    assert.equal(snapshots.length,2,"a tab change triggers a fresh live snapshot");
    assert.equal(snapshots.at(-1).body.windows[0].id,7);
    e.clearTimers();
    e.api.tabs.onRemoved.listeners[0](42,{windowId:7,isWindowClosing:true});
    await e.runTimer();
    snapshots=e.calls.filter(call=>call.body.action==="snapshot");
    assert.equal(snapshots.length,3);
    assert.deepEqual(snapshots.at(-1).body.windows,[],"partial shutdown tabs never replace the saved session");
});

test("the open popup is notified when the live destination changes", async () => {
    const e=await fixture(), events=[];
    e.api.runtime.sendMessage=async message=>{events.push(message);};
    e.server.live=true; e.server.destinations={7:"Research"}; e.data.liveSharing=true;
    await e.runTimer();
    assert.equal(events.length,1);
    e.clearTimers(); e.api.tabs.onUpdated.listeners[0](); await e.runTimer();
    assert.equal(events.length,1,"ordinary tab changes do not continually rebuild the popup");
    e.server.destinations={7:"Work"};
    e.clearTimers(); e.api.tabs.onUpdated.listeners[0](); await e.runTimer();
    assert.equal(events.length,2);
    assert.equal(events.at(-1).event,"warp-live-updated");
});

test("changing the live switch sends no browser tabs", async () => {
    const e=await fixture();
    const before=e.windowReads;
    await e.send("set-live",{live:true});
    assert.equal(e.windowReads,before);
    const call=e.calls.find(call=>call.body.action==='set-live');
    assert.equal(call.body.live,true);
    assert.deepEqual(call.body.windows,[]);
});

test("opening Workspaces sends no browser tabs", async () => {
    const e=await fixture();
    const before=e.windowReads;
    await e.send("open-workspaces");
    assert.equal(e.windowReads,before);
    const call=e.calls.find(call=>call.body.action==='open-workspaces');
    assert.deepEqual(call.body.windows,[]);
});

test("editing or deleting saved items does not read open browser tabs", async () => {
    const e=await fixture(true), before=e.windowReads;
    for (const action of ["edit-saved-browser", "edit-workspace", "delete-saved-browser", "delete-workspace"]) {
        await e.send(action,{savedBrowserId:"saved",workspaceId:"workspace",expectedRevision:"reviewed"});
        assert.deepEqual(e.calls.findLast(call=>call.body.action===action).body.windows,[]);
    }
    assert.equal(e.windowReads,before);
});
for (const firefox of [false, true]) {
    test(`${firefox ? "Firefox" : "Chromium"} opens saved tabs and links the current window`, async () => {
        const e=await fixture(firefox), created=[];
        e.server.tabs=[{url:"https://one.test/"},{url:"https://bad.test/"},{url:"https://two.test/"}];
        e.server.itemRevision="item-revision";
        e.api.windows.get=async id=>({id,type:"normal",incognito:false});
        e.api.tabs.create=async options=>{ if(options.url.includes("bad")) throw Error("blocked"); created.push(options); };
        const before=e.windowReads;
        const result=await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
        assert.equal(result.opened,2); assert.equal(result.failed,1); assert.equal(result.linked,true);
        assert.match(result.warning,/1 tab could not open/);
        assert.equal(e.windowReads,before,"linking does not read the user's open tabs");
        const link=e.calls.find(call=>call.body.action==="link-current");
        assert.equal(link.body.expectedRevision,"item-revision");
        assert.equal(link.body.windowId,7);
        assert.deepEqual(link.body.windows[0].tabs,[]);
        assert.deepEqual(created.map(item=>({windowId:item.windowId,active:item.active})),[{windowId:7,active:false},{windowId:7,active:false}]);
        e.api.windows.get=async id=>({id,type:"normal",incognito:true});
        assert.match((await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7})).error,/non-private/);
        assert.equal(created.length,2);
    });
}
test("status identifies a window without sending its titles or tabs", async () => {
    const e=await fixture(true);
    e.api.windows.get=async (id,options)=>{
        assert.equal(options.populate,false);
        return {id,type:"normal",incognito:false,left:10,top:20,width:800,height:600,title:"Private title",tabs:[{url:"https://private.test/"}]};
    };
    const before=e.windowReads;
    await e.send("status",{windowId:7});
    const request=e.calls.findLast(call=>call.body.action==="status").body;
    assert.equal(e.windowReads,before);
    assert.deepEqual(request.windows,[{id:7,title:"",x:10,y:20,width:800,height:600,activeTab:0,tabs:[]}]);
    assert.doesNotMatch(JSON.stringify(request),/Private title|private\.test/);
});
for (const firefox of [false,true]) {
    test(`${firefox ? "Firefox" : "Chromium"} candidate discovery sends only the selected window metadata`, async () => {
        const e=await fixture(firefox), reads=[];
        e.server.candidates=[captureCandidate];
        e.api.windows.getAll=async()=>{throw new Error("Other windows must not be enumerated");};
        e.api.windows.get=async (id,options)=>{
            reads.push({id,populate:options.populate});
            return {id,type:"normal",incognito:false,left:10,top:20,width:800,height:600,title:"Private title",tabs:[{url:"https://private.test/"}]};
        };
        const result=await e.send("capture-candidates",{windowId:7});
        const request=e.calls.findLast(call=>call.body.action==="capture-candidates").body;
        assert.deepEqual(reads,[{id:7,populate:false}]);
        assert.deepEqual(request.windows,[{id:7,title:"",x:10,y:20,width:800,height:600,activeTab:0,tabs:[]}]);
        assert.doesNotMatch(JSON.stringify(request),/Private title|private\.test/);
        assert.equal(request.windowId,7);
        assert.deepEqual(JSON.parse(JSON.stringify(result.candidates)),[captureCandidate]);
    });
    for (const action of ["save-browser","save-workspace"]) {
        test(`${firefox ? "Firefox" : "Chromium"} ${action} reads and sends only the chosen browser window`, async () => {
            const e=await fixture(firefox), reads=[];
            e.api.windows.getAll=async()=>{throw new Error("Other windows must not be enumerated");};
            e.api.windows.get=async (id,options)=>{
                reads.push({id,populate:options.populate});
                if (id!==9) throw new Error("Wrong browser window");
                return {id:9,type:"normal",incognito:false,left:1,top:2,width:700,height:500,tabs:[{id:91,active:true,url:"https://selected.test/",title:"Selected"}]};
            };
            const nativeWindow={id:"native-42",pid:123,revision:"native-rev"};
            await e.send(action,{name:"Selected tabs",windowId:9,makeCurrent:true,nativeWindow});
            const request=e.calls.findLast(call=>call.body.action===action).body;
            assert.deepEqual(reads,[{id:9,populate:true}]);
            assert.deepEqual(request.windows,[{id:9,title:"Selected",x:1,y:2,width:700,height:500,activeTab:1,tabs:[{url:"https://selected.test/",title:"Selected"}]}]);
            assert.deepEqual(request.nativeWindow,nativeWindow);
            assert.equal(request.windowId,9);
        });
    }
}
for (const firefox of [false,true]) {
    test(`${firefox ? "Firefox" : "Chromium"} persists opening and completion before replying without forwarding the label`, async () => {
        const e=await fixture(firefox);
        e.server.operationId="open-123";
        const started=await e.send("open-workspace",{workspaceId:"focus",operationLabel:"Focus"});
        const request=e.calls.findLast(call=>call.body.action==="open-workspace").body;
        assert.equal(request.workspaceId,"focus");
        assert.equal(Object.hasOwn(request,"operationLabel"),false);
        assert.equal(started.operationId,"open-123");
        const key="warpPendingOperation:open-123";
        assert.equal(e.data[key].name,"Focus");
        assert.equal(e.data[key].action,"open-workspace");
        e.server.done=true; e.server.failed=1;
        const result=await e.send("operation-status",{operationId:"open-123"});
        assert.equal(result.done,true);
        assert.equal(e.data[key].result.failed,1);
        e.server.error="A window failed to start.";
        await e.send("operation-status",{operationId:"open-123"});
        assert.equal(e.data[key].result.error,"A window failed to start.");
    });
}
test("opening persistence failure is reported without hiding the started operation", async () => {
    const e=await fixture(false,{onSet:values=>{if(Object.keys(values).some(key=>key.startsWith("warpPendingOperation:"))) throw new Error("Storage unavailable");}});
    e.server.operationId="open-456";
    const started=await e.send("open-saved-browser",{savedBrowserId:"saved",operationLabel:"Reading"});
    assert.equal(started.operationId,"open-456");
    assert.match(started.persistenceWarning,/may be lost/i);
    e.data["warpPendingOperation:open-456"]={operationId:"open-456",name:"Reading",action:"open-saved-browser"};
    e.server.done=true;
    const completed=await e.send("operation-status",{operationId:"open-456"});
    assert.equal(completed.done,true);
    assert.match(completed.persistenceWarning,/may be lost/i);
    assert.equal(e.data["warpPendingOperation:open-456"].result,undefined);
});
test("window bindings use the browser session and are forgotten on close", async () => {
    const sessionData={};
    const first=await fixture(true,{sessionData,uuidValue:"session-one"});
    const reloaded=await fixture(true,{sessionData,uuidValue:"different-background"});
    const nextSession=await fixture(true,{sessionData:{},uuidValue:"session-two"});
    assert.equal(first.calls[0].body.sessionId,"session-one");
    assert.equal(reloaded.calls[0].body.sessionId,"session-one");
    assert.equal(nextSession.calls[0].body.sessionId,"session-two");
    first.api.windows.onRemoved.listeners[0](7);
    for(let i=0;i<20 && !first.calls.some(call=>call.body.action==="forget-window");i++) await tick();
    const request=first.calls.find(call=>call.body.action==="forget-window").body;
    assert.equal(request.windowId,7); assert.equal(request.sessionId,"session-one");
    assert.deepEqual(request.windows,[]);
});
test("a new browser session restores opted-in live sharing only when the desktop retained that preference", async () => {
    const e=await fixture(true); e.data.liveSharing=true;
    e.server.sessionKnown=false; e.server.previousClientKnown=true; e.server.updateSessionKnown=true;
    await e.runTimer();
    assert.ok(e.calls.some(call=>call.body.action==="set-live" && call.body.live===true));
    const disabled=await fixture(true); disabled.data.liveSharing=true;
    disabled.server.sessionKnown=false; disabled.server.previousClientKnown=false; disabled.server.updateSessionKnown=true;
    await disabled.runTimer();
    assert.equal(disabled.calls.some(call=>call.body.action==="set-live" && call.body.live===true),false);
});
test("a pending poll cannot restore live sharing after the user turns it off", async () => {
    const e=await fixture(true); e.data.liveSharing=true; e.server.sessionKnown=false; e.server.previousClientKnown=true; e.server.updateSessionKnown=true;
    e.blockPoll(); const polling=e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    for(let i=0;i<100 && !e.calls.some(call=>call.body.action==="poll" && call !== e.calls[0]);i++) await tick();
    e.data.liveSharing=false; e.data.liveUserDisabled=true;
    const off=e.send("set-live",{live:false});
    e.releasePoll(); await polling; await off;
    assert.equal(e.calls.some(call=>call.body.action==="set-live" && call.body.live),false);
});
test("poll reconciles a failed live-off request once the bridge returns", async () => {
    const e=await fixture(true); e.data.liveSharing=false; e.data.liveUserDisabled=true; e.server.live=true; e.server.updateSessionKnown=true;
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    assert.ok(e.calls.some(call=>call.body.action==="set-live" && call.body.live===false));
    assert.equal(e.server.live,false); assert.equal(e.data.liveSharing,false);
});
test("a newer live opt-in cancels an unsent reconciliation", async () => {
    const e=await fixture(true); e.data.liveSharing=false; e.data.liveUserDisabled=true; e.server.live=true; e.server.updateSessionKnown=true;
    e.blockChallenge(2);
    const polling=e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    for(let i=0;i<100 && !e.challengeWaiting;i++) await tick();
    assert.equal(e.challengeWaiting,true);
    e.data.liveUserDisabled=false;
    const enabling=e.send("set-live",{live:true});
    e.releaseChallenge(); await polling; await enabling;
    assert.deepEqual(e.calls.filter(call=>call.body.action==="set-live").map(call=>call.body.live),[true]);
    assert.equal(e.server.live,true);
});
test("concurrent first requests share one client identity", async () => {
    let release, writes=0;
    const blocked=new Promise(resolve=>{release=resolve;});
    const e=await fixture(true,{initialData:{clientId:""},uuidValue:"new-client",waitForPoll:false,
        onSet:async values=>{if (values.clientId) {writes++; await blocked;}}});
    const second=e.send("status");
    for(let i=0;i<20 && !writes;i++) await tick();
    assert.equal(writes,1);
    release(); await e.waitInitialPoll(); await second;
    assert.ok(e.calls.length >= 2);
    assert.ok(e.calls.every(call=>call.body.clientId==="new-client"));
});
test("a failed association opens tabs but blocks sync until the destination is reviewed", async () => {
    const e=await fixture(true); let opened=0;
    e.server.live=true; e.data.liveSharing=true; e.server.tabs=[{url:"https://one.test/"}];
    e.server.itemRevision="revision"; e.server.linkError="The saved tabs changed.";
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async()=>{opened++;};
    await e.send("status");
    const result=await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    assert.equal(result.opened,1); assert.equal(result.linked,false);
    assert.match(result.warning,/changed.*choose a destination/);
    assert.equal(opened,1); assert.equal(e.data.liveSharing,false); assert.ok(e.data.openHereGuard);
    assert.ok(e.calls.some(call=>call.body.action==="set-live" && call.body.live===false));
    assert.match((await e.send("sync-current",{windowId:7})).error,/choose a current sync destination/);
    e.server.linkError="";
    assert.equal((await e.send("link-current",{windowId:7,savedBrowserId:"saved",expectedRevision:"revision",confirmInterruptedOpen:true})).linked,true);
    assert.equal(e.data.openHereGuard,"");
});
test("an entirely failed open preserves the old destination", async () => {
    const e=await fixture(true);
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://bad.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async()=>{throw Error("blocked");};
    await e.send("status");
    const result=await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    assert.equal(result.opened,0); assert.equal(result.linked,false);
    assert.equal(e.calls.some(call=>call.body.action==="link-current"),false);
    assert.equal(e.data.openHereGuard,""); assert.equal(e.data.liveSharing,true);
});
test("a partial open pauses live updates before incomplete tabs can replace saved tabs", async () => {
    const e=await fixture(true);
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://one.test/"},{url:"https://bad.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async options=>{e.api.tabs.onCreated.listeners[0]();if(options.url.includes("bad")) throw Error("blocked");};
    await e.send("status"); e.clearTimers();
    const result=await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    assert.equal(result.opened,1); assert.equal(result.failed,1); assert.equal(e.data.liveSharing,false);
    assert.match(result.warning,/choose a destination/); assert.ok(e.data.openHereGuard);
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot" && call.body.live).length,0);
});
test("new windows get independent browser-owned destinations", async () => {
    const e=await fixture(true); let nextWindow=8, nextTab=100;
    e.server.tabs=[{url:"https://one.test/"},{url:"https://two.test/"}];
    e.server.itemRevision="revision"; e.server.activeTab=2;
    e.api.windows.create=async options=>({id:++nextWindow,tabs:[{id:++nextTab,url:options.url}]});
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async options=>({id:++nextTab,url:options.url});
    e.api.tabs.get=async id=>({id,status:"complete",url:id % 2 ? "https://one.test/" : "https://two.test/"});
    const first=await e.send("open-saved-in-new",{savedBrowserId:"first"});
    const second=await e.send("open-saved-in-new",{savedBrowserId:"second"});
    assert.equal(first.linked,true); assert.equal(second.linked,true);
    assert.deepEqual(e.calls.filter(call=>call.body.action==="link-current").map(call=>[call.body.savedBrowserId,call.body.windowId]),[["first",9],["second",10]]);
    assert.deepEqual(e.activated.map(call=>call.id),[102,104]);
    assert.equal(e.data.openHereGuard,"");
});
test("a rejected first URL does not prevent later tabs opening in a new window", async () => {
    const e=await fixture(true); const attempts=[];
    e.server.tabs=[{url:"https://bad.test/"},{url:"https://good.test/"}]; e.server.itemRevision="revision"; e.server.activeTab=2;
    e.api.windows.create=async options=>{attempts.push(options.url);if(options.url.includes("bad")) throw Error("blocked");return {id:9,tabs:[{id:101}]};};
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    const result=await e.send("open-saved-in-new",{savedBrowserId:"saved"});
    assert.deepEqual(attempts,["https://bad.test/","https://good.test/"]);
    assert.equal(result.opened,1); assert.equal(result.failed,1); assert.equal(result.linked,true);
    assert.ok(e.data.openHereGuard,"partial opens stay paused for review");
});
test("failure to identify a newly opened window keeps live updates paused", async () => {
    const e=await fixture(true);
    e.server.live=true; e.data.liveSharing=true; e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.create=async()=>({id:9,tabs:[]});
    const result=await e.send("open-saved-in-new",{savedBrowserId:"saved"});
    assert.match(result.error,/identify/); assert.equal(e.data.liveSharing,false); assert.ok(e.data.openHereGuard);
    assert.equal(e.calls.some(call=>call.body.action==="link-current"),false);
});
test("live updates resume only after every opened tab is ready", async () => {
    const e=await fixture(true); let nextId=0;
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://one.test/"},{url:"https://two.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async options=>({id:++nextId,url:options.url});
    e.api.tabs.get=async id=>({id,status:"complete",url:`https://${id === 1 ? "one" : "two"}.test/`});
    await e.send("status");
    const result=await e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    assert.equal(result.warning,""); assert.equal(e.data.liveSharing,true); assert.equal(e.data.openHereGuard,"");
    assert.deepEqual(e.calls.filter(call=>call.body.action==="set-live").map(call=>call.body.live),[false,true]);
});
test("an explicit live opt-out during opening cannot be undone by its guard", async () => {
    let pauseGuard=false, releaseGuard, waiting=false;
    const gate=new Promise(resolve=>{releaseGuard=resolve;});
    const e=await fixture(true,{onSet:async values=>{if(pauseGuard && values.openHereGuard && typeof values.openHereGuard === "object") {waiting=true; await gate;}}});
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision"; e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async()=>({id:1}); e.api.tabs.get=async()=>({id:1,status:"complete",url:"https://one.test/"});
    await e.send("status"); pauseGuard=true;
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<100 && !waiting;i++) await tick();
    assert.equal(waiting,true);
    e.data.liveSharing=false; e.data.liveUserDisabled=true; e.data.openHereResume=false;
    e.api.storage.onChanged.listeners[0]({liveSharing:{newValue:false}});
    releaseGuard(); const result=await opening;
    assert.equal(result.linked,true); assert.equal(e.data.liveSharing,false);
    assert.equal(e.calls.some(call=>call.body.action==="set-live" && call.body.live),false);
});
test("slow-loading tabs keep live updates paused until they finish", async () => {
    const e=await fixture(true); let reads=0;
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async()=>({id:1});
    e.api.tabs.get=async()=>({id:1,status:++reads === 1 ? "loading" : "complete",url:"https://one.test/"});
    await e.send("status"); e.clearTimers();
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<100 && !reads;i++) await tick();
    assert.equal(reads,1); assert.equal(e.data.liveSharing,false); assert.ok(e.data.openHereGuard);
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot" && call.body.live).length,0);
    await e.runTimer();
    const result=await opening;
    assert.equal(result.warning,""); assert.equal(e.data.liveSharing,true);
});
test("an interrupted open keeps live updates paused and rejects concurrent sync", async () => {
    const e=await fixture(true); let finishCreate;
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=()=>new Promise(resolve=>{finishCreate=resolve;});
    await e.send("status");
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<100 && !finishCreate;i++) await tick();
    assert.ok(finishCreate); assert.equal(e.data.liveSharing,false); assert.ok(e.data.openHereGuard);
    for (const action of ["sync-current","update-elsewhere"]) {
        assert.match((await e.send(action,{windowId:7})).error,/finish opening/);
        assert.equal(e.calls.some(call=>call.body.action===action),false);
    }
    const restarted=await fixture(true,{initialData:{...e.data}});
    restarted.server.live=true;
    await restarted.api.alarms.onAlarm.listeners[0]({name:"connection"});
    assert.equal(restarted.calls.filter(call=>call.body.action==="snapshot" && call.body.live).length,0);
    restarted.server.requestId="desktop-capture";
    await restarted.api.alarms.onAlarm.listeners[0]({name:"connection"});
    const capture=restarted.calls.find(call=>call.body.action==="snapshot" && call.body.requestId==="desktop-capture");
    assert.ok(capture); assert.equal(capture.body.windows.some(window=>window.id===7),false);
    finishCreate({id:1});
    const result=await opening;
    assert.match(result.warning,/choose a destination/);
});
test("a different window cannot clear an incomplete open's guard", async () => {
    const guard={id:"guard",sessionId:"fixture",windowId:7};
    const e=await fixture(true,{initialData:{openHereGuard:guard}});
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.windows.getAll=async()=>[{id:7,type:"normal",incognito:false},{id:9,type:"normal",incognito:false}];
    const wrong=await e.send("link-current",{windowId:9,savedBrowserId:"saved",expectedRevision:"revision",confirmInterruptedOpen:true});
    assert.match(wrong.error,/window where tabs were opened/);
    assert.equal(e.data.openHereGuard,guard);
    assert.match((await e.send("link-current",{windowId:7,savedBrowserId:"saved"})).error,/confirm/);
    assert.equal((await e.send("link-current",{windowId:7,savedBrowserId:"saved",expectedRevision:"revision",confirmInterruptedOpen:true})).linked,true);
    assert.equal(e.data.openHereGuard,"");
});
test("restoring a closed window with a new ID stays quarantined in the same session", async () => {
    const guard={id:"guard",sessionId:"fixture",windowId:7};
    const e=await fixture(true,{initialData:{openHereGuard:guard}});
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.windows.getAll=async()=>[{id:9,type:"normal",incognito:false,tabs:[{url:"https://restored.test/",active:true}]}];
    e.server.requestId="desktop-capture-after-restore";
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    const capture=e.calls.find(call=>call.body.action==="snapshot" && call.body.requestId==="desktop-capture-after-restore");
    assert.ok(capture); assert.equal(capture.body.windows.length,0);
    assert.match((await e.send("link-current",{windowId:9,savedBrowserId:"saved"})).error,/confirm/);
    assert.equal((await e.send("link-current",{windowId:9,savedBrowserId:"saved",confirmInterruptedOpen:true})).linked,true);
});
test("a browser restart quarantines remapped windows until the user confirms recovery", async () => {
    const guard={id:"guard",sessionId:"old-session",windowId:7};
    const e=await fixture(true,{initialData:{openHereGuard:guard},sessionData:{warpBrowserSession:"new-session"}});
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.windows.getAll=async()=>[
        {id:7,type:"normal",incognito:false,tabs:[{url:"https://unrelated.test/",active:true}]},
        {id:9,type:"normal",incognito:false,tabs:[{url:"https://partial.test/",active:true}]}
    ];
    assert.equal((await e.send("open-guard-state")).sessionChanged,true);
    e.server.requestId="desktop-capture-after-restart";
    await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    const capture=e.calls.find(call=>call.body.action==="snapshot" && call.body.requestId==="desktop-capture-after-restart");
    assert.ok(capture); assert.equal(capture.body.windows.length,0,"neither the recycled ID nor the remapped partial window is shared");
    assert.match((await e.send("link-current",{windowId:7,savedBrowserId:"saved"})).error,/confirm/);
    assert.equal(e.data.openHereGuard,guard);
    assert.equal((await e.send("link-current",{windowId:9,savedBrowserId:"saved",confirmInterruptedOpen:true})).linked,true);
    assert.equal(e.data.openHereGuard,"");
});
test("a new open waits for both older recovery handlers to finish clearing their guard", async () => {
    let clearCount=0, releaseClears, finishCreate;
    const clearGate=new Promise(resolve=>{releaseClears=resolve;});
    const guard={id:"old-guard",sessionId:"fixture",windowId:7};
    const e=await fixture(true,{initialData:{openHereGuard:guard},onSet:async values=>{
        if (values.openHereGuard === "" && clearCount < 2) { clearCount++; await clearGate; }
    }});
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=()=>new Promise(resolve=>{finishCreate=resolve;});
    e.api.tabs.get=async()=>({id:1,status:"complete",url:"https://one.test/"});
    e.server.itemRevision="revision"; e.server.tabs=[{url:"https://one.test/"}];
    const first=e.send("link-current",{windowId:7,savedBrowserId:"saved",confirmInterruptedOpen:true});
    const second=e.send("link-current",{windowId:7,savedBrowserId:"saved",confirmInterruptedOpen:true});
    for(let i=0;i<100 && clearCount<2;i++) await tick();
    assert.equal(clearCount,2);
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<10;i++) await tick();
    assert.equal(finishCreate,undefined); assert.equal(e.data.openHereGuard,guard);
    releaseClears(); await Promise.all([first,second]);
    for(let i=0;i<100 && !finishCreate;i++) await tick();
    assert.ok(finishCreate); assert.ok(e.data.openHereGuard); assert.notEqual(e.data.openHereGuard,guard);
    finishCreate({id:1}); assert.equal((await opening).linked,true);
});
test("opening waits for an older live snapshot and suppresses snapshots until relinked", async () => {
    const e=await fixture(true); const created=[];
    e.server.live=true; e.data.liveSharing=true; e.server.itemRevision="revision";
    e.server.tabs=[{url:"https://one.test/"},{url:"https://two.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async options=>{created.push(options.url);e.api.tabs.onCreated.listeners[0]();};
    await e.send("status"); e.clearTimers(); e.blockLive();
    e.api.tabs.onCreated.listeners[0]();
    const oldSnapshot=e.runTimer();
    for(let i=0;i<100 && !e.calls.some(call=>call.body.action==="snapshot" && call.body.live);i++) await tick();
    assert.ok(e.calls.some(call=>call.body.action==="snapshot" && call.body.live));
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<10;i++) await tick();
    assert.equal(created.length,0,"no tabs change until the earlier snapshot finishes");
    assert.equal(e.calls.some(call=>call.body.action==="link-current"),false);
    e.releaseLive(); await oldSnapshot;
    const result=await opening;
    assert.equal(result.linked,true); assert.equal(created.length,2);
    assert.equal(e.calls.filter(call=>call.body.action==="snapshot" && call.body.live).length,1);
});
test("opening waits for an earlier manual sync before changing the destination", async () => {
    const e=await fixture(true); let created=0;
    e.server.itemRevision="revision"; e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=async()=>{created++; return {id:1};};
    e.api.tabs.get=async()=>({id:1,status:"complete",url:"https://one.test/"});
    e.blockManual();
    const oldSync=e.send("sync-current",{windowId:7});
    for(let i=0;i<100 && !e.calls.some(call=>call.body.action==="sync-current");i++) await tick();
    assert.ok(e.calls.some(call=>call.body.action==="sync-current"));
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<10;i++) await tick();
    assert.equal(created,0); assert.equal(e.calls.some(call=>call.body.action==="link-current"),false);
    e.releaseManual(); await oldSync;
    assert.equal((await opening).linked,true);
});
test("an older live capture completes before relinking or a later manual sync", async () => {
    const e=await fixture(true); e.server.live=true; e.data.liveSharing=true;
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    await e.send("status"); e.clearTimers(); e.blockLive();
    e.api.tabs.onCreated.listeners[0](); const old=e.runTimer();
    for(let i=0;i<100 && !e.calls.some(call=>call.body.action==="snapshot" && call.body.live);i++) await tick();
    const link=e.send("link-current",{windowId:7,savedBrowserId:"new",expectedRevision:"revision"});
    const manual=e.send("sync-current",{windowId:7});
    for(let i=0;i<10;i++) await tick();
    assert.equal(e.calls.some(call=>call.body.action==="link-current" || call.body.action==="sync-current"),false);
    e.releaseLive(); await old; await link; await manual;
    assert.deepEqual(e.calls.filter(call=>["snapshot","link-current","sync-current"].includes(call.body.action)).map(call=>call.body.action),["snapshot","link-current","sync-current"]);
});
test("closing a window orders forget after an in-flight link and persists failed forgets", async () => {
    const e=await fixture(true); let releaseGet, waiting=false;
    const gate=new Promise(resolve=>{releaseGet=resolve;});
    e.api.windows.get=async id=>{waiting=true;await gate;return {id,type:"normal",incognito:false};};
    const linking=e.send("link-current",{windowId:7,savedBrowserId:"saved",expectedRevision:"revision"});
    for(let i=0;i<100 && !waiting;i++) await tick();
    assert.equal(waiting,true); e.api.windows.onRemoved.listeners[0](7); releaseGet();
    await linking;
    for(let i=0;i<100 && !e.calls.some(call=>call.body.action==="forget-window");i++) await tick();
    const actions=e.calls.filter(call=>["link-current","forget-window"].includes(call.body.action));
    assert.deepEqual(actions.map(call=>call.body.action),["link-current","forget-window"]);
    assert.equal(actions[0].body.windows.length,0,"a closing window cannot be linked by stale metadata");
    e.data.enabled=false; e.api.windows.onRemoved.listeners[0](9);
    for(let i=0;i<100 && !e.data.warpClosedWindows?.ids.includes(9);i++) await tick();
    assert.ok(e.data.warpClosedWindows.ids.includes(9));
    e.data.enabled=true; await e.api.alarms.onAlarm.listeners[0]({name:"connection"});
    assert.ok(e.calls.some(call=>call.body.action==="forget-window" && call.body.windowId===9));
    assert.equal(e.data.warpClosedWindows.ids.includes(9),false);
});
test("an admitted sync cannot enter after opening starts during its guard read", async () => {
    let block=false, blocked=false, releaseRead, finishCreate;
    const readGate=new Promise(resolve=>{releaseRead=resolve;});
    const e=await fixture(true,{onGet:async keys=>{if(block && !blocked && keys==="openHereGuard") {blocked=true;await readGate;}}});
    e.server.itemRevision="revision"; e.server.tabs=[{url:"https://one.test/"}];
    e.api.windows.get=async id=>({id,type:"normal",incognito:false});
    e.api.tabs.create=()=>new Promise(resolve=>{finishCreate=resolve;});
    e.api.tabs.get=async()=>({id:1,status:"complete",url:"https://one.test/"});
    block=true;
    const earlySync=e.send("sync-current",{windowId:7});
    for(let i=0;i<100 && !blocked;i++) await tick();
    assert.equal(blocked,true);
    const opening=e.send("open-saved-in-current",{savedBrowserId:"saved",windowId:7});
    for(let i=0;i<10;i++) await tick();
    assert.equal(finishCreate,undefined,"opening waits until the admitted handler has finished");
    releaseRead();
    assert.match((await earlySync).error,/finish opening/);
    assert.equal(e.calls.some(call=>call.body.action==="sync-current"),false);
    for(let i=0;i<100 && !finishCreate;i++) await tick();
    assert.ok(finishCreate);
    finishCreate({id:1});
    assert.equal((await opening).linked,true);
});
test("only a managed development extension reloads once for a newer version", async () => {
    const e=await fixture();
    e.server.extensionVersion="0.1.2";
    await e.runTimer();
    assert.equal(e.reloads,1);
    assert.equal(e.windowReads,0,"update checks do not read browser tabs");
    await e.runTimer();
    assert.equal(e.reloads,1,"a failed reload does not loop");
    assert.equal((await e.send("status")).updatePending,true);
    const store=await fixture(false,{installType:"normal"}); store.server.extensionVersion="0.1.2";
    await store.runTimer(); assert.equal(store.reloads,0,"store extensions keep browser-managed updates");
    const unmanaged=await fixture(false,{marker:""}); unmanaged.server.extensionVersion="0.1.2";
    await unmanaged.runTimer(); assert.equal(unmanaged.reloads,0,"an unowned extension is not reloaded");
    const newer=await fixture(false,{version:"0.2.0"}); newer.server.extensionVersion="0.1.9";
    await newer.runTimer(); assert.equal(newer.reloads,0,"older desktop files do not downgrade an extension");
    const firefox=await fixture(true); firefox.server.extensionVersion="0.1.2";
    await firefox.runTimer(); assert.equal(firefox.reloads,1,"Firefox development extensions use the same guarded update flow");
});
test("extension manifests use the app icon and require no host permissions", () => {
    for (const name of ["chromium","firefox"]) {
        const manifest=JSON.parse(fs.readFileSync(new URL(`../browser-extension/${name}-manifest.json`,import.meta.url),"utf8"));
        assert.deepEqual(manifest.host_permissions || [],[]);
        assert.ok(manifest.permissions.includes("tabs"));
        const size=name === "firefox" ? "512" : "128";
        assert.equal(manifest.icons[size],"icon.png");
        assert.equal(manifest.action.default_icon[size],"icon.png");
    }
    assert.ok(fs.statSync(new URL("../browser-extension/common/icon.png",import.meta.url)).size > 0);
});
test("popup can update a newly saved workspace without reading tabs at rest", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), calls=[];
    Object.defineProperty(window.HTMLSelectElement.prototype,"value",{configurable:true,
        get(){return this.querySelector("option[selected]")?.value ?? this.querySelector("option")?.value;},
        set(value){this.querySelectorAll("option").forEach(option=>option.removeAttribute("selected")); [...this.querySelectorAll("option")].find(option=>option.value===value)?.setAttribute("selected","");}
    });
    let windowReads=0, linked=false;
    const api={
        storage:{local:{async get(){return {enabled:true,pairing:"1234:token"};},async set(){}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){windowReads++;return [{id:7,incognito:false,tabs:[{active:true,title:"Example"}]}]; }},
        runtime:{async sendMessage(request){
            calls.push(request);
            if(request.action==="status") return {libraryVersion:1,workspace:null,destination:linked ? "Work" : null,destinationId:linked ? "binding-revision" : null,hasOwners:true,live:false,profiles:[],workspaces:[{id:"work",name:"Work",items:[{index:0,label:"Browser",revision:"rev"}]}]};
            if(request.action==="update-elsewhere") return {updated:1,destination:"Work",itemRevision:"updated-revision"};
            if(request.action==="link-current") { linked=true; return {linked:true,destination:"Work",destinationId:"binding-revision"}; }
            if(request.action==="sync-current") return {updated:1,destination:"Work"};
            return {};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    assert.equal(windowReads,0);
    assert.equal(document.querySelector("#update").disabled,false);
    document.querySelector("#update").click(); await tick(); await tick();
    assert.equal(document.querySelector("#chooser-confirm").hidden,false);
    assert.equal(document.querySelector("#chooser-remember").checked,true);
    assert.equal(calls.some(call=>call.action==="link-current"),false);
    document.querySelector("#chooser-confirm-button").click(); await tick(); await tick(); await tick();
    assert.deepEqual(calls.filter(call=>["update-elsewhere","link-current"].includes(call.action)).map(call=>call.action),["update-elsewhere","link-current"]);
    assert.equal(calls.find(call=>call.action==="link-current").options.expectedRevision,"updated-revision");
    assert.match(document.querySelector("#status").textContent,/Synced tabs to Work.*Current sync destination/);
    assert.equal(windowReads,0,"the popup leaves tab capture to an explicitly requested background action");
});
test("sync elsewhere requires a workspace, browser window, and replacement confirmation", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), calls=[];
    Object.defineProperty(window.HTMLSelectElement.prototype,"value",{configurable:true,
        get(){return this.querySelector("option[selected]")?.value ?? this.querySelector("option")?.value;},
        set(value){this.querySelectorAll("option").forEach(option=>option.removeAttribute("selected")); [...this.querySelectorAll("option")].find(option=>option.value===value)?.setAttribute("selected","");}
    });
    const api={
        storage:{local:{async get(){return {enabled:true,pairing:"1234:token"};},async set(){}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){return [{id:7,incognito:false,tabs:[{active:true,title:"Research"}]}];}},
        runtime:{async sendMessage(request){
            calls.push(request);
            if(request.action==="status") return {libraryVersion:1,workspace:"Work",hasOwners:true,live:false,profiles:[],workspaces:[{id:"work",name:"Work",items:[{index:2,label:"Research",revision:"rev"}]}]};
            if(request.action==="update-elsewhere") return {updated:1,destination:"Work"};
            return {};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .row-sync").click();
    assert.equal(document.querySelector("#chooser-confirm").hidden,false);
    assert.equal(calls.some(call=>call.action==="update-elsewhere"),false);
    document.querySelector("#chooser-confirm-button").click(); await tick(); await tick();
    const manual=calls.find(call=>call.action==="update-elsewhere");
    assert.deepEqual(JSON.parse(JSON.stringify(manual.options)),{workspaceId:"work",itemIndex:2,expectedRevision:"rev",windowId:7});
    assert.match(document.querySelector("#status").textContent,/Updated Work \/ Research once/);
});

test("a browser can pair and be saved when no workspace exists", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), data={enabled:false,pairing:"",liveSharing:false,profilePath:"/profiles/work",profileName:"Work"}, calls=[];
    Object.defineProperty(window.HTMLSelectElement.prototype,"value",{configurable:true,
        get(){return this.querySelector("option[selected]")?.value ?? this.querySelector("option")?.value;},
        set(value){this.querySelectorAll("option").forEach(option=>option.removeAttribute("selected")); [...this.querySelectorAll("option")].find(option=>option.value===value)?.setAttribute("selected","");}
    });
    let destination=null;
    const api={storage:{local:{async get(){return {...data};},async set(values){Object.assign(data,values);}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){return [{id:7,incognito:false,tabs:[{active:true,url:"https://example.test/",title:"Example"}]}];}},
        runtime:{getURL:part=>`moz-extension://fixture/${part}`,async sendMessage(request){
            calls.push(request);
            if(request.action==="status") return {libraryVersion:1,workspace:null,destination,live:false,profiles:[],workspaces:[]};
            if(request.action==="capture-candidates") return {candidates:[captureCandidate]};
            if(request.action==="save-browser") {destination=request.options.name; return {saved:true,destination};}
            return {};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    document.querySelector("#pairing").value="1234:0123456789abcdef0123456789abcdef";
    document.querySelector("#connect").click(); await tick(); await tick(); await tick();
    assert.equal(data.enabled,true);
    assert.equal(document.querySelector("#connected").hidden,false);
    assert.match(document.querySelector("#workspace").textContent,/No saved destination/);
    assert.equal(document.querySelector("#update").disabled,true);
    document.querySelector("#save-browser").click(); await tick(); await tick();
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    document.querySelector("#browser-name").value="Research";
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); await tick(); await tick(); await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(calls.find(call=>call.action==="save-browser").options)),{name:"Research",windowId:7,makeCurrent:true,nativeWindow:{id:"native-42",pid:123,revision:"native-rev"}});
    assert.equal(document.querySelector("#workspace").textContent,"Research");
    assert.match(document.querySelector("#status").textContent,/Saved Research/);
    document.querySelector("#create-workspace").click(); await tick();
    assert.equal(calls.some(call=>call.action==="create-workspace"),true);
    document.querySelector("#open-workspaces").click(); await tick();
    assert.equal(calls.some(call=>call.action==="open-workspaces"),true);
});

test("the popup refreshes its live destination when the background connects it", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), listeners=[];
    let destination=null;
    const api={storage:{local:{async get(){return {enabled:true,pairing:"1234:token",liveSharing:true};},async set(){}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){return [];}},
        runtime:{onMessage:{addListener(fn){listeners.push(fn);}},async sendMessage(){return {libraryVersion:1,workspace:null,destination,live:true,profiles:[],workspaces:[]};}}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick(); await tick();
    assert.match(document.querySelector("#workspace").textContent,/No saved destination/);
    destination="Research"; listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.equal(document.querySelector("#workspace").textContent,"Research");
    assert.match(document.querySelector("#sharing").textContent,/linked destination/);
});

test("pairing stays connected when desktop integration or saved data is unavailable", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), data={enabled:false,pairing:"",liveSharing:false};
    const api={storage:{local:{async get(){return {...data};},async set(values){Object.assign(data,values);}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){return [];}},
        runtime:{async sendMessage(request){
            if(request.action==="status") return {libraryVersion:1,workspace:null,live:false,profiles:[],workspaces:[],windowsAvailable:false,storageError:"Saved workspaces could not be read."};
            return {};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    document.querySelector("#pairing").value="1234:0123456789abcdef0123456789abcdef";
    document.querySelector("#connect").click(); await tick(); await tick(); await tick();
    assert.equal(data.enabled,true);
    assert.equal(document.querySelector("#connected").hidden,false);
    assert.match(document.querySelector("#status").textContent,/could not be read/);
    assert.match(document.querySelector("#status").textContent,/cannot see open windows/);
});

test("updating an existing saved browser elsewhere requires confirmation", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), calls=[];
    Object.defineProperty(window.HTMLSelectElement.prototype,"value",{configurable:true,
        get(){return this.querySelector("option[selected]")?.value ?? this.querySelector("option")?.value;},
        set(value){this.querySelectorAll("option").forEach(option=>option.removeAttribute("selected")); [...this.querySelectorAll("option")].find(option=>option.value===value)?.setAttribute("selected","");}
    });
    const api={storage:{local:{async get(){return {enabled:true,pairing:"1234:token",liveSharing:false};},async set(){}}},
        windows:{async getCurrent(){return {id:7};},async getAll(){return [{id:7,incognito:false,tabs:[{active:true,url:"https://example.test/",title:"Example"}]}];}},
        runtime:{getURL:part=>`chrome-extension://fixture/${part}`,async sendMessage(request){
            calls.push(request);
            if(request.action==="status") return {libraryVersion:1,workspace:null,live:false,profiles:[],workspaces:[],savedBrowsers:[{id:"saved",name:"Research",itemRevision:"item-rev"}]};
            return {saved:true};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick(); await tick();
    document.querySelector("#saved-browser-list .row-sync").click();
    assert.equal(document.querySelector("#chooser-confirm").hidden,false);
    assert.equal(calls.some(call=>call.action==="update-elsewhere"),false);
    document.querySelector("#chooser-back").click();
    assert.equal(calls.some(call=>call.action==="update-elsewhere"),false);
    document.querySelector("#chooser-review").click(); document.querySelector("#chooser-confirm-button").click(); await tick(); await tick(); await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(calls.find(call=>call.action==="update-elsewhere").options)),{savedBrowserId:"saved",expectedRevision:"item-rev",windowId:7});
    assert.match(document.querySelector("#status").textContent,/Updated Research once/);
});

test("popup live sharing connects this browser automatically and disconnecting stops it", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), data={enabled:false,pairing:'',liveSharing:false};
    const calls=[]; let live=false;
    const api={
        storage:{local:{async get(){return {...data};},async set(values){Object.assign(data,values);}}},
        windows:{async getAll(){return [];}},
        runtime:{async sendMessage(request){
            calls.push(request);
            if(request.action==='set-live') { live=request.options.live; return {live}; }
            if(request.action==='disconnect') { live=false; return {disconnected:true}; }
            if(request.action==='status') return {libraryVersion:1,workspace:'Work',live,profiles:[],workspaces:[]};
            return {};
        }}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    const liveSwitch=document.querySelector('#live'), connection=document.querySelector('#connection');
    liveSwitch.checked=true; liveSwitch.dispatchEvent(new window.Event('change')); await tick(); await tick();
    assert.equal(data.enabled,false);
    assert.match(document.querySelector('#status').textContent,/Enter the pairing code/);
    document.querySelector('#pairing').value='1234:token';
    document.querySelector('#connect').click(); await tick(); await tick();
    assert.equal(data.enabled,true); assert.equal(data.liveSharing,true); assert.equal(live,true);
    assert.equal(connection.checked,true); assert.equal(liveSwitch.checked,true);
    connection.checked=false; connection.dispatchEvent(new window.Event('change')); await tick();
    assert.equal(data.enabled,false); assert.equal(data.liveSharing,false); assert.equal(live,false);
    assert.equal(liveSwitch.checked,false);
    connection.checked=true; connection.dispatchEvent(new window.Event('change')); await tick(); await tick();
    assert.equal(data.enabled,true); assert.equal(data.liveSharing,false); assert.equal(live,false);
    assert.ok(calls.some(call=>call.action==='disconnect'));
});

test("a saved pairing can be corrected when Window Warp cannot be reached", async () => {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const popup=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html);
    const api={
        storage:{local:{async get(){return {enabled:true,pairing:'old-code'};},async set(){}}},
        runtime:{async sendMessage(){return {error:'Cannot reach Window Warp.'};}}
    };
    vm.runInNewContext(popup,{window,document,chrome:api}); await tick();
    assert.equal(document.querySelector('#pairing-section').hidden,false);
    assert.equal(document.querySelector('#connected').hidden,true);
    assert.equal(document.querySelector('#pairing').value,'old-code');
    assert.match(document.querySelector('#status').textContent,/Cannot reach/);
});

async function libraryPopup(overrides = {}, options = {}) {
    const html=fs.readFileSync(new URL("../browser-extension/common/popup.html",import.meta.url),"utf8");
    const source=fs.readFileSync(new URL("../browser-extension/common/popup.js",import.meta.url),"utf8");
    const {window,document}=parseHTML(html), calls=[];
    Object.defineProperty(window.HTMLSelectElement.prototype,"value",{configurable:true,
        get(){return this.querySelector("option[selected]")?.value ?? this.querySelector("option")?.value;},
        set(value){this.querySelectorAll("option").forEach(item=>item.removeAttribute("selected")); [...this.querySelectorAll("option")].find(item=>item.value===value)?.setAttribute("selected","");}
    });
    const data=options.data || {enabled:true,pairing:"1234:token",liveSharing:false,profilePath:"/profiles/work",profileName:"Work"};
    const status={libraryVersion:1,destination:"Focus",destinationId:"focus",hasOwners:true,live:false,profiles:[],savedBrowsers:[
        {id:"research",name:"Research",tabCount:4,revision:"profile-r",itemRevision:"item-r"},
        {id:"reading",name:"Reading",tabCount:2,revision:"profile-b",itemRevision:"item-b"}
    ],workspaces:[{id:"focus",name:"Focus",windowCount:3,revision:"workspace-r",items:[{index:0,label:"First browser",revision:"a"},{index:2,label:"Second browser",revision:"b"}]},{id:"empty",name:"Home",windowCount:1,revision:"home-r",items:[]}]};
    let reads=0;
    const api={storage:{local:{async get(){return {...data};},async set(values){Object.assign(data,values);},async remove(keys){for(const key of Array.isArray(keys)?keys:[keys]) delete data[key];}}},
        windows:{async getCurrent(){return {id:7,incognito:false};},async getAll(){reads++;return [{id:7,incognito:false,tabs:[{active:true,url:"https://example.test/",title:"Example"}]}];}},
        runtime:{getURL:part=>`moz-extension://fixture/${part}`,onMessage:event(),async sendMessage(request){
            calls.push(request);
            let result;
            if (overrides[request.action]) result=await overrides[request.action](request,status);
            else if (request.action==="status") result={...status};
            else if (request.action==="capture-candidates") result={candidates:[captureCandidate]};
            else if (request.action==="open-workspace" || request.action==="open-saved-browser") result={operationId:"operation"};
            else if (request.action==="operation-status") result={done:true,opened:1,failed:0};
            else result={saved:true,updated:1,linked:true};
            if (["open-workspace","open-saved-browser"].includes(request.action) && result?.operationId && !result.persistenceWarning) {
                data[`warpPendingOperation:${result.operationId}`]={operationId:result.operationId,action:request.action,name:request.options.operationLabel || "item",startedAt:Date.now()};
            }
            if (request.action==="operation-status" && result?.done && !result.persistenceWarning) {
                const key=`warpPendingOperation:${request.options.operationId}`;
                if(data[key]) data[key]={...data[key],result};
            }
            return result;
        }}
    };
    const timers=new Map(); let nextTimer=0;
    const setTimer=(fn,delay)=>{const id=++nextTimer; if(delay===500) fn(); else timers.set(id,fn); return id;};
    vm.runInNewContext(source,{window,document,chrome:api,setTimeout:setTimer,clearTimeout:id=>timers.delete(id),Date});
    await tick(); await tick();
    return {window,document,api,data,status,calls,timers,get reads(){return reads;}};
}

test("the extension lists and searches saved browsers and workspaces without capturing tabs", async () => {
    const e=await libraryPopup(), {document,window}=e;
    assert.equal(e.reads,0);
    assert.equal(document.querySelectorAll("#saved-browser-list .library-row").length,2);
    const search=document.querySelector("#list-search"); search.value="read"; search.dispatchEvent(new window.Event("input"));
    assert.equal(document.querySelectorAll("#saved-browser-list .library-row").length,1);
    assert.match(document.querySelector("#saved-browser-list").textContent,/Reading/);
    document.querySelector("#workspaces-tab").click();
    assert.equal(document.querySelectorAll("#workspace-list .library-row").length,2,"workspaces without a matching browser can still be opened");
    assert.equal(document.querySelector("#workspaces-panel").hidden,false);
    assert.match(document.querySelector("#workspace-list").textContent,/Open workspace/);
    assert.equal(e.reads,0);
});

test("Open here refreshes the current destination and keeps row actions together", async () => {
    const e=await libraryPopup({"open-saved-in-current":(_request,status)=>{
        status.destination="Research"; status.destinationId="new-owner";
        return {opened:2,failed:0,linked:true,destination:"Research"};
    }}), {document}=e;
    const buttons=[...document.querySelectorAll("#saved-browser-list .library-row")][0].querySelectorAll(".row-actions button");
    assert.deepEqual([...buttons].map(button=>button.textContent),["Open new window","Open here","Sync tabs"]);
    buttons[1].click(); for(let i=0;i<5;i++) await tick();
    assert.match(document.querySelector("#destination").textContent,/Research/);
    assert.match(document.querySelector("#status").textContent,/Current sync destination: Research/);
});

test("action feedback disappears without moving the list, but errors wait to be dismissed", async () => {
    const e=await libraryPopup({"open-saved-in-current":()=>({opened:2,failed:0,linked:true,destination:"Research"}),
        "open-workspaces":()=>({error:"Window Warp could not open Workspaces."})}), {document}=e;
    const toast=document.querySelector("#status-toast"), status=document.querySelector("#status");
    assert.equal(toast.classList.contains("quiet"),true);
    document.querySelectorAll("#saved-browser-list .row-actions button")[1].click();
    for(let i=0;i<5;i++) await tick();
    assert.equal(toast.hidden,false);
    assert.match(status.textContent,/Opened 2 tabs/);
    const staleTimer=[...e.timers.values()][0];
    assert.equal(typeof staleTimer,"function");
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#open-workspaces").click(); await tick();
    assert.equal(toast.classList.contains("error"),true);
    assert.match(status.textContent,/could not open/);
    assert.equal(e.timers.size,0);
    staleTimer();
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.equal(toast.hidden,false,"an old timeout or background refresh must not hide an error");
    assert.match(status.textContent,/could not open/);
    document.querySelector("#dismiss-status").click();
    assert.ok(toast.hidden || toast.classList.contains("quiet"));
});

test("success feedback waits for hover and then closes", async () => {
    const e=await libraryPopup(), {document,window}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#create-workspace").click(); await tick();
    const toast=document.querySelector("#status-toast");
    assert.equal(toast.hidden,false);
    toast.dispatchEvent(new window.Event("mouseenter"));
    let callback=[...e.timers.values()][0]; e.timers.clear(); callback();
    assert.equal(toast.hidden,false);
    toast.dispatchEvent(new window.Event("mouseleave"));
    callback=[...e.timers.values()][0]; e.timers.clear(); callback();
    assert.ok(toast.hidden || toast.classList.contains("quiet"));
});

test("a resolved background error no longer appears after a healthy status refresh", async () => {
    let storageError="Saved data is temporarily unavailable.";
    const e=await libraryPopup({status:(_request,status)=>({...status,storageError})}), {document}=e;
    const toast=document.querySelector("#status-toast");
    assert.equal(toast.classList.contains("error"),true);
    assert.match(document.querySelector("#status").textContent,/temporarily unavailable/);
    storageError="";
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.equal(toast.classList.contains("quiet"),true);
    assert.equal(toast.classList.contains("error"),false);
    assert.equal(document.querySelector("#status").textContent,"Connected");
});

test("a background problem waits until the action error has been dismissed", async () => {
    let storageError="";
    const e=await libraryPopup({status:(_request,status)=>({...status,storageError}),
        "open-workspaces":()=>({error:"Could not open Workspaces."})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#open-workspaces").click(); await tick();
    storageError="Saved data is unavailable.";
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.match(document.querySelector("#status").textContent,/Could not open Workspaces/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/Saved data is unavailable/);
    assert.equal(document.querySelector("#status-toast").classList.contains("error"),true);
});

test("an update notice waits for an opening action and its result", async () => {
    let updatePending=false, finish;
    const e=await libraryPopup({status:(_request,status)=>({...status,updatePending}),
        "open-workspace":()=>new Promise(resolve=>{finish=resolve;})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .row-actions button").click(); await tick();
    updatePending=true;
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.match(document.querySelector("#status").textContent,/Opening Focus/);
    finish({operationId:"operation"}); for(let i=0;i<6;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Focus/);
    const timeout=[...e.timers.values()][0]; e.timers.clear(); timeout();
    assert.match(document.querySelector("#status").textContent,/Update ready/);
});

test("a later action error remains visible when an older opening completes", async () => {
    let finish;
    const e=await libraryPopup({"open-workspace":()=>new Promise(resolve=>{finish=resolve;}),
        "open-workspaces":()=>({error:"Could not open Workspaces."})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .row-actions button").click(); await tick();
    document.querySelector("#open-workspaces").click(); await tick();
    finish({operationId:"operation"}); for(let i=0;i<6;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Could not open Workspaces/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/Opened Focus/);
});

test("new action errors appear immediately while an earlier error remains available", async () => {
    const e=await libraryPopup({"create-workspace":()=>({error:"First failure."}),
        "open-workspaces":()=>({error:"Second failure."})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#create-workspace").click(); await tick();
    document.querySelector("#open-workspaces").click(); await tick();
    assert.match(document.querySelector("#status").textContent,/Second failure/);
    assert.match(document.querySelector("#dismiss-status").textContent,/1 more/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/First failure/);
});

test("a successful retry replaces the error from the same action", async () => {
    let attempts=0;
    const e=await libraryPopup({"open-workspaces":()=>++attempts === 1 ? {error:"Could not open Workspaces."} : {}}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#open-workspaces").click(); await tick();
    assert.match(document.querySelector("#status").textContent,/Could not open/);
    document.querySelector("#open-workspaces").click(); await tick();
    assert.match(document.querySelector("#status").textContent,/Opening Workspaces/);
    assert.equal(document.querySelector("#status-toast").classList.contains("error"),false);
});

test("connecting after an empty code clears the old pairing error", async () => {
    const e=await libraryPopup(), {document,window}=e, connection=document.querySelector("#connection");
    connection.checked=false; connection.dispatchEvent(new window.Event("change")); await tick();
    document.querySelector("#pairing").value="";
    connection.checked=true; connection.dispatchEvent(new window.Event("change")); await tick();
    assert.match(document.querySelector("#status").textContent,/Enter the pairing code/);
    document.querySelector("#pairing").value="1234:token";
    document.querySelector("#connect").click(); for(let i=0;i<5;i++) await tick();
    assert.equal(connection.checked,true);
    assert.match(document.querySelector("#status").textContent,/Connected/);
    assert.equal(document.querySelector("#status-toast").classList.contains("error"),false);
});

test("a failed connection check does not leave a queued connecting message", async () => {
    let unreachable=false;
    const e=await libraryPopup({status:(_request,status)=>unreachable ? {error:"Cannot reach Window Warp."} : status}), {document,window}=e;
    const connection=document.querySelector("#connection");
    connection.checked=false; connection.dispatchEvent(new window.Event("change")); await tick();
    unreachable=true; document.querySelector("#pairing").value="1234:token";
    connection.checked=true; connection.dispatchEvent(new window.Event("change")); for(let i=0;i<5;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Cannot reach/);
    document.querySelector("#dismiss-status").click();
    assert.doesNotMatch(document.querySelector("#status").textContent,/Connecting/);
});

test("a successful live-update retry replaces its prior failure", async () => {
    let attempts=0;
    const e=await libraryPopup({"set-live":(request,status)=>{
        if (++attempts === 1) return {error:"Live update failed."};
        status.live=request.options.live; return {};
    }}), {document,window}=e, live=document.querySelector("#live");
    live.checked=true; live.dispatchEvent(new window.Event("change")); for(let i=0;i<3;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Live update failed/);
    live.checked=true; live.dispatchEvent(new window.Event("change")); for(let i=0;i<5;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Live updates on/);
    assert.equal(document.querySelector("#status-toast").classList.contains("error"),false);
});

test("a background error preserves the action result it interrupts", async () => {
    let storageError="";
    const e=await libraryPopup({status:(_request,status)=>({...status,storageError})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#create-workspace").click(); await tick();
    storageError="Saved data is unavailable.";
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.match(document.querySelector("#status").textContent,/Saved data is unavailable/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/Continue creating the workspace/);
});

test("distinct action results remain available behind an unrelated error", async () => {
    const e=await libraryPopup({"open-workspaces":()=>({error:"Could not open Workspaces."}),
        "open-saved-in-current":()=>({opened:2,linked:true,destination:"Research"})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#open-workspaces").click(); await tick();
    document.querySelector("#create-workspace").click(); await tick();
    document.querySelector("#saved-tab").click();
    document.querySelectorAll("#saved-browser-list .row-actions button")[1].click(); for(let i=0;i<5;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Could not open/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/Continue creating/);
    document.querySelector("#dismiss-status").click();
    assert.match(document.querySelector("#status").textContent,/Opened 2 tabs/);
});
test("Open here reviews live replacement and keeps the original browser window", async () => {
    const e=await libraryPopup({"open-saved-in-current":()=>({opened:1,failed:0,linked:true,destination:"Research"})}), {document}=e;
    e.data.liveSharing=true; e.status.live=true;
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    document.querySelectorAll("#saved-browser-list .row-actions button")[1].click(); await tick();
    assert.equal(document.querySelector("#open-here-review").hidden,false);
    assert.match(document.querySelector("#open-here-description").textContent,/Live updates.*all tabs.*Research/);
    assert.equal(e.calls.some(call=>call.action==="open-saved-in-current"),false);
    e.api.windows.getCurrent=async()=>({id:9,incognito:false});
    document.querySelector("#open-here-confirm").click(); for(let i=0;i<5;i++) await tick();
    assert.equal(e.calls.find(call=>call.action==="open-saved-in-current").options.windowId,7);
});

test("saved tabs and workspace windows expand only when requested", async () => {
    const e=await libraryPopup({
        "get-saved-tabs":()=>({tabs:[{title:"Example",url:"https://example.test/"}]}),
        "get-workspace-items":()=>({items:[{label:"Editor"},{label:"Firefox",browser:{kind:"firefox",tabs:[{title:"Research",url:"https://research.test/"}]}}]})
    }), {document}=e;
    const saved=document.querySelector("#saved-browser-list .library-expand");
    assert.equal(e.calls.some(call=>call.action==="get-saved-tabs"),false);
    saved.click(); await tick();
    assert.equal(saved.getAttribute("aria-expanded"),"true");
    assert.match(document.querySelector("#saved-browser-list .row-contents").textContent,/Example/);
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.equal(document.querySelector("#saved-browser-list .library-expand"),saved);
    assert.equal(saved.getAttribute("aria-expanded"),"true");
    e.status.savedBrowsers=e.status.savedBrowsers.map(item=>item.id === "research" ? {...item,tabCount:5,itemRevision:"new-item-r"} : item);
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick(); await tick();
    const refreshed=document.querySelector("#saved-browser-list .library-expand");
    assert.notEqual(refreshed,saved);
    assert.equal(refreshed.getAttribute("aria-expanded"),"true");
    assert.match(document.querySelector("#saved-browser-list .row-contents").textContent,/Example/);
    assert.equal(e.reads,0);
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .library-expand").click(); await tick();
    assert.match(document.querySelector("#workspace-list .row-contents").textContent,/Editor/);
    const browser=document.querySelector("#workspace-list .item-expand");
    assert.equal(browser.getAttribute("aria-expanded"),"false");
    browser.click();
    assert.equal(browser.getAttribute("aria-expanded"),"true");
    assert.match(browser.parentNode.querySelector(".tab-list").textContent,/Research/);
    assert.equal(e.reads,0);
});

test("unlinked sync asks which destination to replace instead of failing silently", async () => {
    const e=await libraryPopup({status:(_request,status)=>({...status,destination:null,hasOwners:false})}), {document}=e;
    assert.equal(document.querySelector("#update").disabled,false);
    document.querySelector("#update").click(); await tick(); await tick();
    assert.equal(document.querySelector("#chooser").hidden,false);
    assert.equal(e.calls.some(call=>call.action==="sync-current" || call.action==="update-elsewhere"),false);
    assert.equal(document.querySelector("#chooser-confirm").hidden,true);
});

test("unlinked sync reviews the only strong tab match and shows competing matches", async () => {
    let suggestions=[{target:"workspace:focus",itemIndex:2,label:"Focus / Second browser",overlap:2}];
    const e=await libraryPopup({
        status:(_request,status)=>({...status,destination:null,hasOwners:false}),
        "suggest-sync":()=>({suggestions})
    }), {document}=e;
    document.querySelector("#update").click(); await tick(); await tick();
    assert.equal(document.querySelector("#chooser-confirm").hidden,false);
    assert.match(document.querySelector("#chooser-confirm-text").textContent,/Focus \/ Second browser/);
    assert.equal(e.calls.some(call=>call.action==="update-elsewhere"),false);
    document.querySelector("#chooser-keep").click();
    suggestions.push({target:"saved:research",label:"Research",overlap:2});
    document.querySelector("#update").click(); await tick(); await tick();
    assert.equal(document.querySelector("#chooser-confirm").hidden,true);
    assert.match(document.querySelector("#chooser-hint").textContent,/Focus \/ Second browser, Research/);
});

test("the remembered choice stays fixed during review and cancel does not affect later linking", async () => {
    const suggestions=[{target:"saved:research",label:"Research",overlap:2}];
    const overrides={status:(_request,status)=>({...status,destination:null,hasOwners:true}),"suggest-sync":()=>({suggestions}),"update-elsewhere":()=>({updated:1,itemRevision:"new-revision"}),"link-current":()=>({linked:true,destination:"Research"})};
    const first=await libraryPopup(overrides), doc=first.document;
    doc.querySelector("#update").click(); await tick(); await tick();
    assert.equal(doc.querySelector("#chooser-remember").disabled,true);
    doc.querySelector("#chooser-remember").checked=false; // A script cannot change the reviewed action.
    doc.querySelector("#chooser-confirm-button").click(); for(let i=0;i<4;i++) await tick();
    assert.deepEqual(first.calls.filter(call=>["update-elsewhere","link-current"].includes(call.action)).map(call=>call.action),["update-elsewhere","link-current"]);
    const second=await libraryPopup(overrides), d=second.document, w=second.window;
    d.querySelector("#update").click(); await tick(); await tick(); d.querySelector("#chooser-keep").click();
    const destination=d.querySelector("#destination"); destination.value="change"; destination.dispatchEvent(new w.Event("change"));
    const target=d.querySelector("#target-destination"); target.value="saved:research"; target.dispatchEvent(new w.Event("change"));
    d.querySelector("#chooser-review").click(); for(let i=0;i<4;i++) await tick();
    assert.equal(second.calls.filter(call=>call.action==="link-current").length,1);
    assert.match(d.querySelector("#status").textContent,/Current sync destination: Research/);
});

test("failed expansion reports an error and can be retried", async () => {
    let attempts=0;
    const e=await libraryPopup({"get-saved-tabs":()=>++attempts === 1 ? {error:"Saved browser is unavailable."} : {tabs:[{url:"https://example.test/"}]}}), {document}=e;
    const expand=document.querySelector("#saved-browser-list .library-expand");
    expand.click(); await tick();
    assert.match(document.querySelector("#saved-browser-list .row-contents").textContent,/unavailable/);
    expand.click(); expand.click(); await tick();
    assert.match(document.querySelector("#saved-browser-list .row-contents").textContent,/example\.test/);
});

test("a delayed expansion cannot replace a newer view after reopening", async () => {
    let finish, attempts=0;
    const e=await libraryPopup({"get-saved-tabs":()=>++attempts === 1 ? new Promise(resolve=>{finish=resolve;}) : {tabs:[{url:"https://new.test/"}]}}), {document}=e;
    const expand=document.querySelector("#saved-browser-list .library-expand");
    expand.click(); expand.click(); expand.click(); await tick();
    finish({tabs:[{url:"https://old.test/"}]}); await tick();
    const contents=document.querySelector("#saved-browser-list .row-contents").textContent;
    assert.match(contents,/new\.test/);
    assert.doesNotMatch(contents,/old\.test/);
});

test("saving current tabs can create a browser-only workspace and opt into linking", async () => {
    const e=await libraryPopup(), {document,window}=e;
    document.querySelector("#save-browser").click(); await tick(); await tick();
    document.querySelector("#save-kind").value="workspace";
    document.querySelector("#save-kind").dispatchEvent(new window.Event("change"));
    assert.match(document.querySelector("#save-kind-hint").textContent,/this browser window/);
    document.querySelector("#browser-name").value="Writing"; document.querySelector("#save-link").checked=true;
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); await tick(); await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="save-workspace").options)),{name:"Writing",windowId:7,makeCurrent:true,nativeWindow:{id:"native-42",pid:123,revision:"native-rev"}});
    assert.equal(document.querySelector("#workspaces-panel").hidden,false);
});

for (const firefox of [false, true]) {
    test(`${firefox ? "Firefox" : "Chromium"} requires selecting a sole desktop window and shows its screen position`, async () => {
        const e=await libraryPopup(), {document,window}=e;
        e.api.runtime.getURL=part=>`${firefox ? "moz" : "chrome"}-extension://fixture/${part}`;
        if (!firefox) { e.data.profilePath=""; e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick(); }
        document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
        assert.equal(document.querySelector("#save-native-window").hidden,false);
        assert.equal(document.querySelector("#save-native-window").value,"");
        assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
        assert.match(document.querySelector("#save-native-window").textContent,/Main display.*900 × 700 at 120, 30/);
        document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
        assert.match(document.querySelector("#save-native-details").textContent,/Application: firefox/);
        assert.match(document.querySelector("#save-native-details").textContent,/Executable: \/usr\/bin\/firefox/);
        assert.match(document.querySelector("#save-native-details").textContent,/Main display.*900 × 700 at 120, 30/);
        assert.doesNotMatch(document.querySelector("#save-native-window").textContent + document.querySelector("#save-native-details").textContent,/PRIVATE WINDOW TITLE/);
        assert.match(document.querySelector("#save-profile-hint").textContent,firefox ? /Restore profile: Work/ : /Browser default \(profile not selected\)/);
        const request=e.calls.find(call=>call.action==="capture-candidates");
        assert.deepEqual(JSON.parse(JSON.stringify(request.options)),{windowId:7});
        assert.doesNotMatch(JSON.stringify(request),/https?:\/\//);
        assert.equal(document.querySelector("#confirm-save-browser").disabled,false);
    });
}

test("Firefox requires an explicitly selected profile and explains how to choose it", async () => {
    const data={enabled:true,pairing:"1234:token",liveSharing:false,profilePath:""};
    const e=await libraryPopup({}, {data}), {document,window}=e;
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    assert.match(document.querySelector("#save-profile-hint").textContent,/Choose this Firefox profile in Settings/);
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); await tick();
    assert.equal(e.calls.some(call=>call.action==="save-browser"),false);
    document.querySelector("#settings-toggle").click();
    assert.match(document.querySelector("#profile-hint").textContent,/Choose the Firefox profile/);
    assert.doesNotMatch(document.querySelector("#profile").textContent,/detect automatically/i);
});

test("the save form shows the configured restore profile without claiming it was detected", async () => {
    const e=await libraryPopup({status:(_request,status)=>({...status,profiles:[{path:"/profiles/work",name:"Work profile"}]})}), {document}=e;
    e.data.profilePath="/profiles/work"; e.data.profileName="Work profile";
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    assert.match(document.querySelector("#save-profile-hint").textContent,/Restore profile: Work profile/);
    assert.doesNotMatch(document.querySelector("#save-profile-hint").textContent,/detected/i);
});

test("multiple desktop windows require a visible choice and submit only the selected identity", async () => {
    const other={id:"native-77",pid:987,revision:"revision-2",title:"News",appId:"chromium",path:"/opt/chromium",rect:{x:-500,y:10,width:500,height:400},monitor:2,monitorName:"Side display"};
    const e=await libraryPopup({"capture-candidates":()=>({candidates:[captureCandidate,other]})}), {document,window}=e;
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    assert.equal(document.querySelector("#save-native-window").value,"");
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); await tick();
    assert.equal(e.calls.some(call=>call.action==="save-browser"),false);
    assert.match(document.querySelector("#save-feedback").textContent,/Choose a desktop browser window/);
    const select=document.querySelector("#save-native-window"); select.value="2"; select.dispatchEvent(new window.Event("change"));
    assert.match(document.querySelector("#save-native-details").textContent,/chromium[\s\S]*\/opt\/chromium/);
    assert.doesNotMatch(document.querySelector("#save-native-window").textContent + document.querySelector("#save-native-details").textContent,/PRIVATE WINDOW TITLE|News/);
    assert.match(document.querySelector("#save-native-details").textContent,/Side display.*500 × 400 at -500, 10/);
    assert.equal(document.querySelector("#confirm-save-browser").disabled,false);
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); for(let i=0;i<4;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="save-browser").options.nativeWindow)),{id:"native-77",pid:987,revision:"revision-2"});
});

test("missing or unavailable desktop windows cannot be saved and can be refreshed", async () => {
    let attempts=0;
    const e=await libraryPopup({"capture-candidates":()=>++attempts === 1 ? {candidates:[]} : attempts === 2 ? {error:"Desktop is unavailable."} : {candidates:[captureCandidate]}}), {document,window}=e;
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    assert.match(document.querySelector("#save-native-feedback").textContent,/No matching.*refresh/i);
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); await tick();
    assert.equal(e.calls.some(call=>call.action==="save-browser"),false);
    document.querySelector("#refresh-native-windows").click(); await tick(); await tick();
    assert.match(document.querySelector("#save-native-feedback").textContent,/unavailable.*refresh/i);
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    document.querySelector("#refresh-native-windows").click(); await tick(); await tick();
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    assert.equal(document.querySelector("#confirm-save-browser").disabled,false);
});

test("changing the source window ignores older candidate responses", async () => {
    let finish;
    const other={id:"new-native",pid:9,revision:"new-rev",title:"Second window",appId:"Firefox",path:"/opt/firefox"};
    const e=await libraryPopup({"capture-candidates":request=>request.options.windowId === 7 ? new Promise(resolve=>{finish=resolve;}) : {candidates:[other]}}), {document,window}=e;
    e.api.windows.getAll=async()=>[
        {id:7,incognito:false,tabs:[{active:true,url:"https://one.test/",title:"One"}]},
        {id:9,incognito:false,tabs:[{active:true,url:"https://two.test/",title:"Two"}]}
    ];
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    assert.equal(document.querySelector("#confirm-save-browser").disabled,true);
    const select=document.querySelector("#save-window"); select.value="9"; select.dispatchEvent(new window.Event("change")); await tick(); await tick();
    finish({candidates:[captureCandidate]}); await tick(); await tick();
    assert.equal(document.querySelector("#save-native-window").value,"");
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    assert.match(document.querySelector("#save-native-details").textContent,/\/opt\/firefox/);
    assert.doesNotMatch(document.querySelector("#save-native-window").textContent,/Second window|PRIVATE WINDOW TITLE/);
    document.querySelector("#save-browser-form").dispatchEvent(new window.Event("submit",{cancelable:true})); for(let i=0;i<4;i++) await tick();
    const saved=e.calls.find(call=>call.action==="save-browser").options;
    assert.equal(saved.windowId,9);
    assert.deepEqual(JSON.parse(JSON.stringify(saved.nativeWindow)),{id:"new-native",pid:9,revision:"new-rev"});
});

test("canceling while candidates load ignores the delayed result when reopened", async () => {
    let finish, attempts=0;
    const latest={id:"latest",pid:10,revision:"rev-latest",title:"Latest",appId:"Firefox",path:"/latest/firefox"};
    const e=await libraryPopup({"capture-candidates":()=>++attempts === 1 ? new Promise(resolve=>{finish=resolve;}) : {candidates:[latest]}}), {document,window}=e;
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    document.querySelector("#cancel-save-browser").click();
    assert.equal(document.querySelector("#library").hidden,false);
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    finish({candidates:[captureCandidate]}); await tick(); await tick();
    assert.equal(document.querySelector("#save-native-window").value,"");
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    assert.match(document.querySelector("#save-native-details").textContent,/\/latest\/firefox/);
    assert.doesNotMatch(document.querySelector("#save-native-details").textContent,/Latest|PRIVATE WINDOW TITLE/);
});

test("pending saves cannot be submitted or canceled twice", async () => {
    let finish;
    const e=await libraryPopup({"save-browser":()=>new Promise(resolve=>{finish=resolve;})}), {document,window}=e;
    document.querySelector("#save-browser").click(); for(let i=0;i<4;i++) await tick();
    document.querySelector("#save-native-window").value="1"; document.querySelector("#save-native-window").dispatchEvent(new window.Event("change"));
    const form=document.querySelector("#save-browser-form");
    form.dispatchEvent(new window.Event("submit",{cancelable:true}));
    form.dispatchEvent(new window.Event("submit",{cancelable:true}));
    document.querySelector("#cancel-save-browser").click(); await tick();
    assert.equal(e.calls.filter(call=>call.action==="save-browser").length,1);
    assert.equal(form.hidden,false);
    assert.equal(document.querySelector("#cancel-save-browser").disabled,true);
    finish({error:"The desktop window changed. Refresh and try again."}); await tick(); await tick();
    assert.match(document.querySelector("#save-feedback").textContent,/changed.*Refresh/);
    assert.equal(document.querySelector("#cancel-save-browser").disabled,false);
    document.querySelector("#cancel-save-browser").click();
    assert.equal(document.querySelector("#library").hidden,false);
});

test("saved browsers and workspaces open their matching editor in Window Warp", async () => {
    const e=await libraryPopup(), {document}=e;
    const edit=document.querySelector('#saved-browser-list [data-action="edit"]');
    assert.match(edit.getAttribute("aria-label"),/Research.*Window Warp/);
    assert.ok(edit.querySelector("svg"));
    edit.click(); await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="edit-saved-browser").options)),{savedBrowserId:"research"});
    document.querySelector("#workspaces-tab").click();
    document.querySelector('#workspace-list [data-action="edit"]').click(); await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="edit-workspace").options)),{workspaceId:"focus"});
    assert.equal(e.reads,0);
});

for (const kind of ["saved", "workspace"]) {
    test(`${kind} deletion requires confirmation and uses the reviewed revision`, async () => {
        const action=kind === "saved" ? "delete-saved-browser" : "delete-workspace";
        const e=await libraryPopup({[action]:(_request,status)=>{
            if (kind === "saved") status.savedBrowsers=status.savedBrowsers.filter(item=>item.id !== "research");
            else status.workspaces=status.workspaces.filter(item=>item.id !== "focus");
            return {deleted:true};
        }}), {document,window}=e;
        if (kind === "workspace") document.querySelector("#workspaces-tab").click();
        const list=kind === "saved" ? "#saved-browser-list" : "#workspace-list";
        const remove=document.querySelector(`${list} [data-action="delete"]`);
        assert.ok(remove.querySelector("svg")); assert.ok(remove.classList.contains("danger-icon"));
        remove.click();
        assert.equal(document.querySelector("#delete-review").hidden,false);
        assert.match(document.querySelector("#delete-description").textContent,/Open windows/);
        document.querySelector("#delete-cancel").click();
        assert.equal(e.calls.some(call=>call.action===action),false);
        document.querySelector(`${list} [data-action="delete"]`).click();
        const escape=new window.Event("keydown",{bubbles:true,cancelable:true}); escape.key="Escape"; document.dispatchEvent(escape);
        assert.equal(document.querySelector("#delete-review").hidden,true);
        assert.equal(e.calls.some(call=>call.action===action),false);
        document.querySelector(`${list} [data-action="delete"]`).click();
        document.querySelector("#delete-confirm").click(); for(let i=0;i<5;i++) await tick();
        const expected=kind === "saved" ? {savedBrowserId:"research",expectedRevision:"profile-r"} : {workspaceId:"focus",expectedRevision:"workspace-r"};
        assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action===action).options)),expected);
        assert.equal(document.querySelector("#delete-review").hidden,true);
        assert.equal([...document.querySelectorAll(`${list} .library-row`)].some(row=>row.dataset.itemId === (kind === "saved" ? "research" : "focus")),false);
        assert.equal(e.reads,0);
    });
}

test("deletion keeps its confirmation open when the saved item changed", async () => {
    const e=await libraryPopup({"delete-saved-browser":()=>({error:"This item changed. Cancel and review it again before deleting."})}), {document}=e;
    document.querySelector('#saved-browser-list [data-action="delete"]').click();
    document.querySelector("#delete-confirm").click(); for(let i=0;i<4;i++) await tick();
    assert.equal(document.querySelector("#delete-review").hidden,false);
    assert.match(document.querySelector("#delete-feedback").textContent,/changed/);
    assert.equal(document.querySelector("#delete-confirm").disabled,false);
});

test("after a stale delete is rejected the next confirmation reviews the refreshed item", async () => {
    let attempts=0;
    const e=await libraryPopup({"delete-saved-browser":(_request,status)=>{
        if (++attempts === 1) {
            status.savedBrowsers=status.savedBrowsers.map(item=>item.id === "research" ? {...item,revision:"new-revision",tabCount:5} : item);
            return {error:"This item changed. Cancel and review it again before deleting."};
        }
        status.savedBrowsers=status.savedBrowsers.filter(item=>item.id !== "research");
        return {deleted:true};
    }}), {document}=e;
    document.querySelector('#saved-browser-list [data-action="delete"]').click();
    document.querySelector("#delete-confirm").click(); for(let i=0;i<5;i++) await tick();
    document.querySelector("#delete-cancel").click();
    document.querySelector('#saved-browser-list [data-action="delete"]').click();
    document.querySelector("#delete-confirm").click(); for(let i=0;i<5;i++) await tick();
    assert.equal(e.calls.filter(call=>call.action==="delete-saved-browser").at(-1).options.expectedRevision,"new-revision");
    assert.equal(document.querySelector("#delete-review").hidden,true);
});

test("a pending deletion cannot be submitted or cancelled twice", async () => {
    let finish;
    const e=await libraryPopup({"delete-workspace":()=>new Promise(resolve=>{finish=resolve;})}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector('#workspace-list [data-action="delete"]').click();
    document.querySelector("#delete-confirm").click(); document.querySelector("#delete-confirm").click();
    document.querySelector("#delete-cancel").click(); await tick();
    assert.equal(e.calls.filter(call=>call.action==="delete-workspace").length,1);
    assert.equal(document.querySelector("#delete-review").hidden,false);
    finish({error:"The workspace could not be saved."}); await tick();
    assert.match(document.querySelector("#delete-feedback").textContent,/could not be saved/);
    assert.equal(document.querySelector("#delete-cancel").disabled,false);
});

test("a completed deletion surfaces a sync-cleanup warning without inviting a retry", async () => {
    const e=await libraryPopup({"delete-saved-browser":(_request,status)=>{
        status.savedBrowsers=status.savedBrowsers.filter(item=>item.id !== "research");
        return {deleted:true,warning:"Reconnect the browser before syncing."};
    }}), {document}=e;
    document.querySelector('#saved-browser-list [data-action="delete"]').click();
    document.querySelector("#delete-confirm").click(); for(let i=0;i<5;i++) await tick();
    assert.equal(document.querySelector("#delete-review").hidden,true);
    assert.match(document.querySelector("#status").textContent,/Deleted Research.*Reconnect/);
    assert.equal(document.querySelector("#status-toast").classList.contains("error"),true);
});

test("opening a workspace waits for the background operation without sending tab snapshots", async () => {
    const e=await libraryPopup(), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .row-actions button").click();
    for(let i=0;i<5;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="open-workspace").options)),{workspaceId:"focus",operationLabel:"Focus"});
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="operation-status").options)),{operationId:"operation"});
    assert.match(document.querySelector("#status").textContent,/Opened Focus/);
    assert.equal(e.reads,0);
});

test("an opening operation resumes when the popup is reopened", async () => {
    const data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work"};
    const first=await libraryPopup({"operation-status":()=>new Promise(()=>{})},{data});
    first.document.querySelector("#workspaces-tab").click();
    first.document.querySelector("#workspace-list .row-actions button").click();
    for(let i=0;i<5;i++) await tick();
    assert.equal(data["warpPendingOperation:operation"].name,"Focus");
    const reopened=await libraryPopup({"operation-status":()=>({done:true,opened:1,failed:1})},{data});
    for(let i=0;i<5;i++) await tick();
    assert.match(reopened.document.querySelector("#status").textContent,/Opened Focus.*1 window could not open/);
    assert.equal(reopened.document.querySelector("#status-toast").classList.contains("error"),true);
    assert.ok(data["warpPendingOperation:operation"]);
    reopened.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data["warpPendingOperation:operation"],undefined);
});

test("a completed opening failure survives popup closure and is not polled again", async () => {
    const key="warpPendingOperation:finished", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [key]:{operationId:"finished",action:"open-workspace",name:"Focus",result:{done:true,error:"A window could not be started."}}};
    const e=await libraryPopup({}, {data}); for(let i=0;i<4;i++) await tick();
    assert.match(e.document.querySelector("#status").textContent,/Could not open Focus.*window could not be started/);
    assert.equal(e.calls.some(call=>call.action==="operation-status"),false);
    assert.ok(data[key]);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data[key],undefined);
});

test("completed opening notices wait their turn without losing their stored result", async () => {
    const keyA="warpPendingOperation:a", keyB="warpPendingOperation:b", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [keyA]:{operationId:"a",action:"open-workspace",name:"Focus",result:{done:true,opened:1,failed:0}},
        [keyB]:{operationId:"b",action:"open-workspace",name:"Home",result:{done:true,opened:2,failed:0}}};
    const e=await libraryPopup({}, {data}); for(let i=0;i<4;i++) await tick();
    assert.match(e.document.querySelector("#status").textContent,/Opened Focus/);
    assert.ok(data[keyA],"the displayed result remains recoverable until acknowledged");
    assert.ok(data[keyB],"the result remains stored while its notice waits");
    assert.match(e.document.querySelector("#dismiss-status").getAttribute("aria-label"),/1 more waiting/);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.match(e.document.querySelector("#status").textContent,/Opened Home/);
    assert.equal(data[keyA],undefined);
    assert.ok(data[keyB]);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data[keyB],undefined);
});

test("identical failures from distinct openings each remain available", async () => {
    const keyA="warpPendingOperation:a", keyB="warpPendingOperation:b", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [keyA]:{operationId:"a",action:"open-workspace",name:"Focus",result:{done:true,error:"A window could not open."}},
        [keyB]:{operationId:"b",action:"open-workspace",name:"Focus",result:{done:true,error:"A window could not open."}}};
    const e=await libraryPopup({}, {data}); for(let i=0;i<4;i++) await tick();
    assert.ok(data[keyA]); assert.ok(data[keyB]);
    assert.match(e.document.querySelector("#dismiss-status").getAttribute("aria-label"),/1 more waiting/);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.ok(data[keyA] || data[keyB]);
    assert.match(e.document.querySelector("#status").textContent,/A window could not open/);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data[keyA],undefined); assert.equal(data[keyB],undefined);
});

test("overlapping opening results keep separate records and feedback", async () => {
    const pending={}, data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work"};
    const e=await libraryPopup({
        "open-workspace":request=>({operationId:request.options.workspaceId}),
        "operation-status":request=>new Promise(resolve=>{pending[request.options.operationId]=resolve;})
    },{data}), {document}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector('#workspace-list [data-item-id="focus"] [data-action="open"]').click();
    document.querySelector('#workspace-list [data-item-id="empty"] [data-action="open"]').click();
    for(let i=0;i<5;i++) await tick();
    assert.ok(data["warpPendingOperation:focus"]);
    assert.ok(data["warpPendingOperation:empty"]);
    pending.empty({done:true,opened:1,failed:0}); for(let i=0;i<4;i++) await tick();
    pending.focus({done:true,opened:1,failed:0}); for(let i=0;i<4;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Home/);
    assert.ok(data["warpPendingOperation:focus"]?.result?.done);
    document.querySelector("#dismiss-status").click(); await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Focus/);
    assert.equal(data["warpPendingOperation:empty"],undefined);
    assert.ok(data["warpPendingOperation:focus"]);
    document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data["warpPendingOperation:focus"],undefined);
});

test("starting another opening does not replace an unacknowledged completion", async () => {
    let finish;
    const key="warpPendingOperation:previous", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [key]:{operationId:"previous",action:"open-workspace",name:"Earlier",result:{done:true,opened:1,failed:0}}};
    const e=await libraryPopup({"open-workspace":()=>({operationId:"next"}),"operation-status":()=>new Promise(resolve=>{finish=resolve;})},{data}), {document}=e;
    document.querySelector("#workspaces-tab").click(); document.querySelector("#workspace-list .row-actions button").click();
    for(let i=0;i<4;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Earlier/);
    finish({done:true,opened:1,failed:0}); for(let i=0;i<4;i++) await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Earlier/);
    assert.match(document.querySelector("#dismiss-status").getAttribute("aria-label"),/1 more waiting/);
    document.querySelector("#dismiss-status").click(); await tick();
    assert.match(document.querySelector("#status").textContent,/Opened Focus/);
    assert.equal(data[key],undefined);
});

test("a success result is acknowledged after its visible timeout", async () => {
    const key="warpPendingOperation:timed", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [key]:{operationId:"timed",action:"open-workspace",name:"Focus",result:{done:true,opened:1,failed:0}}};
    const e=await libraryPopup({}, {data}); for(let i=0;i<4;i++) await tick();
    assert.ok(data[key]);
    const timer=[...e.timers.values()].at(-1); assert.equal(typeof timer,"function");
    timer(); await tick();
    assert.equal(data[key],undefined);
});

test("a temporary status failure keeps the pending operation for retry", async () => {
    const key="warpPendingOperation:retry", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [key]:{operationId:"retry",action:"open-workspace",name:"Focus"}};
    const first=await libraryPopup({"operation-status":()=>({error:"Cannot reach Window Warp."})},{data}); for(let i=0;i<4;i++) await tick();
    assert.match(first.document.querySelector("#status").textContent,/Couldn't check Focus.*Reopen/);
    assert.ok(data[key]);
    const second=await libraryPopup({"operation-status":()=>({done:true,opened:1,failed:0})},{data}); for(let i=0;i<4;i++) await tick();
    assert.match(second.document.querySelector("#status").textContent,/Opened Focus/);
    assert.ok(data[key]);
    second.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data[key],undefined);
});

test("an expired opening result reports uncertainty and is acknowledged only when shown", async () => {
    const key="warpPendingOperation:expired", data={enabled:true,pairing:"1234:token",profilePath:"/profiles/work",
        [key]:{operationId:"expired",action:"open-workspace",name:"Focus"}};
    const e=await libraryPopup({"operation-status":()=>({error:"That browser operation is no longer available."})},{data});
    for(let i=0;i<4;i++) await tick();
    assert.match(e.document.querySelector("#status").textContent,/no longer has the result.*Check whether this item opened/);
    assert.ok(data[key]);
    e.document.querySelector("#dismiss-status").click(); await tick();
    assert.equal(data[key],undefined);
});

test("an ambiguous workspace choice cannot overwrite tabs until a window is selected", async () => {
    const e=await libraryPopup(), {document,window}=e;
    document.querySelector("#workspaces-tab").click();
    document.querySelector("#workspace-list .row-sync").click();
    document.querySelector("#chooser-review").click();
    assert.match(document.querySelector("#chooser-feedback").textContent,/Choose a destination and browser window/);
    assert.equal(e.calls.some(call=>call.action==="update-elsewhere"),false);
    document.querySelector("#target-item").value="2"; document.querySelector("#chooser-review").click();
    assert.match(document.querySelector("#chooser-confirm-text").textContent,/one-time update/);
    document.querySelector("#chooser-confirm-button").click(); for(let i=0;i<4;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="update-elsewhere").options)),{workspaceId:"focus",itemIndex:2,expectedRevision:"b",windowId:7});
    assert.match(document.querySelector("#status").textContent,/current sync destination stays the same/);
});

test("sync keeps the original source browser window if focus changes during confirmation", async () => {
    const e=await libraryPopup(), {document}=e;
    const sync=document.querySelector("#saved-browser-list .row-sync");
    assert.match(sync.getAttribute("aria-label"),/Research/);
    sync.click(); await tick();
    e.api.windows.getCurrent=async()=>({id:9,incognito:false});
    document.querySelector("#chooser-confirm-button").click(); await tick(); await tick();
    assert.equal(e.calls.find(call=>call.action==="update-elsewhere").options.windowId,7);
});

test("a separate extension popup uses the sole normal window without guessing among several", async () => {
    const e=await libraryPopup(), {document}=e;
    e.api.windows.getCurrent=async()=>({id:88,type:"popup",incognito:false});
    let windows=[{id:7,type:"normal",incognito:false}];
    e.api.windows.getAll=async options=>{assert.equal(options.populate,false);return windows;};
    document.querySelectorAll("#saved-browser-list .row-actions button")[1].click();
    for(let i=0;i<4;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="open-saved-in-current").options)),{savedBrowserId:"research",windowId:7,expectedRevision:"item-r"});
    windows=[{id:7,type:"normal"},{id:9,type:"normal"}];
    document.querySelectorAll("#saved-browser-list .row-actions button")[1].click();
    for(let i=0;i<3;i++) await tick();
    assert.equal(e.calls.filter(call=>call.action==="open-saved-in-current").length,1);
    assert.match(document.querySelector("#status").textContent,/non-private browser window/);
});

test("sync disables its action while resolving the current window and rejects duplicate clicks", async () => {
    const e=await libraryPopup(), {document}=e;
    let finish;
    e.api.windows.getCurrent=()=>new Promise(resolve=>{finish=resolve;});
    document.querySelector("#update").click();
    assert.equal(document.querySelector("#update").disabled,true);
    document.querySelector("#update").click();
    // The refresh that follows sync also checks the current window.
    e.api.windows.getCurrent=async()=>({id:7,incognito:false});
    finish({id:7,incognito:false});
    for(let i=0;i<4;i++) await tick();
    assert.equal(e.calls.filter(call=>call.action==="sync-current").length,1);
});

test("canceling destination selection keeps the current destination visible and can be reopened", async () => {
    const e=await libraryPopup(), {document,window}=e, select=document.querySelector("#destination");
    select.value="change"; select.dispatchEvent(new window.Event("change"));
    assert.equal(document.querySelector("#chooser").hidden,false);
    document.querySelector("#chooser-cancel").click();
    assert.equal(select.value,"current");
    assert.equal(select.querySelector("option[selected]").textContent,"Focus");
    select.value="change"; select.dispatchEvent(new window.Event("change"));
    assert.equal(document.querySelector("#chooser").hidden,false);
});

test("saving from a private window does not silently select another browser window", async () => {
    const e=await libraryPopup(), {document}=e;
    e.api.windows.getCurrent=async()=>({id:88,type:"normal",incognito:true});
    document.querySelector("#save-browser").click();
    for(let i=0;i<3;i++) await tick();
    assert.equal(document.querySelector("#save-browser-form").hidden,true);
    assert.match(document.querySelector("#status").textContent,/non-private browser window/);
    assert.equal(e.reads,0);
});

test("changing a live current destination requires confirmation before linking", async () => {
    const e=await libraryPopup(), {document,window}=e;
    e.data.liveSharing=true; e.status.live=true;
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"});
    await tick(); await tick();
    const current=document.querySelector("#destination"); current.value="change"; current.dispatchEvent(new window.Event("change"));
    const target=document.querySelector("#target-destination"); target.value="saved:research"; target.dispatchEvent(new window.Event("change"));
    document.querySelector("#chooser-review").click();
    assert.match(document.querySelector("#chooser-confirm-text").textContent,/Live updates may replace/);
    assert.equal(e.calls.some(call=>call.action==="link-current"),false);
    document.querySelector("#chooser-confirm-button").click();
    for(let i=0;i<4;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="link-current").options)),{savedBrowserId:"research",expectedRevision:"item-r",windowId:7});
});

test("recovering after a restart requires reviewing the open windows", async () => {
    const e=await libraryPopup({"open-guard-state":()=>({pending:true,sessionChanged:true})}), {document,window}=e;
    e.data.openHereGuard={id:"guard",sessionId:"old",windowId:7};
    e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"}); await tick(); await tick();
    assert.match(document.querySelector("#status").textContent,/restarted.*Review your open windows/);
    const current=document.querySelector("#destination"); current.value="change"; current.dispatchEvent(new window.Event("change"));
    const target=document.querySelector("#target-destination"); target.value="saved:research"; target.dispatchEvent(new window.Event("change"));
    document.querySelector("#chooser-review").click();
    assert.equal(document.querySelector("#chooser-confirm").hidden,false);
    assert.match(document.querySelector("#chooser-confirm-text").textContent,/Review all open browser windows/);
    assert.equal(e.calls.some(call=>call.action==="link-current"),false);
    document.querySelector("#chooser-confirm-button").click();
    for(let i=0;i<4;i++) await tick();
    assert.equal(e.calls.find(call=>call.action==="link-current").options.confirmInterruptedOpen,true);
});

test("opening a saved browser in a new window reports partial failures", async () => {
    const e=await libraryPopup({"open-saved-in-new":()=>({opened:1,failed:1,linked:true,destination:"Research",warning:"1 tab could not open. Review the tabs and choose a destination before syncing."})}), {document}=e;
    document.querySelector("#saved-browser-list .row-actions button").click();
    for(let i=0;i<5;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="open-saved-in-new").options)),{savedBrowserId:"research",expectedRevision:"item-r"});
    assert.match(document.querySelector("#status").textContent,/1 tab could not open/);
    assert.equal(document.querySelector("#status").classList.contains("error"),true);
    assert.equal(e.reads,0);
});

test("an older desktop asks for an update and keeps a way to open Window Warp", async () => {
    let old=true;
    const e=await libraryPopup({status:(_request,status)=>old ? {live:false,profiles:[],workspaces:[]} : {...status}}), {document}=e;
    assert.equal(document.querySelector("#connection").checked,true);
    assert.equal(document.querySelector("#library").hidden,true);
    assert.equal(document.querySelector("#upgrade-required").hidden,false);
    assert.match(document.querySelector("#status").textContent,/Update Window Warp/);
    document.querySelector("#upgrade-open-workspaces").click(); await tick();
    assert.equal(e.calls.some(call=>call.action==="open-workspaces"),true);
    old=false; e.api.runtime.onMessage.listeners[0]({event:"warp-live-updated"});
    await tick(); await tick();
    assert.equal(document.querySelector("#upgrade-required").hidden,true);
    assert.equal(document.querySelector("#library").hidden,false);
});

test("sync sends the destination shown when the user clicked", async () => {
    const e=await libraryPopup({"sync-current":(_request,status)=>{
        status.destination="Other"; status.destinationId="other";
        return {error:"The current sync destination changed. Review it and try again."};
    }}), {document}=e;
    document.querySelector("#update").click();
    for(let i=0;i<5;i++) await tick();
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.action==="sync-current").options)),{windowId:7,expectedDestinationId:"focus"});
    assert.match(document.querySelector("#status").textContent,/destination changed/);
    assert.match(document.querySelector("#destination").textContent,/Other/);
});
