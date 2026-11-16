import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import {parseHTML} from "linkedom";

const html=fs.readFileSync(new URL("../ui/index.html",import.meta.url),"utf8");
const source=["browser-kinds.js","browser-sessions.js"].map(file=>fs.readFileSync(new URL(`../ui/${file}`,import.meta.url),"utf8")).join("\n");
const tick=()=>new Promise(resolve=>setImmediate(resolve));
const browser=(kind,url)=>({kind,profilePath:"",profileName:"",tabs:[{url,title:""}],activeTab:1});
const item=(label,kind,url)=>({label,window:{title:label,appId:kind==="firefox"?"firefox.exe":"chrome.exe"},browser:browser(kind,url)});
const defaultWorkspace={id:"work",name:"Work",items:[item("Work Firefox","firefox","https://old.test/")]};

async function fixture(workspaces=[defaultWorkspace], options={}) {
    const {window,document}=parseHTML(html), calls=[];
    let savedReads=0, hotkeyCalls=0;
    let saved={version:1,profiles:[{id:"saved",name:"Research tabs",platform:"windows",items:[item("Research Chrome","chromium","https://new.test/")]}]};
    window.WarpErrorTimer={set(element,text,{error}){element.textContent=text;element.hidden=!text;element.classList.toggle("error",error);}};
    window.__TAURI__={core:{async invoke(command,args){
        calls.push({command,args});
        if(command==="get_saved_browsers") { if(++savedReads>1 && options.savedGate) await options.savedGate; return structuredClone(saved); }
        if(command==="get_workspaces") return {version:1,profiles:(await workspaces).map(workspace=>({items:[],...workspace}))};
        if(command==="refresh_saved_browser") {
            if(options.refreshGate) await options.refreshGate;
            if(options.refreshError) throw new Error("Browser unavailable");
            return {profile:structuredClone(saved.profiles[0]),refreshed:options.refreshed !== false};
        }
        if(command==="sync_last_linked_browser") {
            const index=hotkeyCalls++;
            if(options.hotkeyGate) await options.hotkeyGate;
            if(options.hotkeyError) throw new Error(options.hotkeyError);
            return options.hotkeyDestinations?.[index] || options.hotkeyDestination || null;
        }
        if(command==="finish_sync_notice") return;
        if(command==="restore_saved_browser") return options.restoreResults || [{restored:true}];
        if(command==="delete_saved_browser") {
            if(options.deleteGate) await options.deleteGate;
            if(options.deleteError) throw new Error(options.deleteError);
            saved.profiles=[];return structuredClone(saved);
        }
        if(command==="edit_saved_browser") {
            if (options.editError) throw new Error(options.editError);
            if (JSON.stringify(args.expected) !== JSON.stringify(saved.profiles[0])) throw new Error("This saved browser changed. Reopen it to keep the latest tabs.");
            saved.profiles[0].name=args.name; saved.profiles[0].items[0].browser.tabs=structuredClone(args.tabs); saved.profiles[0].items[0].browser.activeTab=args.activeTab;
            return structuredClone(saved);
        }
        if(command==="add_saved_browser_to_workspace") {
            if(options.addGate) await options.addGate;
            if(options.addError) throw new Error(options.addError);
            return {};
        }
        throw new Error(`Unexpected ${command}`);
    }}};
    vm.runInNewContext(source,{window,document});
    document.querySelector("#show-workspaces").click(); await tick();
    const click=async label=>{const element=[...document.querySelectorAll("#saved-browser-list button")].find(button=>button.textContent===label);assert.ok(element,`Missing ${label}`);element.click();await tick();await tick();};
    const press=async selector=>{const element=document.querySelector(selector);assert.ok(element,`Missing ${selector}`);element.click();await tick();await tick();};
    return {window,document,calls,click,press,replaceSaved:value=>{saved=structuredClone(value);}};
}

