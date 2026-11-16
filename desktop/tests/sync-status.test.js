import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import {parseHTML} from "linkedom";

const html=fs.readFileSync(new URL("../ui/sync-status.html",import.meta.url),"utf8");
const source=fs.readFileSync(new URL("../ui/sync-status.js",import.meta.url),"utf8");
const tick=()=>new Promise(resolve=>setImmediate(resolve));

test("sync feedback shows progress, ignores old results, then dismisses the completed result",async()=>{
    const {window,document}=parseHTML(html), calls=[], timers=new Map();
    let listener, nextTimer=0;
    window.__TAURI__={event:{async listen(_name,callback){listener=callback;}},core:{async invoke(command,args){calls.push({command,args});if(command==="current_sync_notice")return null;}}};
    vm.runInNewContext(source,{window,document,setTimeout(callback){const id=++nextTimer;timers.set(id,callback);return id;},clearTimeout(id){timers.delete(id);}});
    await tick();
    listener({payload:{id:2,revision:4,phase:"progress",message:"Syncing browser tabs…"}});
    assert.equal(document.querySelector("#message").textContent,"Syncing browser tabs…");
    assert.equal(timers.size,0,"progress stays visible while work is running");
    listener({payload:{id:1,revision:3,phase:"success",message:"Old result"}});
    assert.equal(document.querySelector("#message").textContent,"Syncing browser tabs…");
    listener({payload:{id:2,revision:5,phase:"success",message:"Tabs synced: Research."}});
    assert.equal(document.body.className,"success");
    assert.equal(document.querySelector("#message").textContent,"Tabs synced: Research.");
    assert.equal(timers.size,1);
    [...timers.values()][0](); await tick();
    assert.equal(calls.at(-1).command,"hide_sync_notice");
    assert.equal(calls.at(-1).args.id,2);
});
