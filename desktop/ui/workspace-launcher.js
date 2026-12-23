(() => {
    const native = window.__TAURI__;
    const select = selector => document.querySelector(selector);
    const search = select("#launcher-search");
    const list = select("#launcher-list");
    const status = select("#launcher-status");
    const results = select("#launcher-results");
    const choice = select("#launcher-choice");
    const locations = select("#launcher-locations");
    const manage = select("#launcher-manage");
    const favoriteLimit = 8;
    let workspaces = [];
    let favorites = [];
    let busy = false;
    let refreshing = false;
    let pendingRefresh = false;
    let pendingSelection = null;
    let visible = true;
    let epoch = 0;
    let nativeGeneration = 0;
    let workspaceOperation = 0;
    let workspaceStage = null;
    let choiceWorkspace = null;
    let loadFailed = false;
    let closeAfterResults = false;

    function message(text, error = false) {
        status.textContent = text;
        status.classList.toggle("error", error);
    }

    function clearResults() {
        results.replaceChildren();
        results.hidden = true;
        closeAfterResults = false;
    }

    function element(tag, className, text) {
        const node = document.createElement(tag);
        if (className) node.className = className;
        if (text !== undefined) node.textContent = text;
        return node;
    }

    function button(text, action, id, label) {
        const node = element("button", "launcher-icon-button", text);
        node.type = "button";
        node.dataset.action = action;
        node.dataset.id = id;
        node.setAttribute("aria-label", label);
        node.title = label;
        node.disabled = busy || refreshing;
        return node;
    }

    function filteredWorkspaces() {
        const term = search.value.trim().toLocaleLowerCase();
        const matched = workspaces.filter(item => item.name.toLocaleLowerCase().includes(term));
        const ordered = favorites.map(id => matched.find(item => item.id === id)).filter(Boolean);
        return [...ordered, ...matched.filter(item => !favorites.includes(item.id))];
    }

    function row(workspace, index) {
        const isFavorite = favorites.includes(workspace.id);
        const node = element("div", "launcher-row");
        const open = element("button", "launcher-open");
        open.type = "button";
        open.dataset.action = "open";
        open.dataset.id = workspace.id;
        open.disabled = busy || refreshing;
        open.append(element("span", "launcher-name", workspace.name));
        const count = workspace.windowCount;
        open.append(element("span", "launcher-count", `${count} ${count === 1 ? "window" : "windows"}`));
        open.addEventListener("click", () => openWorkspace(workspace));
        node.append(open);
        if (isFavorite) {
            const up = button("↑", "up", workspace.id, `Move ${workspace.name} up in favorites`);
            const down = button("↓", "down", workspace.id, `Move ${workspace.name} down in favorites`);
            up.disabled = up.disabled || index === 0;
            down.disabled = down.disabled || index === favorites.length - 1;
            up.addEventListener("click", () => moveFavorite(workspace, -1));
            down.addEventListener("click", () => moveFavorite(workspace, 1));
            node.append(up, down);
        }
        const favorite = button(isFavorite ? "★" : "☆", "favorite", workspace.id,
            `${isFavorite ? "Remove" : "Add"} ${workspace.name} ${isFavorite ? "from" : "to"} favorites`);
        favorite.classList.add("launcher-favorite");
        favorite.setAttribute("aria-pressed", String(isFavorite));
        favorite.addEventListener("click", () => toggleFavorite(workspace));
        node.append(favorite);
        return node;
    }

    function section(title, entries, emptyText) {
        const node = element("section", "launcher-section");
        node.append(element("h2", "", title));
        if (!entries.length && emptyText) node.append(element("p", "launcher-empty", emptyText));
        for (const workspace of entries) node.append(row(workspace, favorites.indexOf(workspace.id)));
        return node;
    }

    function render() {
        const scroll = list.scrollTop;
        list.replaceChildren();
        list.setAttribute("aria-busy", String(refreshing || busy));
        search.disabled = refreshing || busy;
        manage.disabled = refreshing || busy;
        for (const control of choice.querySelectorAll("button")) control.disabled = busy || refreshing;
        if (loadFailed) {
            const retry = element("button", "launcher-retry", "Try again");
            retry.type = "button";
            retry.disabled = refreshing || busy;
            retry.addEventListener("click", refresh);
            list.append(retry);
        } else if (!workspaces.length) {
            const text = refreshing ? "Loading workspaces…" : "No workspaces yet. Open Workspaces to create one.";
            list.append(element("p", "launcher-empty", text));
        } else {
            const matching = filteredWorkspaces();
            const pinned = matching.filter(item => favorites.includes(item.id));
            const other = matching.filter(item => !favorites.includes(item.id));
            if (!matching.length) list.append(element("p", "launcher-empty", "No workspaces match this search."));
            else {
                if (pinned.length || !search.value.trim()) list.append(section("Favorites", pinned,
                    "No favorites yet. Use the star beside a workspace to add it."));
                if (other.length) list.append(section("Workspaces", other));
            }
        }
        list.scrollTop = scroll;
    }

    function focusAction(action, id) {
        const controls = [...list.querySelectorAll("[data-action]")];
        const target = controls.find(node => node.dataset.action === action && node.dataset.id === id && !node.disabled)
            || controls.find(node => node.dataset.action === "favorite" && node.dataset.id === id && !node.disabled);
        (target || search).focus({preventScroll:true});
    }

    function finishOperation() {
        busy = false;
        render();
        if (pendingRefresh && visible) void refresh(true);
    }

    async function saveFavorites(ids, focus, workspace) {
        if (busy || refreshing) return;
        const operationEpoch = epoch;
        busy = true;
        message("Saving favorites…");
        render();
        try {
            await native.core.invoke("set_workspace_favorites", {ids});
            favorites = ids;
            if (visible) message("Favorites saved.");
        } catch (error) {
            console.error("Saving workspace favorites failed", error);
            if (visible) message("Couldn't save favorites. Try again.", true);
        } finally {
            finishOperation();
            if (epoch === operationEpoch && visible && !refreshing) focusAction(focus, workspace.id);
        }
    }

    function toggleFavorite(workspace) {
        if (busy || refreshing) return;
        const isFavorite = favorites.includes(workspace.id);
        if (!isFavorite && favorites.length >= favoriteLimit) {
            message("Choose up to 8 favorites. Remove one before adding another.", true);
            return;
        }
        const ids = isFavorite ? favorites.filter(id => id !== workspace.id) : [...favorites, workspace.id];
        void saveFavorites(ids, "favorite", workspace);
    }

    function moveFavorite(workspace, direction) {
        const index = favorites.indexOf(workspace.id);
        const next = index + direction;
        if (index < 0 || next < 0 || next >= favorites.length) return;
        const ids = [...favorites];
        [ids[index], ids[next]] = [ids[next], ids[index]];
        void saveFavorites(ids, direction < 0 ? "up" : "down", workspace);
    }

    function showLocations(workspace, other) {
        choiceWorkspace = workspace;
        locations.replaceChildren();
        select("#launcher-choice-description").textContent = `${workspace.name} has windows on another desktop. Go there or move them here before opening.`;
        for (const location of other) {
            const line = element("div", "launcher-location");
            line.append(element("span", "", `${location.name} · ${location.windowCount} ${location.windowCount === 1 ? "window" : "windows"}`));
            const go = element("button", "", "Go there");
            go.type = "button";
            go.setAttribute("aria-label", `Go to ${location.name}`);
            go.addEventListener("click", () => openWorkspace(workspace, {action:"go", id:location.id}));
            const move = element("button", "", "Move here");
            move.type = "button";
            move.setAttribute("aria-label", `Move windows from ${location.name} here`);
            move.addEventListener("click", () => openWorkspace(workspace, {action:"move", id:location.id}));
            line.append(go, move);
            locations.append(line);
        }
        choice.hidden = false;
        locations.querySelector("button")?.focus();
    }

    function appendResult(text, canClose = false) {
        closeAfterResults = results.hidden ? canClose : closeAfterResults && canClose;
        results.append(element("p", "", text));
        let dismiss = results.querySelector("button");
        if (!dismiss) {
            dismiss = element("button", "", "Dismiss results");
            dismiss.type = "button";
            dismiss.addEventListener("click", () => {
                if (closeAfterResults && !busy && !refreshing) void hide();
                else { clearResults(); message(""); }
            });
        }
        dismiss.textContent = closeAfterResults ? "Close" : "Dismiss results";
        results.append(dismiss);
        results.hidden = false;
    }

    function showRestoreResults(workspace, restored) {
        const failed = restored.filter(item => !item.restored);
        const issues = restored.filter(item => !item.restored || item.warning);
        if (!issues.length) return false;
        for (const item of issues) {
            const reason = [item.error, item.warning].filter(Boolean).join(": ");
            appendResult(`${item.label || "Window"}${reason ? ": " + reason : ": Could not open this window."}`, !failed.length);
        }
        message(`Opened ${restored.length - failed.length} of ${workspace.windowCount} windows. Review the details or manage this workspace.`, failed.length > 0);
        return true;
    }

    async function hide() {
        if (!visible) return;
        const closeEpoch = ++epoch;
        visible = false;
        workspaceOperation += 1;
        pendingSelection = null;
        clearResults();
        try { await native.core.invoke("hide_workspace_launcher", {generation:nativeGeneration}); }
        catch (error) {
            console.error("Closing workspace launcher failed", error);
            if (epoch === closeEpoch) {
                visible = true;
                message("Couldn't close the launcher. Try again.", true);
            }
        }
    }

    async function openWorkspace(workspace, decision = null) {
        if (busy || refreshing) return;
        const operation = ++workspaceOperation;
        const current = () => workspaceOperation === operation && visible;
        busy = true;
        message(decision?.action === "move" ? "Moving windows…" : decision?.action === "go" ? "Changing desktop…" : "Checking for open windows…");
        if (!decision) choice.hidden = true;
        render();
        let stage = decision?.action || "check";
        let flight = null;
        workspaceStage = stage;
        try {
            if (decision?.action === "go") {
                await native.core.invoke("workspace_go_to_desktop", {workspaceId:workspace.id, desktopId:decision.id});
                if (current()) await hide();
                return;
            }
            if (decision?.action === "move") await native.core.invoke("workspace_move_to_desktop", {workspaceId:workspace.id, desktopId:decision.id});
            stage = "check";
            workspaceStage = decision?.action === "move" ? "move-check" : stage;
            const found = await native.core.invoke("workspace_open_locations", {workspaceId:workspace.id});
            if (!Array.isArray(found)) throw new Error("Invalid workspace locations response");
            if (!current()) return;
            const other = found.filter(location => !location.current);
            if (other.length) {
                message("");
                showLocations(workspace, other);
                return;
            }
            stage = "restore";
            workspaceStage = stage;
            choice.hidden = true;
            message("Opening workspace…");
            flight = window.WarpFlight?.watch(workspace.id, status);
            const restored = await native.core.invoke("restore_workspace", {id:workspace.id});
            if (!Array.isArray(restored)) throw new Error("Invalid workspace restore response");
            if (current() && !showRestoreResults(workspace, restored)) {
                await flight?.landed();
                if (results.hidden && !pendingRefresh) await hide();
                else message(`Opened ${workspace.name}.${results.hidden ? "" : " Review earlier results below."}`);
            }
        } catch (error) {
            console.error(`Workspace ${stage} failed`, error);
            if (current()) {
                const messages = {
                    check:"Couldn't check where this workspace is open. Try again or manage the workspace.",
                    move:"Couldn't move the workspace windows. Try again or manage the workspace.",
                    go:"Couldn't switch desktops. Try again or manage the workspace.",
                    restore:"Couldn't finish opening the workspace. Check its windows before trying again."
                };
                message(messages[stage], true);
                if (stage !== "check" || decision?.action === "move") appendResult(`${workspace.name}: ${messages[stage]}`);
            }
        } finally {
            flight?.end();
            workspaceStage = null;
            finishOperation();
            if (current() && !refreshing) {
                if (!choice.hidden) locations.querySelector("button")?.focus();
                else focusAction("open", workspace.id);
            }
        }
    }

    async function refresh(preserveStatus = false) {
        if (!visible || busy || refreshing) { pendingRefresh = true; return; }
        refreshing = true;
        loadFailed = false;
        if (!preserveStatus && results.hidden) message("");
        render();
        do {
            pendingRefresh = false;
            const refreshEpoch = epoch;
            try {
                const data = await native.core.invoke("workspace_launcher_data");
                if (!visible || epoch !== refreshEpoch) {
                    if (visible) pendingRefresh = true;
                    continue;
                }
                nativeGeneration = data.generation;
                workspaces = data.workspaces;
                favorites = data.favorites.filter(id => workspaces.some(item => item.id === id));
                try {
                    const selected = await native.core.invoke("take_workspace_launcher_selection", {generation:nativeGeneration});
                    if (!visible || epoch !== refreshEpoch) {
                        if (visible) pendingRefresh = true;
                        continue;
                    }
                    if (selected) pendingSelection = selected;
                } catch (error) {
                    console.error("Reading the workspace selected in the hold menu failed", error);
                    if (visible && epoch === refreshEpoch) message("Couldn't open the hold-menu selection. Choose a workspace below.", true);
                }
            } catch (error) {
                console.error("Loading workspace launcher failed", error);
                if (visible && epoch === refreshEpoch) {
                    loadFailed = true;
                    message("Couldn't load workspaces. Try again.", true);
                } else if (visible) pendingRefresh = true;
            }
        } while (pendingRefresh && visible);
        refreshing = false;
        render();
        if (!loadFailed && visible && pendingSelection) {
            const id = pendingSelection;
            pendingSelection = null;
            const workspace = workspaces.find(item => item.id === id);
            if (workspace) void openWorkspace(workspace);
            else message("The selected workspace is no longer available. Choose another workspace.", true);
        } else if (visible) {
            const target = loadFailed ? list.querySelector(".launcher-retry") : search;
            target?.focus({preventScroll:true});
        }
    }

    function onShow(event) {
        const generation = event?.payload;
        if (!Number.isSafeInteger(generation) || generation <= nativeGeneration) return;
        nativeGeneration = generation;
        visible = true;
        epoch += 1;
        pendingSelection = null;
        if (busy) {
            // A new choice supersedes a read-only location check, but an
            // already-running move or restore still needs visible feedback.
            if (workspaceStage === "check") workspaceOperation += 1;
            pendingRefresh = true;
            return;
        }
        search.value = "";
        choice.hidden = true;
        choiceWorkspace = null;
        void refresh();
        if (!search.disabled) search.focus();
    }

    search.addEventListener("input", () => { message(""); render(); });
    search.addEventListener("keydown", event => {
        if (event.isComposing || busy || refreshing) return;
        if (event.key === "Enter") {
            const first = filteredWorkspaces()[0];
            if (first) { event.preventDefault(); void openWorkspace(first); }
        } else if (event.key === "ArrowDown") {
            const first = filteredWorkspaces()[0];
            if (first) { event.preventDefault(); focusAction("open", first.id); }
        }
    });
    document.addEventListener("keydown", event => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        if (!choice.hidden) {
            choice.hidden = true;
            if (choiceWorkspace) focusAction("open", choiceWorkspace.id);
            choiceWorkspace = null;
        } else void hide();
    });
    select("#launcher-choice-cancel").addEventListener("click", () => {
        choice.hidden = true;
        if (choiceWorkspace) focusAction("open", choiceWorkspace.id);
        choiceWorkspace = null;
    });
    select("#launcher-close").addEventListener("click", () => void hide());
    window.addEventListener("blur", () => {
        // Keep restore/move/save feedback available until the operation ends.
        if (!visible || busy || !native?.core?.invoke) return;
        const blurEpoch = epoch;
        native.core.invoke("dismiss_workspace_launcher_on_blur", {eventEpoch:blurEpoch}).then(shouldHide => {
            if (shouldHide && epoch === blurEpoch && visible && !busy) void hide();
        }).catch(error => {
            console.error("Closing the unfocused workspace launcher failed", error);
            if (epoch === blurEpoch && visible) message("Couldn't close the launcher. Try again.", true);
        });
    });
    manage.addEventListener("click", async () => {
        if (busy || refreshing) return;
        const operationEpoch = epoch;
        busy = true;
        message("Opening Workspaces…");
        render();
        try {
            await native.core.invoke("show_workspace_manager", {generation:nativeGeneration});
            if (epoch === operationEpoch) { visible = false; epoch += 1; pendingSelection = null; }
        } catch (error) {
            console.error("Opening workspace manager failed", error);
            if (epoch === operationEpoch && visible) message("Couldn't open Workspaces. Try again.", true);
        } finally {
            finishOperation();
            if (epoch === operationEpoch && visible && !refreshing) manage.focus({preventScroll:true});
        }
    });

    if (!native?.core?.invoke) {
        loadFailed = true;
        message("Open this launcher from Window Warp.", true);
        render();
        return;
    }
    if (native.event?.listen) {
        Promise.resolve(native.event.listen("workspace-launcher-open", onShow))
            .catch(error => { console.error("Listening for workspace launcher events failed", error); message("The launcher may need to be reopened. Restart Window Warp if it does not refresh.", true); });
        Promise.resolve(native.event.listen("workspace-launcher-dismiss-request", event => {
            if (event.payload === epoch && visible && !busy) void hide();
        })).catch(error => { console.error("Listening for launcher dismissal failed", error); });
    }
    void refresh();
})();