test("saved browsers expand to show tabs and remain expanded after a live refresh",async()=>{
    const e=await fixture();
    assert.equal(e.document.querySelector(".saved-browser-preview").hidden,true);
    await e.press(".saved-browser-description");
    assert.equal(e.document.querySelector(".saved-browser-description").getAttribute("aria-expanded"),"true");
    assert.match(e.document.querySelector(".saved-browser-preview").textContent,/https:\/\/new\.test\//);
    assert.equal(e.calls.some(call=>["restore_saved_browser","add_saved_browser_to_workspace"].includes(call.command)),false);
    e.replaceSaved({version:1,profiles:[{id:"saved",name:"Research tabs",platform:"windows",items:[item("Research Chrome","chromium","https://changed.test/")]}]});
    e.window.dispatchEvent(new e.window.Event("warp-saved-browsers-updated")); await tick(); await tick();
    assert.equal(e.document.querySelector(".saved-browser-preview").hidden,false);
    assert.match(e.document.querySelector(".saved-browser-preview").textContent,/https:\/\/changed\.test\//);
    await e.press(".saved-browser-description");
    assert.equal(e.document.querySelector(".saved-browser-preview").hidden,true);
});

test("an extension edit request opens the selected saved browser without replacing a draft",async()=>{
    const e=await fixture();
    const edit=()=>e.window.dispatchEvent(new e.window.CustomEvent("warp-edit-saved-browser",{detail:"saved"}));
    edit(); await tick(); await tick();
    assert.equal(e.document.querySelector("#saved-browser-editor").hasAttribute("open"),true);
    assert.equal(e.document.querySelector("#saved-browser-editor-name").value,"Research tabs");
    e.document.querySelector("#saved-browser-editor-name").value="Unsaved draft";
    edit(); await tick();
    assert.equal(e.document.querySelector("#saved-browser-editor-name").value,"Unsaved draft");
    assert.match(e.document.querySelector("#saved-browser-editor-status").textContent,/Finish or cancel/);
});

test("saved browser sync uses its identified live window and reports the result",async()=>{
    const e=await fixture();
    const notices=[];
    e.window.addEventListener("warp-sync-complete", event=>notices.push(event.detail.message));
    await e.press('[data-action="sync"]');
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.command==="refresh_saved_browser").args)),{id:"saved"});
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/Synced Research tabs/);
    assert.deepEqual(notices,["Synced Research tabs."]);
});

test("saved browser sync explains an unmatched browser and permits retry",async()=>{
    const e=await fixture(undefined,{refreshed:false});
    const notices=[];
    e.window.addEventListener("warp-sync-complete", event=>notices.push(event.detail.message));
    await e.press('[data-action="sync"]');
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/extension/);
    assert.equal(e.document.querySelector("#saved-browser-status").classList.contains("error"),true);
    assert.equal(e.document.querySelector('[data-action="sync"]').disabled,false);
    assert.deepEqual(notices,[]);
});

test("saved browser sync ignores duplicate presses while a capture is running",async()=>{
    let finish;
    const refreshGate=new Promise(resolve=>{finish=resolve;});
    const e=await fixture(undefined,{refreshGate});
    const sync=e.document.querySelector('[data-action="sync"]');
    sync.click(); sync.click(); await tick();
    assert.equal(e.calls.filter(call=>call.command==="refresh_saved_browser").length,1);
    assert.equal(sync.disabled,true);
    finish(); await tick(); await tick();
    assert.equal(e.document.querySelector('[data-action="sync"]').disabled,false);
});

test("browser sync shortcut saves the last linked destination and announces success",async()=>{
    const e=await fixture(undefined,{hotkeyDestination:"Research tabs"});
    const notices=[];
    e.window.addEventListener("warp-sync-complete", event=>notices.push(event.detail.message));
    e.window.dispatchEvent(new e.window.CustomEvent("warp-browser-sync-request",{detail:{noticeId:12}}));
    await tick(); await tick();
    assert.equal(e.calls.filter(call=>call.command==="sync_last_linked_browser").length,1);
    assert.deepEqual(notices,["Synced Research tabs."]);
    assert.equal(e.calls.find(call=>call.command==="finish_sync_notice").args.phase,"success");
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/Synced Research tabs/);
});

