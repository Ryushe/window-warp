// Runs against owned fixture windows inside a private KWin session.
var desktopTests = [];
var desktopStep = 0;
var desktopTicks = 0;
var fixtureBrowser;
var fixtureEditor;
var desktopTimer = new QTimer();
desktopTimer.interval = 500;
// Plasma 5 numbers its desktops; Plasma 6 uses desktop objects with stable IDs.
var numberedDesktops = typeof workspace.currentDesktop === "number";
function desktopAt(number) { return numberedDesktops ? number : workspace.desktops[number - 1]; }
function desktopId(number) { return numberedDesktops ? "kde-number:" + number : String(desktopAt(number).id); }
function placeOn(window, number) {
    if (numberedDesktops) window.desktop = number;
    else window.desktops = [desktopAt(number)];
}
function isOn(window, number) {
    if (numberedDesktops) return window.desktop === number;
    return window.desktops.length === 1 && String(window.desktops[0].id) === desktopId(number);
}
function currentIs(number) {
    return numberedDesktops ? workspace.currentDesktop === number : String(workspace.currentDesktop.id) === desktopId(number);
}
function desktopCheck(name, value, details) {
    desktopTests.push({name:name, passed:!!value, details:details || {}});
}
function desktopReport(error) {
    desktopTimer.stop();
    realCallDBus("com.windowwarp.DesktopsSmoke", "/Smoke", "com.windowwarp.DesktopsSmoke", "report",
        JSON.stringify({passed:!error && desktopTests.length > 0 && desktopTests.every(function(test) { return test.passed; }), error:error || "", tests:desktopTests}));
}
function desktopCommand(kind, args) {
    testReply = null;
    testJob = {id:desktopStep, expires:Date.now()+5000, command:{kind:kind}};
    if (args) Object.keys(args).forEach(function(key) { testJob.command[key] = args[key]; });
    desktopDispatch();
}
desktopTimer.timeout.connect(function() {
    try {
        if (++desktopTicks > 35) { desktopReport("Timed out waiting for the KWin bridge"); return; }
        if (desktopStep === 0) {
            var windows = Warp.windows();
            fixtureBrowser = windows.filter(function(w) { return Number(w.pid) === TEST_OTHER_PID && String(w.caption) === "WARP-TEST-C"; })[0];
            fixtureEditor = windows.filter(function(w) { return Number(w.pid) === WARP_CONTROL.ownPid && String(w.caption) === "Window Warp desktop test"; })[0];
            if (!fixtureBrowser || !fixtureEditor) return;
            var available = numberedDesktops ? workspace.desktops : workspace.desktops.length;
            if (available < 2) { desktopReport("This fixture needs at least two virtual desktops"); return; }
            placeOn(fixtureBrowser, 2);
            placeOn(fixtureEditor, 1);
            workspace.currentDesktop = desktopAt(1);
            desktopStep++;
        } else if (desktopStep === 1) {
            desktopCommand("desktop-snapshot"); desktopStep++;
        } else if (desktopStep === 2 && testReply) {
            if (testReply.error) { desktopReport(testReply.error); return; }
            var result = testReply.result;
            var browser = result.windows.filter(function(w) { return w.window.pid === TEST_OTHER_PID; })[0];
            desktopCheck("snapshot sees the browser on another desktop", result.current.id === desktopId(1) && browser && browser.desktops.some(function(d) { return d.id === desktopId(2); }), result);
            workspace.currentDesktop = desktopAt(2);
            desktopCommand("focus-editor"); desktopStep++;
        } else if (desktopStep === 3 && testReply) {
            desktopCheck("editor follows the current desktop", testReply.result === true && currentIs(2) && isOn(fixtureEditor, 2),
                {current:String(workspace.currentDesktop), editor:String(numberedDesktops ? fixtureEditor.desktop : fixtureEditor.desktops)});
            placeOn(fixtureBrowser, 1);
            desktopCommand("desktop-snapshot"); desktopStep++;
        } else if (desktopStep === 4 && testReply) {
            if (testReply.error) { desktopReport(testReply.error); return; }
            var moved = testReply.result.windows.filter(function(w) { return w.window.pid === TEST_OTHER_PID; })[0];
            desktopCheck("a moved browser is reported on its new desktop", testReply.result.current.id === desktopId(2) && moved && moved.desktops.some(function(d) { return d.id === desktopId(1); }), testReply.result);
            desktopCommand("move-desktop", {desktop:desktopId(2), window:{id:String(fixtureBrowser.internalId),pid:Number(fixtureBrowser.pid)}}); desktopStep++;
        } else if (desktopStep === 5 && testReply) {
            desktopCheck("the selected workspace window moves to the requested desktop", !testReply.error && isOn(fixtureBrowser, 2), testReply);
            desktopCommand("switch-desktop", {desktop:desktopId(1)}); desktopStep++;
        } else if (desktopStep === 6 && testReply) {
            desktopCheck("go there switches to the requested desktop", !testReply.error && currentIs(1), testReply);
            desktopReport();
        }
    } catch (error) { desktopReport(String(error)); }
});
desktopTimer.start();
