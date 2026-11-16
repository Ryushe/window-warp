(() => {
    const native = window.__TAURI__;
    let revision = -1, timer = null;
    function render(notice) {
        if (!notice || notice.revision < revision) return;
        revision = notice.revision;
        clearTimeout(timer);
        document.body.className = notice.phase;
        document.querySelector("#message").textContent = notice.message;
        if (notice.phase !== "progress") timer = setTimeout(() => {
            native.core.invoke("hide_sync_notice", {id:notice.id, revision:notice.revision}).catch(() => {});
        }, notice.phase === "success" ? 5000 : 9000);
    }
    native.event.listen("warp-sync-notice", event => render(event.payload))
        .then(() => native.core.invoke("current_sync_notice"))
        .then(render).catch(() => {});
})();