test("browser sync shortcut offers a saved browser when there is no link",async()=>{
    const e=await fixture();
    e.window.dispatchEvent(new e.window.CustomEvent("warp-browser-sync-request",{detail:{noticeId:13}}));
    await tick(); await tick();
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/No linked browser/);
    assert.equal(e.calls.find(call=>call.command==="finish_sync_notice").args.phase,"review");
    assert.equal(e.document.querySelector('[data-action="sync"]').getAttribute("aria-label"),"Sync tabs for Research tabs");
});

test("browser sync shortcut reports failure and does not announce success",async()=>{
    const e=await fixture(undefined,{hotkeyError:"The linked browser is unavailable."});
    const notices=[];
    e.window.addEventListener("warp-sync-complete", event=>notices.push(event.detail.message));
    e.window.dispatchEvent(new e.window.CustomEvent("warp-browser-sync-request",{detail:{noticeId:14}}));
    await tick(); await tick();
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/unavailable/);
    assert.deepEqual(notices,[]);
    assert.equal(e.calls.find(call=>call.command==="finish_sync_notice").args.phase,"error");
});

test("repeated shortcut presses sync again so the latest link and tabs are used",async()=>{
    let release;
    const hotkeyGate=new Promise(resolve=>{release=resolve;});
    const e=await fixture(undefined,{hotkeyDestinations:["Research tabs","Later tabs"],hotkeyGate});
    const send=id=>e.window.dispatchEvent(new e.window.CustomEvent("warp-browser-sync-request",{detail:{noticeId:id}}));
    send(20); await tick(); send(21); await tick();
    assert.equal(e.calls.filter(call=>call.command==="sync_last_linked_browser").length,1);
    release(); await tick(); await tick(); await tick();
    assert.equal(e.calls.filter(call=>call.command==="sync_last_linked_browser").length,2);
    const result=e.calls.filter(call=>call.command==="finish_sync_notice").at(-1);
    assert.equal(result.args.id,21);
    assert.equal(result.args.phase,"success");
    assert.match(result.args.message,/Later tabs/);
});

test("browser sync shortcut explains an open edit inside that editor",async()=>{
    const e=await fixture();
    await e.press('[data-action="edit"]');
    e.window.dispatchEvent(new e.window.CustomEvent("warp-browser-sync-request"));
    await tick();
    assert.match(e.document.querySelector("#saved-browser-editor-status").textContent,/Finish or cancel/);
    assert.equal(e.calls.some(call=>call.command==="sync_last_linked_browser"),false);
});

test("a single workspace opens a browser-and-URLs chooser before adding",async()=>{
    const e=await fixture();
    await e.click("Open");
    assert.deepEqual(JSON.parse(JSON.stringify(e.calls.find(call=>call.command==="restore_saved_browser").args)),{id:"saved"});
    await e.click("Add to workspace");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),true);
    assert.match(e.document.querySelector("#saved-browser-source-content").textContent,/https:\/\/new\.test\//);
    assert.match(e.document.querySelector("#saved-browser-targets").textContent,/https:\/\/old\.test\//);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
    assert.equal(e.document.querySelector("#saved-browser-replace").disabled,false);
    await e.press("#saved-browser-new");
    const request=e.calls.find(call=>call.command==="add_saved_browser_to_workspace");
    assert.equal(request.args.browserId,"saved"); assert.equal(request.args.workspaceId,"work");
    assert.equal(request.args.target,null);
    assert.equal(request.args.expectedSource.tabs[0].url,"https://new.test/");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),false);
});

