// Real temporary Firefox extension/profile; no user profile is opened or changed.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {spawn,spawnSync} from "node:child_process";
import {fileURLToPath,pathToFileURL} from "node:url";
import {createServer} from "node:http";

export async function testFirefoxExtension({output,marker,native,fixtureWindow,invoke,until,checks,report,evaluate,click,input,wait,syncE2e=false,focusFixture}) {
    const desktop=path.resolve(path.dirname(fileURLToPath(import.meta.url)),"../..");
    const isolatedTool=path.join(desktop,"src-tauri/target/windows-validation/web-ext-tool/node_modules/web-ext/bin/web-ext.js");
    const tool=fs.existsSync(isolatedTool) ? isolatedTool : path.join(desktop,"node_modules/web-ext/bin/web-ext.js");
    const firefox=process.env.WARP_FIREFOX_BINARY || String.raw`C:\Program Files\Mozilla Firefox\firefox.exe`;
    assert.ok(fs.existsSync(tool),"Install the desktop dependencies or Mozilla web-ext in the isolated test tool directory first");
    assert.ok(fs.existsSync(firefox),"Firefox is required");
    const profile=path.join(output,"owned-firefox-extension-profile");fs.mkdirSync(profile);
    fs.writeFileSync(path.join(profile,"user.js"),[
        'user_pref("browser.shell.checkDefaultBrowser", false);',
        'user_pref("browser.startup.homepage_override.mstone", "ignore");',
        'user_pref("browser.startup.page", 0);',
        'user_pref("browser.aboutwelcome.enabled", false);',
        'user_pref("browser.sessionstore.interval", 1000);',
        'user_pref("datareporting.policy.dataSubmissionEnabled", false);'
    ].join("\n"));
    const pages=["one","two"].map(name=>path.join(output,`firefox-extension-${name}.html`));
    pages.forEach((file,index)=>fs.writeFileSync(file,`<!doctype html><title>${marker} Extension ${index+1}</title><p>Owned fixture</p>`));
    const urls=pages.map(page=>pathToFileURL(page).href);
    const extension=await invoke("prepare_extension",{browser:"firefox"});
    fs.writeFileSync(path.join(extension,"fixture-window.html"),`<!doctype html><title>${marker} Shared title</title>`);
    const bridge=await invoke("set_bridge_enabled",{enabled:true});
    const manifestFile=path.join(extension,"manifest.json"), newestManifest=fs.readFileSync(manifestFile,"utf8");
    const olderManifest=JSON.parse(newestManifest); olderManifest.version="0.1.0";
    fs.writeFileSync(manifestFile,JSON.stringify(olderManifest));
    const startup={enabled:true,pairing:bridge.pairingCode,profilePath:profile,profileName:"Owned Firefox extension profile"};
    await focusFixture();
    let progress={phase:"waiting"}, addTabRequested=false, extensionUpdateRequested=false, addAppTabRequested=false;
    let liveTestRequested=false, closeLiveTabRequested=false, stopLiveRequested=false, hotkeyRequested=false, hotkeyComplete=false, firefoxPopupResult=null, ownedNativeWindowId=null; const requestedSnapshots=[];
    const diagnostics=createServer((request,response)=>{
        if(request.method==="GET") { response.writeHead(200,{"Access-Control-Allow-Origin":"*","Content-Type":"application/json"}); response.end(JSON.stringify({addTabRequested,extensionUpdateRequested,addAppTabRequested,liveTestRequested,closeLiveTabRequested,stopLiveRequested,hotkeyRequested,hotkeyComplete,firefoxPopupResult,ownedNativeWindowId})); return; }
        let body=""; request.setEncoding("utf8"); request.on("data",chunk=>{body+=chunk;});
        request.on("end",()=>{try{progress=JSON.parse(body);if(progress.phase==="requested snapshot")requestedSnapshots.push(progress);if(progress.phase==="firefox popup result")firefoxPopupResult=progress;}catch{} response.writeHead(200,{"Access-Control-Allow-Origin":"*"});response.end("ok");});
    });
    await new Promise(resolve=>diagnostics.listen(0,"127.0.0.1",resolve));
    const diagnosticUrl=`http://127.0.0.1:${diagnostics.address().port}/`;
    // Drive the unmodified popup in a real Firefox extension window. The helper
    // only clicks its visible controls and reports the resulting feedback.
    fs.writeFileSync(path.join(extension,"fixture-popup.js"),`
        window.addEventListener('load',async()=>{
            const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
            const wait=async(read)=>{for(let i=0;i<600;i++){const value=read();if(value)return value;await sleep(100);}throw Error('Firefox popup sync timed out: '+document.body.innerText.slice(0,400));};
            const report=async result=>fetch(${JSON.stringify(diagnosticUrl)},{method:'POST',headers:{'Content-Type':'text/plain'},body:JSON.stringify({phase:'firefox popup result',...result})});
            try {
                await wait(()=>!document.querySelector('#connected').hidden && !document.querySelector('#update').disabled);
                document.querySelector('#update').click();
                const choice=await wait(()=>!document.querySelector('#chooser-confirm').hidden ? 'confirm' : /Synced tabs to/.test(document.querySelector('#status').textContent) ? 'direct' : null);
                if(choice==='confirm') document.querySelector('#chooser-confirm-button').click();
                await wait(()=>/Updated .* once|Synced tabs to/.test(document.querySelector('#status').textContent));
                document.querySelector('#workspaces-tab').click();
                const rowSync=await wait(()=>document.querySelector('#workspace-list .row-sync'));
                rowSync.click();
                await wait(()=>!document.querySelector('#chooser-confirm').hidden);
                document.querySelector('#chooser-confirm-button').click();
                await wait(()=>/Updated .* once/.test(document.querySelector('#status').textContent));
                await report({mode:choice,rowVerified:true,error:null});
            } catch(error) { await report({error:String(error)}); }
            window.close();
        });
    `);
    const popupFile=path.join(extension,"popup.html");
    fs.writeFileSync(popupFile,fs.readFileSync(popupFile,"utf8").replace("</body>",'<script src="fixture-popup.js"></script></body>'));
    // Test-only bootstrap supplies the pairing normally entered in the popup.
    // The production extension code is otherwise unchanged.
    fs.appendFileSync(path.join(extension,"background.js"),`\n(async()=>{
        const report=async phase=>{try{await fetch(${JSON.stringify(diagnosticUrl)},{method:"POST",headers:{"Content-Type":"text/plain"},body:JSON.stringify(phase)});}catch{}};
        const originalSnapshot=snapshot; let holdPollUntil=0;
        snapshot=async (...args)=>{if(args[0]==='poll' && Date.now()<holdPollUntil)return {live:false};const result=await originalSnapshot(...args);if(args[0]==='snapshot' && args[1]?.requestId && !result.error) await report({phase:'requested snapshot'});return result;};
        try {
        await report({phase:"loaded",version:api.runtime.getManifest().version});
        await new Promise(resolve=>setTimeout(resolve,5000));
        await api.storage.local.set(${JSON.stringify(startup)});
        const liveOn=await snapshot('set-live',{live:true});
        if(liveOn.error || !liveOn.live) throw Error('Could not enable Firefox live sharing: '+JSON.stringify(liveOn));
        await api.storage.local.set({liveSharing:true});
        const liveStatus=await snapshot('poll');
        if(!liveStatus.live) throw Error('Firefox live sharing did not stay enabled');
        await api.storage.local.set({liveSharing:false});
        const liveOff=await snapshot('set-live',{live:false});
        if(liveOff.error || liveOff.live) throw Error('Could not disable Firefox live sharing: '+JSON.stringify(liveOff));
        await report({phase:'live sharing disabled'});
        let fixtureSaved=false, fixtureWindowId=null;
        for(let attempt=0;attempt<120 && !fixtureSaved;attempt++) {
            const requests=await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json());
            const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
            const win=open.find(window=>!window.incognito && window.tabs?.some(tab=>tab.url?.includes('firefox-extension-one.html')));
            if(!requests.ownedNativeWindowId || !win) {await new Promise(resolve=>setTimeout(resolve,250));continue;}
            const choices=await snapshot('capture-candidates',{windowId:win.id});
            const selected=choices.candidates?.find(candidate=>candidate.id===requests.ownedNativeWindowId);
            if(!selected) {await new Promise(resolve=>setTimeout(resolve,250));continue;}
            const {id,pid,revision}=selected;
            const result=await snapshot('save-workspace',{name:'Owned Firefox extension workspace',windowId:win.id,makeCurrent:true,nativeWindow:{id,pid,revision}});
            if(result.error) throw Error('Could not save reviewed Firefox workspace: '+JSON.stringify(result));
            fixtureSaved=true; fixtureWindowId=win.id;
        }
        if(!fixtureSaved) throw Error('Could not select the owned Firefox window');
        let focusedBrowser = false, extraTabAdded = false, firstUpdateChecked = false, appTabAdded = false, popupStarted = false;
        let liveTabId = null, liveTabClosed = false, liveTestFinished = false;
        for(let i=0;i<240;i++){
            let status=await snapshot('status');
            const workspace=status.workspaces?.find(workspace=>workspace.name==='Owned Firefox extension workspace');
            const requests=await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json());
            if(workspace && !popupStarted){
                popupStarted=true;
                await api.windows.create({url:api.runtime.getURL('popup.html'),type:'popup',focused:true});
            }
            if(popupStarted && !requests.firefoxPopupResult){await new Promise(resolve=>setTimeout(resolve,500));continue;}
            if(requests.firefoxPopupResult?.error) throw Error('Firefox popup sync: '+requests.firefoxPopupResult.error);
            if(workspace && requests.liveTestRequested && liveTabId === null && !liveTestFinished){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>!window.incognito && window.tabs?.length>=2);
                if(win){
                    await snapshot('set-live',{live:true}); await api.storage.local.set({liveSharing:true});
                    await poll();
                    const tab=await api.tabs.create({windowId:win.id,url:'about:blank',active:false});
                    liveTabId=tab.id; await report({phase:'live tab opened'});
                }
            }
            if(liveTabId !== null && !liveTabClosed && requests.closeLiveTabRequested){
                await api.tabs.remove(liveTabId); liveTabClosed=true; await report({phase:'live tab closed'});
            }
            if(liveTabClosed && !liveTestFinished && requests.stopLiveRequested){
                await api.storage.local.set({liveSharing:false}); await snapshot('set-live',{live:false});
                liveTestFinished=true; await report({phase:'live test finished'});
            }
            if(workspace && !status.workspace && !extraTabAdded && (await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json())).addTabRequested){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>!window.incognito && window.tabs?.length>=2);
                if(win){await api.tabs.create({windowId:win.id,url:'about:blank',active:false});extraTabAdded=true;await report({phase:'extra tab ready'});}
            }
            if(workspace && !status.workspace && extraTabAdded && !firstUpdateChecked && (await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json())).extensionUpdateRequested){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>!window.incognito && window.tabs?.length>=3);
                if(!win) throw Error('The Firefox window for the workspace update is missing');
                const target=workspace.items[0];
                const updated=await snapshot('update',{workspaceId:workspace.id,itemIndex:target.index,expectedRevision:target.revision,windowId:win.id}); firstUpdateChecked=true;
                await report({phase:'new workspace update',error:updated.error || null,updated:updated.updated,workspace:workspace.name});
            }
            if(workspace && !status.workspace && firstUpdateChecked && !appTabAdded && (await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json())).addAppTabRequested){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>!window.incognito && window.tabs?.length>=3);
                if(win){
                    await api.tabs.create({windowId:win.id,url:'about:blank',active:false});
                    // Simulate an idle event page losing its ordinary timer.
                    // Only the extension alarm should wake the next poll.
                    if(polling) await polling;
                    clearTimeout(pollTimer);
                    // Model an older suspended add-on that cannot answer
                    // during Warp's original eight-second request window.
                    holdPollUntil=Date.now()+18000;
                    await api.alarms.create('connection',{delayInMinutes:0.1,periodInMinutes:0.1});
                    appTabAdded=true;await report({phase:'app refresh tab ready'});
                }
            }
            if(workspace && !status.workspace && !focusedBrowser){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>!window.incognito && window.tabs?.length>=2);
                if(win){await api.windows.update(win.id,{focused:true});focusedBrowser=true;status=await snapshot('status');}
            }
            if(status.workspace && workspace && requests.hotkeyRequested){
                const open=await api.windows.getAll({populate:true,windowTypes:["normal"]});
                const win=open.find(window=>window.id===fixtureWindowId && !window.incognito && window.tabs?.length>=2);
                if(!win) throw Error("The original Firefox window was not found");
                const contents=await snapshot('get-workspace-items',{workspaceId:workspace.id});
                if(contents.error || !contents.items?.some(item=>item.browser?.tabs?.length>=2)) throw Error('Could not inspect saved workspace tabs: '+JSON.stringify(contents));
                const target=workspace.items[0];
                const direct=await snapshot('update-elsewhere',{workspaceId:workspace.id,itemIndex:target.index,expectedRevision:target.revision,windowId:win.id});
                if(direct.error || direct.updated!==1) throw Error('Could not sync directly to the Firefox workspace: '+JSON.stringify(direct));
                // The restored Firefox window may overlap the original exactly.
                // Move only this fixture window so its privacy-preserving native
                // choice has an identifiable position.
                await api.windows.update(win.id,{state:'normal',left:37,top:43,width:811,height:633});
                await new Promise(resolve=>setTimeout(resolve,750));
                const choices=await snapshot('capture-candidates',{windowId:win.id});
                const matches=(choices.candidates || []).filter(candidate=>candidate.id===requests.ownedNativeWindowId);
                if(matches.length!==1) throw Error('Could not identify the owned Firefox desktop window: '+JSON.stringify(choices));
                const {id,pid,revision}=matches[0];
                const saved=await snapshot('save-browser',{name:'Owned Firefox saved browser',windowId:win.id,makeCurrent:false,nativeWindow:{id,pid,revision}});
                if(saved.error) throw Error('Could not save the Firefox browser: '+JSON.stringify(saved));
                const savedStatus=await snapshot('status');
                const savedEntry=savedStatus.savedBrowsers?.find(browser=>browser.name==='Owned Firefox saved browser');
                if(!savedEntry) throw Error('The saved Firefox browser is missing from the extension library');
                const savedUpdate=await snapshot('update-elsewhere',{savedBrowserId:savedEntry.id,expectedRevision:savedEntry.itemRevision,windowId:win.id});
                if(savedUpdate.error || savedUpdate.updated!==1) throw Error('Could not sync the saved Firefox browser: '+JSON.stringify(savedUpdate));
                const linked=await snapshot('link-current',{savedBrowserId:savedEntry.id,expectedRevision:savedUpdate.itemRevision,windowId:win.id});
                if(linked.error) throw Error('Could not link the saved Firefox browser: '+JSON.stringify(linked));
                const hotkeyTab=await api.tabs.create({windowId:win.id,url:'about:blank',active:false});
                holdPollUntil=Date.now()+2500;
                await report({phase:'hotkey ready',savedBrowserId:savedEntry.id});
                let hotkeyFinished=false;
                for(let j=0;j<240;j++){
                    if((await fetch(${JSON.stringify(diagnosticUrl)}).then(response=>response.json())).hotkeyComplete){hotkeyFinished=true;break;}
                    await new Promise(resolve=>setTimeout(resolve,500));
                }
                if(!hotkeyFinished) throw Error('The sync shortcut test did not finish');
                await api.tabs.remove(hotkeyTab.id);
                const shared=api.runtime.getURL("fixture-window.html");
                await api.tabs.create({windowId:win.id,url:shared,active:true});
                const extra=await api.windows.create({url:shared,type:"normal"});
                await report({phase:"two windows created"});
                await api.tabs.create({windowId:win.id,url:"about:blank",active:false});
                for(let j=0;j<40;j++){
                    await new Promise(r=>setTimeout(r,500));
                    const latest=(await snapshot('status')).workspaces.find(item=>item.id===workspace.id);
                    const current=latest.items[0];
                    const updated=await snapshot('update',{workspaceId:workspace.id,itemIndex:current.index,expectedRevision:current.revision,windowId:win.id});
                    if(updated.error) await report({phase:"automatic update",error:updated.error});
                    if(!updated.error){
                        await api.tabs.create({windowId:win.id,url:"about:blank",active:false});
                        const refreshed=(await snapshot('status')).workspaces.find(item=>item.id===workspace.id).items[0];
                        const manual=await snapshot('update',{workspaceId:workspace.id,itemIndex:refreshed.index,expectedRevision:refreshed.revision,windowId:win.id});
                        await report({phase:"manual update",error:manual.error || null,liveToggleVerified:true,directSyncVerified:true,savedBrowserSyncVerified:true});
                        if(!manual.error){await api.windows.remove(extra.id);await snapshot('disconnect');await api.storage.local.set({enabled:false});}
                        break;
                    }
                }
                break;
            }
            await new Promise(r=>setTimeout(r,500));
        }
        } catch(error) { await report({phase:"extension error",error:String(error)}); }
    })();\n`);
    const roaming=path.join(output,"firefox-extension-roaming"),local=path.join(output,"firefox-extension-local");
    fs.mkdirSync(roaming);fs.mkdirSync(local);
    const log=fs.openSync(path.join(output,"firefox-extension.log"),"w");
    const child=spawn(process.execPath,[tool,"run","--no-input","--no-reload","--no-config-discovery",`--source-dir=${extension}`,`--firefox=${firefox}`,`--firefox-profile=${profile}`,"--keep-profile-changes",...urls.map(url=>`--start-url=${url}`)],{windowsHide:true,env:{...process.env,APPDATA:roaming,LOCALAPPDATA:local,MOZ_NO_REMOTE:"1"},stdio:["ignore",log,log]});
    const errors=[];
    try {
        await until(()=>progress,value=>value.phase==="loaded" && value.version==="0.1.0","older Firefox test extension loads",30000);
        fs.writeFileSync(manifestFile,newestManifest);
        await until(()=>progress,value=>value.phase==="loaded" && value.version===JSON.parse(newestManifest).version,"managed Firefox extension reloads to the prepared version",45000);
        checks.push("managed Firefox extension reloads itself after Window Warp prepares a newer version");
        await until(()=>invoke("bridge_status"),value=>value.firefoxConnected,"Firefox extension connected",45000);
        await until(()=>progress,value=>value.phase==='live sharing disabled','Firefox live sharing disabled',30000);
        const owned=await until(()=>invoke('get_windows'),windows=>windows.some(window=>window.title.includes(marker) && window.appId.toLowerCase()==='firefox.exe'),'owned Firefox desktop window',30000);
        ownedNativeWindowId=owned.find(window=>window.title.includes(marker) && window.appId.toLowerCase()==='firefox.exe').id;
        await click('#show-workspaces');
        const saved=await until(()=>invoke('get_workspaces'),store=>store.profiles.length===1,'Firefox workspace saved',30000);
        const capture=saved.profiles[0];
        const popupResult=await until(()=>firefoxPopupResult,Boolean,'real Firefox popup sync',90000);
        assert.equal(popupResult.error,null,popupResult.error || 'Firefox popup sync failed');
        assert.equal(popupResult.rowVerified,true,'the Firefox workspace row can sync after confirmation');
        checks.push('the real Firefox popup syncs through current and workspace row actions');
        assert.equal(capture.items.length,1);
        const item=capture.items[0], expected=item.browser.tabs.map(tab=>tab.url).sort();
        assert.deepEqual(expected,urls.slice().sort());
        assert.equal(path.resolve(item.browser.profilePath).toLowerCase(),path.resolve(profile).toLowerCase());
        const originalWindow={id:item.window.id,pid:item.window.pid};
        const current=await until(async()=>{try{return await invoke("current_workspace_tabs",{profile:capture,desktopId:null});}catch(error){if(String(error).includes("Browser links changed while syncing"))return null;throw error;}},value=>value?.updates?.[0]?.browser?.tabs.length===2,"linked Firefox snapshot and profile",30000);
        await until(()=>requestedSnapshots.length,count=>count>0,'on-demand Firefox tab snapshot',10000);
        assert.deepEqual(current.updates[0].browser.tabs.map(tab=>tab.url).sort(),urls.slice().sort());
        assert.equal(path.resolve(current.updates[0].browser.profilePath).toLowerCase(),path.resolve(profile).toLowerCase());
        checks.push("creating a Firefox workspace from the reviewed extension window saves both tab URLs");
        liveTestRequested=true;
        await until(()=>progress,value=>value.phase==='live tab opened','Firefox live tab opens',30000);
        await until(()=>invoke('get_workspaces'),store=>store.profiles[0]?.items[0]?.browser?.tabs.length===3,'Firefox live sharing saves a newly opened tab',30000);
        closeLiveTabRequested=true;
        await until(()=>progress,value=>value.phase==='live tab closed','Firefox live tab closes',30000);
        await until(()=>invoke('get_workspaces'),store=>store.profiles[0]?.items[0]?.browser?.tabs.length===2,'Firefox live sharing saves the closed tab',30000);
        stopLiveRequested=true;
        await until(()=>progress,value=>value.phase==='live test finished','Firefox live sharing is off again',30000);
        checks.push("Firefox live sharing saves opened and closed tabs to the workspace captured for that window");
        addTabRequested=true;
        await until(()=>progress,value=>value.phase==='extra tab ready','third Firefox tab opens',30000);
        assert.equal((await invoke('get_workspaces')).profiles[0].items[0].browser.tabs.length,2,'live sharing is off');
        extensionUpdateRequested=true;
        const firstUpdate=await until(()=>progress,value=>value.phase==='new workspace update','extension updates a newly saved workspace',30000);
        assert.equal(firstUpdate.error,null,JSON.stringify(firstUpdate));
        assert.equal(firstUpdate.updated,1);
        assert.equal(firstUpdate.workspace,'Owned Firefox extension workspace');
        await until(()=>invoke('get_workspaces'),store=>store.profiles[0]?.items[0]?.browser?.tabs.length===3,'extension saves the third tab',30000);
        checks.push("Firefox extension updates a selected saved workspace without opening it or enabling live sharing");
        addAppTabRequested=true;
        await until(()=>progress,value=>value.phase==='app refresh tab ready','fourth Firefox tab opens',30000);
        const snapshotsBeforeRefresh=requestedSnapshots.length;
        await focusFixture();
        const appWindow = await native('app_window');
        const switched = syncE2e ? false : await native('switch_fixture_desktop',{window:fixtureWindow});
        try {
            if (switched) {
                await invoke('show_editor',{appMatch:null});
                await until(()=>native('app_on_current_desktop',{window:appWindow}),Boolean,'Warp opens on the second desktop',10000);
            }
            const refreshStarted=Date.now();
            await click('[data-action="refresh-tabs"]');
            await wait("document.querySelector('.workspace-card-status').textContent.includes('Waiting for the browser')",'idle browser update is visible',10000);
            assert.equal(await evaluate("document.querySelector('#capture-workspace').disabled"),false,'other workspace actions stay available');
            const refreshed=await until(()=>invoke('get_workspaces'),store=>store.profiles[0]?.items[0]?.browser?.tabs.length===4,'one-click saved Firefox tab update',30000);
            assert.ok(Date.now()-refreshStarted>=8000,'the update survives the old request timeout');
            await until(()=>requestedSnapshots.length,count=>count>snapshotsBeforeRefresh,'Firefox alarm delivers the on-demand request',10000);
            assert.ok(refreshed.profiles[0].items[0].browser.tabs.some(tab=>tab.url==='about:blank'));
            checks.push(switched ? "one click refreshes Firefox tabs from another desktop with live sharing off" : "one click refreshes Firefox tabs in a saved workspace with live sharing off");
            if (!switched) report.skipped.push("Cross-desktop Firefox update requires an adjacent virtual desktop");
        } finally {
            if (switched) {
                await native('switch_fixture_desktop',{window:fixtureWindow,restore:true});
                await invoke('show_editor',{appMatch:null});
            }
        }
        await focusFixture();
        const opened=await invoke("restore_workspace",{id:capture.id});
        assert.equal(opened[0].restored,true,JSON.stringify(opened));
        assert.equal(opened[0].launched,true,'unverified existing Firefox windows do not suppress opening the saved tabs');
        assert.ok(!opened[0].warning?.includes("desktop association"),JSON.stringify(opened));
        hotkeyRequested=true;
        const ready=await until(()=>progress,value=>value.phase==='hotkey ready','linked Firefox for the sync shortcut',60000);
        const beforeBrowser=(await invoke('get_saved_browsers')).profiles.find(profile=>profile.id===ready.savedBrowserId);
        assert.ok(beforeBrowser,'the linked saved browser exists');
        const beforeTabs=beforeBrowser.items[0].browser.tabs.length;
        await invoke('set_enabled',{enabled:true});
        await native('hold_start',{key:0x85,window:fixtureWindow});
        try { await native('key_up',{keys:[0x85]}); await native('held_tap',{key:0x85}); }
        finally { await native('key_up').catch(()=>{}); }
        await until(()=>invoke('current_sync_notice'),notice=>notice?.phase==='progress' && /browser/i.test(notice.message),'browser sync progress',10000);
        const shown=await until(()=>native('sync_notice_state'),state=>state.visible,'visible browser sync notice',10000);
        assert.equal(shown.foreground,false,'the sync notice does not steal focus');
        assert.ok(shown.width>=250 && shown.width<1200 && shown.height>=50 && shown.height<300,'the notice stays compact');
        const browserDone=await until(()=>invoke('current_sync_notice'),notice=>notice?.phase==='success' && /Tabs synced/.test(notice.message),'browser sync result',30000);
        const browserAfter=(await invoke('get_saved_browsers')).profiles.find(profile=>profile.id===ready.savedBrowserId);
        assert.equal(browserAfter.items[0].browser.tabs.length,beforeTabs+1,'double press saves the extra Firefox tab');
        assert.notEqual(browserDone.id,null);
        checks.push('double press shows progress, syncs the explicitly linked Firefox window, and reports success without taking focus');

        await evaluate("window.__syncCaptureStages=[];window.__syncCaptureItems=[];window.addEventListener('warp-workspace-request',event=>{if(event.detail.action==='update-workspace'){window.__syncCaptureStages.push(event.detail.capturing);if(!event.detail.capturing)window.__syncCaptureItems=event.detail.capture.profile.items;}})");
        await native('hold_start',{key:0x85,window:fixtureWindow});
        try { await native('key_up'); } finally { await native('key_up').catch(()=>{}); }
        await until(()=>invoke('current_sync_notice'),notice=>notice?.id!==browserDone.id && notice.phase==='review','workspace review notice',30000);
        await wait("window.__syncCaptureStages.includes(false)",'workspace capture completed',30000);
        await wait("!document.querySelector('#workspace-hotkey-choice').hidden",'workspace review choice',10000);
        await evaluate(`(()=>{const picker=document.querySelector('#workspace-hotkey-target');picker.value=${JSON.stringify(capture.id)};picker.dispatchEvent(new Event('change',{bubbles:true}));})()`);
        await click('#workspace-hotkey-update');
        await wait("!document.querySelector('#workspace-editor').hidden",'workspace review draft');
        const retained=await evaluate(`(()=>{let count=0;for(const card of document.querySelectorAll('.workspace-item')){const captured=window.__syncCaptureItems[Number(card.dataset.index)];const keep=captured?.window?.id===${JSON.stringify(originalWindow.id)} && captured.window.pid===${originalWindow.pid};const box=card.querySelector('.include-window');box.checked=keep;box.dispatchEvent(new Event('change',{bubbles:true}));if(keep)count++;}return count;})()`);
        assert.equal(retained,1,'only the owned Firefox window will be saved');
        await click('#save-workspace');
        await wait("!document.querySelector('#workspace-replace-saved').hidden",'confirm workspace replacement');
        await click('#workspace-replace-confirm');
        await until(()=>invoke('current_sync_notice'),notice=>notice?.phase==='success' && /Workspace synced/.test(notice.message),'workspace sync result',30000);
        assert.equal((await invoke('get_workspaces')).profiles[0].items.length,1);
        checks.push('single press shows a review notification and a success notification only after the owned workspace is saved');
        hotkeyComplete=true;
        const updated=await until(()=>invoke("get_workspaces"),store=>store.profiles[0]?.items[0]?.browser?.tabs.length===7,"automatic and manual Firefox workspace updates",60000);
        const updatedUrls=updated.profiles[0].items[0].browser.tabs.map(tab=>tab.url);
        await until(()=>progress,value=>value.liveToggleVerified===true,"Firefox per-profile live controls",10000);
        assert.equal(progress.directSyncVerified,true,"Firefox can inspect workspace contents and sync directly to its workspace browser entry");
        assert.equal(progress.savedBrowserSyncVerified,true,"Firefox can sync directly to a standalone saved browser");
        assert.equal(updatedUrls.filter(url=>url==="about:blank").length,4);
        assert.ok(urls.every(url=>updatedUrls.includes(url)));
        assert.ok(updatedUrls.some(url=>url.startsWith("moz-extension:") && url.endsWith("/fixture-window.html")));
        await until(async()=>{try{return await invoke("current_workspace_tabs",{profile:capture,desktopId:null});}catch(error){if(String(error).includes("Browser links changed while syncing"))return null;throw error;}},value=>value?.updates?.length===0,"disabled Firefox extension clears its snapshot",30000);
        const remaining=(await invoke("get_windows")).filter(window=>window.pid===originalWindow.pid && window.title.includes(marker));
        assert.ok(remaining.some(window=>window.id===originalWindow.id),'the originally captured Firefox window remains open');
        checks.push("real Firefox extension identifies its profile automatically, updates the selected workspace with similarly titled windows present, and clears its snapshot when disabled");
        checks.push("real Firefox extension reads workspace contents and syncs both workspace and standalone saved browsers");
        report.firefoxExtension={ownedProfile:true,tabCount:urls.length+5,popupMode:popupResult.mode};
    } catch(error) {errors.push(new Error(`${error.stack || error}\nExtension progress: ${JSON.stringify(progress)}`));}
    finally {
        if(child.exitCode===null) {
            spawnSync("taskkill.exe",["/PID",String(child.pid),"/T","/F"],{windowsHide:true,stdio:"ignore"});
            await Promise.race([new Promise(resolve=>child.once("exit",resolve)),new Promise(resolve=>setTimeout(resolve,5000))]);
        }
        // web-ext may leave Firefox detached from its process tree. Close only
        // Firefox processes still using this fixture's unique profile directory.
        const closeFixture=`
            $profile = [IO.Path]::GetFullPath($env:WARP_OWNED_FIREFOX_PROFILE)
            if (-not $profile.EndsWith('\\owned-firefox-extension-profile', [StringComparison]::OrdinalIgnoreCase)) { exit 2 }
            Get-CimInstance Win32_Process -Filter "Name = 'firefox.exe'" | ForEach-Object {
                if ($_.CommandLine -and $_.CommandLine.Contains($profile) -and $_.CommandLine.Contains('-start-debugger-server')) {
                    $current = Get-CimInstance Win32_Process -Filter "ProcessId = $($_.ProcessId)"
                    if ($null -ne $current -and $current.CreationDate -eq $_.CreationDate -and $current.CommandLine -eq $_.CommandLine) {
                        Stop-Process -Id $_.ProcessId -ErrorAction Stop
                    }
                }
            }`;
        const cleanup=spawnSync("powershell.exe",["-NoProfile","-NonInteractive","-Command",closeFixture],{windowsHide:true,env:{...process.env,WARP_OWNED_FIREFOX_PROFILE:profile},encoding:"utf8"});
        if(cleanup.status!==0) errors.push(new Error("Could not close the isolated Firefox profile: "+cleanup.stderr));
        try {await invoke("set_bridge_enabled",{enabled:false});} catch(error) {errors.push(error);}
        await new Promise(resolve=>diagnostics.close(resolve));
        fs.closeSync(log);
    }
    if(errors.length)throw new AggregateError(errors,"Firefox extension acceptance failed:\n"+errors.map(error=>String(error.stack || error)).join("\n"));
}
