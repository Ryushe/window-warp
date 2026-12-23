// The warp animations are a beta that starts turned off. Every window follows
// the choice made in Settings, and the system's own reduce-motion setting
// always wins.
(() => {
    const KEY = "window-warp-motion";
    const page = document.documentElement;
    function apply(on) { page.dataset.motion = on ? "on" : "off"; }
    function read() {
        try { apply(localStorage.getItem(KEY) === "on"); } catch { apply(false); }
    }
    read();
    window.addEventListener("storage", (event) => { if (event.key === KEY) read(); });
    function listen() {
        window.__TAURI__?.event?.listen?.("warp-motion", (event) => apply(event.payload === true));
    }
    if (window.__TAURI__?.event?.listen) listen();
    else document.addEventListener("DOMContentLoaded", listen);
    window.WarpMotion = {
        get on() { return page.dataset.motion === "on"; },
        get reduced() { return !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches; },
        set(on) {
            apply(on);
            try { localStorage.setItem(KEY, on ? "on" : "off"); } catch { /* applies until the app closes */ }
            window.__TAURI__?.event?.emit?.("warp-motion", !!on);
        },
    };
})();