test("a failed open keeps the sync-destination warning visible",async()=>{
    const e=await fixture([defaultWorkspace],{restoreResults:[{restored:false,error:"Browser unavailable.",warning:"Browser sync destinations were cleared."}]});
    await e.click("Open");
    assert.match(e.document.body.textContent,/Browser unavailable\..*Browser sync destinations were cleared\./);
});

test("Replace tabs immediately updates the selected existing browser",async()=>{
    const e=await fixture(); await e.click("Add to workspace");
    await e.press("#saved-browser-replace");
    const target=e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target;
    assert.equal(target.index,0); assert.equal(target.mode,"replace");
    assert.equal(target.expected.browser.tabs[0].url,"https://old.test/");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),false);
});

test("Ctrl+Shift+A appends to the selected existing browser",async()=>{
    const e=await fixture(); await e.click("Add to workspace");
    const event=new e.window.Event("keydown",{bubbles:true,cancelable:true});
    for(const [key,value] of Object.entries({key:"A",altKey:false,ctrlKey:true,shiftKey:true,metaKey:false,repeat:false})) Object.defineProperty(event,key,{value});
    e.document.querySelector("#saved-browser-destination").dispatchEvent(event); await tick(); await tick();
    const target=e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target;
    assert.equal(target.mode,"append"); assert.equal(target.index,0); assert.equal(event.defaultPrevented,true);
});

test("Ctrl+Shift+N adds a new browser when no target exists",async()=>{
    const e=await fixture([{id:"work",name:"Work",items:[]}]); await e.click("Add to workspace");
    assert.equal(e.document.querySelector("#saved-browser-new").disabled,false,"an empty workspace can receive its first browser");
    const event=new e.window.Event("keydown",{bubbles:true,cancelable:true});
    for(const [key,value] of Object.entries({key:"N",altKey:false,ctrlKey:true,shiftKey:true,metaKey:false,repeat:false})) Object.defineProperty(event,key,{value});
    e.document.querySelector("#saved-browser-destination").dispatchEvent(event); await tick(); await tick();
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target,null);
    assert.equal(event.defaultPrevented,true);
});

test("Ctrl+Shift+R immediately replaces tabs without Alt",async()=>{
    const e=await fixture(); await e.click("Add to workspace");
    const event=new e.window.Event("keydown",{bubbles:true,cancelable:true});
    for(const [key,value] of Object.entries({key:"R",altKey:false,ctrlKey:true,shiftKey:true,metaKey:false,repeat:false})) Object.defineProperty(event,key,{value});
    e.document.querySelector("#saved-browser-destination").dispatchEvent(event); await tick(); await tick();
    assert.equal(event.defaultPrevented,true);
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target.mode,"replace");
});

test("a pending replacement cannot be submitted twice",async()=>{
    let release; const addGate=new Promise(resolve=>{release=resolve;});
    const e=await fixture([defaultWorkspace],{addGate}); await e.click("Add to workspace");
    await e.press("#saved-browser-replace"); await e.press("#saved-browser-replace");
    assert.equal(e.calls.filter(call=>call.command==="add_saved_browser_to_workspace").length,1);
    assert.equal(e.document.querySelector("#saved-browser-replace").disabled,true);
    release(); await tick(); await tick();
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),false);
});

test("clicking anywhere on a browser tile selects it for replacement",async()=>{
    const workspace={...defaultWorkspace,items:[...defaultWorkspace.items,item("Second Chrome","chromium","https://second.test/")]};
    const e=await fixture([workspace]); await e.click("Add to workspace");
    assert.equal(e.document.querySelector("#saved-browser-replace").disabled,true);
    const tiles=e.document.querySelectorAll("#saved-browser-targets .saved-browser-target");
    tiles[0].querySelector("li").click();
    assert.equal(tiles[0].querySelector("input").checked,true);
    tiles[1].querySelector("li").click();
    assert.equal(tiles[1].querySelector("input").checked,true);
    assert.equal(tiles[0].querySelector("input").checked,false);
    assert.equal(e.document.querySelector("#saved-browser-append").disabled,false);
    await e.press("#saved-browser-replace");
    const target=e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target;
    assert.equal(target.index,1); assert.equal(target.mode,"replace"); assert.equal(target.expected.label,"Second Chrome");
});

test("adding as a new browser does not require selecting an existing browser",async()=>{
    const workspace={...defaultWorkspace,items:[...defaultWorkspace.items,item("Second Chrome","chromium","https://second.test/")]};
    const e=await fixture([workspace]); await e.click("Add to workspace");
    assert.equal(e.document.querySelector("#saved-browser-new").disabled,false);
    for (const action of ["append","replace"]) assert.equal(e.document.querySelector("#saved-browser-" + action).disabled,true);
    const event=new e.window.Event("keydown",{bubbles:true,cancelable:true});
    for(const [key,value] of Object.entries({key:"N",altKey:false,ctrlKey:true,shiftKey:true,metaKey:false,repeat:false})) Object.defineProperty(event,key,{value});
    e.document.querySelector("#saved-browser-destination").dispatchEvent(event); await tick(); await tick();
    assert.equal(event.defaultPrevented,true);
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target,null);
});

test("Cancel closes the chooser without changing the workspace",async()=>{
    const e=await fixture(); await e.click("Add to workspace"); await e.press("#saved-browser-destination-cancel");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),false);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("a failed replacement stays open for retry or cancel",async()=>{
    const e=await fixture([defaultWorkspace],{addError:"Workspace changed"}); await e.click("Add to workspace");
    await e.press("#saved-browser-replace");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),true);
    assert.match(e.document.querySelector("#saved-browser-destination-status").textContent,/Workspace changed/);
    assert.equal(e.document.querySelector("#saved-browser-destination-cancel").disabled,false);
});

test("a Firefox window without saved tabs is still offered as a target",async()=>{
    const workspace={...defaultWorkspace,items:[{label:"Firefox",window:{title:"Firefox",appId:"firefox.exe"}}]};
    const e=await fixture([workspace]); await e.click("Add to workspace");
    assert.match(e.document.querySelector("#saved-browser-targets").textContent,/No saved URLs/);
    await e.press("#saved-browser-append");
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.target.index,0);
});

test("a concurrent workspace change stays visible and leaves the chooser open",async()=>{
    const e=await fixture([defaultWorkspace],{addError:"This workspace changed. Reopen the browser chooser."});
    await e.click("Add to workspace"); await e.press("#saved-browser-append");
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),true);
    assert.match(e.document.querySelector("#saved-browser-destination-status").textContent,/workspace changed/);
    assert.equal(e.document.querySelector("#saved-browser-destination-status").classList.contains("error"),true);
    assert.equal(e.document.querySelector("#saved-browser-destination-cancel").disabled,false);
});

test("choosing one of several workspaces opens its chooser without saving",async()=>{
    const e=await fixture([defaultWorkspace,{id:"study",name:"Study",items:[]}]);
    await e.click("Add to workspace");
    await e.click("Study");
    assert.match(e.document.querySelector("#saved-browser-destination-subtitle").textContent,/Study/);
    assert.equal(e.document.querySelector("#saved-browser-target-empty").hidden,false);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
    await e.press("#saved-browser-new");
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.workspaceId,"study");
});

test("a long workspace list keeps every destination selectable",async()=>{
    const workspaces=Array.from({length:40},(_,index)=>({id:String(index),name:`Workspace ${index+1}`}));
    const e=await fixture(workspaces);
    await e.click("Add to workspace"); await e.click("Workspace 40");
    assert.match(e.document.querySelector("#saved-browser-destination-subtitle").textContent,/Workspace 40/);
    await e.press("#saved-browser-new");
    assert.equal(e.calls.find(call=>call.command==="add_saved_browser_to_workspace").args.workspaceId,"39");
});

test("the workspace list can be dismissed with Escape",async()=>{
    const e=await fixture([defaultWorkspace,{id:"study",name:"Study"}]); await e.click("Add to workspace");
    const escape=new e.window.Event("keydown",{bubbles:true,cancelable:true}); Object.defineProperty(escape,"key",{value:"Escape"});
    e.document.dispatchEvent(escape);
    assert.equal(e.document.querySelector(".saved-browser-popover").hidden,true);
    assert.equal(e.document.querySelector('[data-action="add"]').getAttribute("aria-expanded"),"false");
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("a slow workspace lookup cannot replace a different open menu",async()=>{
    let release; const workspaces=new Promise(resolve=>{release=resolve;});
    const e=await fixture(workspaces); await e.click("Add to workspace"); await e.press('[data-action="delete"]');
    release([defaultWorkspace]); await tick(); await tick();
    assert.equal(e.document.querySelector(".saved-browser-delete-confirm").hidden,false);
    assert.equal(e.document.querySelector(".saved-browser-popover").hidden,true);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("adding a saved browser never silently refreshes its old window",async()=>{
    const e=await fixture([defaultWorkspace]); await e.click("Add to workspace");
    assert.match(e.document.querySelector("#saved-browser-destination-status").textContent,/Showing saved tabs/);
    assert.match(e.document.querySelector("#saved-browser-source-content").textContent,/https:\/\/new\.test\//);
    assert.equal(e.calls.some(call=>call.command==="refresh_saved_browser"),false);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("a slow saved-tab lookup does not reopen a chooser the user canceled",async()=>{
    let release; const savedGate=new Promise(resolve=>{release=resolve;});
    const e=await fixture([defaultWorkspace],{savedGate}); await e.click("Add to workspace");
    assert.equal(e.document.querySelector("#saved-browser-new").disabled,true,"the action waits for loading");
    await e.press("#saved-browser-destination-cancel");
    release(); await tick(); await tick();
    assert.equal(e.document.querySelector("#saved-browser-destination").hasAttribute("open"),false);
    assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("when there are no workspaces, the browser offers to create one",async()=>{
    const e=await fixture([]); let captured=false;
    e.document.querySelector("#capture-workspace").addEventListener("click",()=>{captured=true;});
    await e.click("Add to workspace"); await e.click("Create workspace");
    assert.equal(captured,true); assert.equal(e.calls.some(call=>call.command==="add_saved_browser_to_workspace"),false);
});

test("deleting a saved browser requires an explicit confirmation",async()=>{
    const e=await fixture(); await e.press('[data-action="delete"]');
    assert.equal(e.calls.some(call=>call.command==="delete_saved_browser"),false);
    await e.click("Keep it"); await e.press('[data-action="delete"]'); await e.click("Delete saved browser");
    assert.equal(e.calls.filter(call=>call.command==="delete_saved_browser").length,1);
    assert.equal(e.document.querySelector("#saved-browsers-empty").hidden,false);
});

test("a pending saved-browser deletion cannot be cancelled or submitted twice",async()=>{
    let release; const deleteGate=new Promise(resolve=>{release=resolve;});
    const e=await fixture([defaultWorkspace],{deleteGate});
    await e.press('[data-action="delete"]'); await e.click("Delete saved browser");
    const confirmation=e.document.querySelector(".saved-browser-delete-confirm");
    const confirm=[...confirmation.querySelectorAll("button")].find(button=>button.textContent==="Delete saved browser");
    const keep=[...confirmation.querySelectorAll("button")].find(button=>button.textContent==="Keep it");
    assert.equal(confirm.disabled,true); assert.equal(keep.disabled,true);
    assert.equal(e.document.querySelector('[data-action="edit"]').disabled,true);
    keep.click(); confirm.click();
    e.window.dispatchEvent(new e.window.Event("warp-saved-browsers-updated")); await tick();
    assert.equal(confirmation.hidden,false);
    assert.equal(e.calls.filter(call=>call.command==="delete_saved_browser").length,1);
    release(); await tick(); await tick();
    assert.equal(e.document.querySelector("#saved-browsers-empty").hidden,false);
});

test("a failed saved-browser deletion keeps confirmation available for retry or cancel",async()=>{
    const e=await fixture([defaultWorkspace],{deleteError:"Disk is read-only"});
    await e.press('[data-action="delete"]'); await e.click("Delete saved browser");
    const confirmation=e.document.querySelector(".saved-browser-delete-confirm");
    assert.equal(confirmation.hidden,false);
    assert.equal([...confirmation.querySelectorAll("button")].every(button=>!button.disabled),true);
    assert.match(e.document.querySelector("#saved-browser-status").textContent,/Disk is read-only/);
    await e.click("Keep it"); assert.equal(confirmation.hidden,true);
});

test("editing a saved browser changes its name and tabs only after Save",async()=>{
    const e=await fixture(); await e.press('[data-action="edit"]');
    assert.equal(e.document.querySelector("#saved-browser-editor").hasAttribute("open"),true);
    e.document.querySelector("#saved-browser-editor-name").value="Updated research";
    e.document.querySelector("#saved-browser-editor-tabs").value="https://new.test/\nhttps://second.test/";
    assert.equal(e.calls.some(call=>call.command==="edit_saved_browser"),false);
    await e.press("#saved-browser-editor-save");
    const request=e.calls.find(call=>call.command==="edit_saved_browser");
    assert.equal(request.args.name,"Updated research");
    assert.deepEqual(JSON.parse(JSON.stringify(request.args.tabs)).map(tab=>tab.url),["https://new.test/","https://second.test/"]);
    assert.equal(e.document.querySelector("#saved-browser-editor").hasAttribute("open"),false);
    assert.match(e.document.querySelector(".saved-browser-name").textContent,/Updated research/);
});

test("editing validates the name and selected tab without losing the draft",async()=>{
    const e=await fixture(); await e.press('[data-action="edit"]');
    e.document.querySelector("#saved-browser-editor-name").value="";
    await e.press("#saved-browser-editor-save");
    assert.match(e.document.querySelector("#saved-browser-editor-status").textContent,/name/);
    e.document.querySelector("#saved-browser-editor-name").value="Draft";
    e.document.querySelector("#saved-browser-editor-active").value="2";
    await e.press("#saved-browser-editor-save");
    assert.match(e.document.querySelector("#saved-browser-editor-status").textContent,/between 1 and 1/);
    assert.equal(e.calls.some(call=>call.command==="edit_saved_browser"),false);
    assert.equal(e.document.querySelector("#saved-browser-editor").hasAttribute("open"),true);
});

test("a live change to a saved browser cannot be overwritten by a stale edit",async()=>{
    const e=await fixture(); await e.press('[data-action="edit"]');
    e.replaceSaved({version:1,profiles:[{id:"saved",name:"Research tabs",platform:"windows",items:[item("Research Chrome","chromium","https://live.test/")]}]});
    e.window.dispatchEvent(new e.window.Event("warp-saved-browsers-updated")); await tick();
    e.document.querySelector("#saved-browser-editor-name").value="Draft";
    await e.press("#saved-browser-editor-save");
    assert.equal(e.document.querySelector("#saved-browser-editor").hasAttribute("open"),true);
    assert.match(e.document.querySelector("#saved-browser-editor-status").textContent,/changed/);
    await e.press("#saved-browser-editor-cancel"); await tick();
    await e.press(".saved-browser-description");
    assert.match(e.document.querySelector(".saved-browser-preview").textContent,/https:\/\/live\.test/);
});
