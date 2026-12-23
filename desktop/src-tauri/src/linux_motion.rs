//! Loads Window Warp's desktop animations into KWin while they are turned on:
//! an effect that stretches the windows Warp moves, and a script that draws
//! the light around them. Neither is installed or stays after Warp closes.
use crate::platform::{call, load_light, qdbus, unload_script};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};

const EFFECT: &str = "window-warp-motion";
const TRAIL: &str = "window-warp-trail-session";
const PORTAL: &str = "window-warp-portal-session";
/// The import of Plasma 5, which hides KWin's own windows from scripts.
const PLASMA5: &str = "2.0";
/// The QML import KWin offers, once its effect is loaded.
static LIGHT: Mutex<Option<&'static str>> = Mutex::new(None);
/// Counts changes to the setting, so a late retry never overrules a newer one.
static CHANGE: AtomicU64 = AtomicU64::new(0);
static OPENING: AtomicBool = AtomicBool::new(false);
static ROUND: AtomicU64 = AtomicU64::new(0);

pub fn set(app: &AppHandle, on: bool) {
    let change = CHANGE.fetch_add(1, Ordering::SeqCst) + 1;
    if apply(app, on) {
        return;
    }
    // KWin keeps its first list of effects for 20 seconds after it starts, so
    // it cannot find ours yet when Warp starts together with the desktop.
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(21));
        if CHANGE.load(Ordering::SeqCst) == change {
            apply(&app, on);
        }
    });
}
/// Windows still move when this fails; they only do it without the show.
fn apply(app: &AppHandle, on: bool) -> bool {
    let Ok(mut light) = LIGHT.lock() else {
        return true;
    };
    *light = None;
    if !on {
        unload();
        return true;
    }
    match load(app) {
        Ok(version) => {
            *light = version;
            true
        }
        Err(error) => {
            eprintln!("Desktop animations are unavailable: {error}");
            unload();
            false
        }
    }
}
pub fn shutdown() {
    CHANGE.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut light) = LIGHT.lock() {
        *light = None;
        unload();
    }
}
/// Whether the portal should stay open.
pub fn opening() -> bool {
    OPENING.load(Ordering::SeqCst)
}

fn unload() {
    for script in [TRAIL, PORTAL] {
        let _ = unload_script(script);
    }
    if let Ok(program) = qdbus() {
        let _ = call(
            &program,
            &["/Effects", "org.kde.kwin.Effects.unloadEffect", EFFECT],
        );
    }
}
fn load(app: &AppHandle) -> Result<Option<&'static str>, String> {
    let program = qdbus()?;
    unload();
    let pace = pace(app);
    if pace <= 0.0 {
        return Err("Animations are turned off in KDE's settings.".into());
    }
    // KWin only finds effects by name in its data folders, and has read this
    // one completely when the call returns.
    let package = app
        .path()
        .data_dir()
        .map_err(|e| e.to_string())?
        .join("kwin/effects")
        .join(EFFECT);
    let code = package.join("contents/code");
    let loaded = fs::create_dir_all(&code)
        .and_then(|()| {
            fs::write(
                package.join("metadata.json"),
                include_str!("../kwin/motion/metadata.json"),
            )
        })
        .and_then(|()| {
            fs::write(
                code.join("main.js"),
                include_str!("../kwin/motion/effect.js"),
            )
        })
        .map_err(|e| e.to_string())
        .and_then(|()| {
            call(
                &program,
                &["/Effects", "org.kde.kwin.Effects.loadEffect", EFFECT],
            )
        });
    let _ = fs::remove_dir_all(&package);
    if loaded? != "true" {
        return Err(
            "KWin did not load the effect. It may be running without graphics effects.".into(),
        );
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        // On X11 an overlay would be a window of its own to other programs.
        return Ok(None);
    }
    let information = call(&program, &["/KWin", "org.kde.KWin.supportInformation"])?;
    let version = if information
        .lines()
        .any(|line| line.trim().starts_with("KWin version: 5."))
    {
        PLASMA5
    } else {
        "3.0"
    };
    let folder = folder(app)?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    for (name, picture) in [
        ("hole.png", &include_bytes!("../kwin/motion/hole.png")[..]),
        ("arms.png", include_bytes!("../kwin/motion/arms.png")),
        ("rim.png", include_bytes!("../kwin/motion/rim.png")),
        ("wake.png", include_bytes!("../kwin/motion/wake.png")),
        ("beam.png", include_bytes!("../kwin/motion/beam.png")),
    ] {
        fs::write(folder.join(name), picture).map_err(|e| e.to_string())?;
    }
    show(app, version, TRAIL, &serde_json::json!([]))?;
    Ok(Some(version))
}
/// KDE's animation speed setting: 1 normally, 0 when animations are off.
fn pace(app: &AppHandle) -> f64 {
    let settings = app
        .path()
        .config_dir()
        .ok()
        .and_then(|folder| fs::read_to_string(folder.join("kdeglobals")).ok())
        .unwrap_or_default();
    parse_pace(&settings)
}
fn parse_pace(settings: &str) -> f64 {
    settings
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[KDE]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.strip_prefix("AnimationDurationFactor="))
        .and_then(|value| value.trim().parse().ok())
        .filter(|value: &f64| value.is_finite())
        .map_or(1.0, |value| value.clamp(0.0, 20.0))
}
fn folder(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("kwin-light"))
}
fn show(
    app: &AppHandle,
    version: &str,
    name: &str,
    portals: &serde_json::Value,
) -> Result<(), String> {
    let source = include_str!("../kwin/motion/light.qml")
        .replace("@KWIN@", version)
        .replace("@APP@", &crate::linux_control::descriptor(app)?.to_string())
        .replace("@PORTALS@", &portals.to_string())
        .replace("@PACE@", &pace(app).to_string());
    // KWin remembers every QML file and folder it has read, so each load needs
    // a folder of its own.
    let own = folder(app)?.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&own).map_err(|e| e.to_string())?;
    let shown = load_light(name, &own.join("light.qml"), &source);
    let _ = fs::remove_dir_all(&own);
    shown
}

/// Windows placed until this is dropped come out of a portal.
pub struct WorkspaceMotion(AppHandle);
pub fn workspace(app: &AppHandle, windows: &[&crate::workspaces::WindowInfo]) -> WorkspaceMotion {
    let motion = WorkspaceMotion(app.clone());
    let Ok(mut light) = LIGHT.lock() else {
        return motion;
    };
    if let Some(version) = *light {
        ROUND.fetch_add(1, Ordering::SeqCst);
        OPENING.store(true, Ordering::SeqCst);
        let portals = windows
            .iter()
            .filter(|window| !window.minimized)
            .map(|window| serde_json::json!({"name":window.monitor_name, "monitor":window.monitor}))
            .collect();
        if version == PLASMA5 {
            // The trail cannot see the portal there, and would follow these
            // windows as well.
            let _ = unload_script(TRAIL);
        }
        match show(app, version, PORTAL, &serde_json::Value::Array(portals)) {
            // Long enough open for the first window to come through.
            Ok(()) => std::thread::sleep(Duration::from_millis(240)),
            Err(error) => {
                eprintln!("The workspace portal is unavailable: {error}");
                *light = None;
            }
        }
    }
    motion
}
impl Drop for WorkspaceMotion {
    fn drop(&mut self) {
        if !OPENING.swap(false, Ordering::SeqCst) {
            return;
        }
        let round = ROUND.load(Ordering::SeqCst);
        let app = self.0.clone();
        std::thread::spawn(move || {
            // The portal asks, then closes on its own.
            std::thread::sleep(Duration::from_millis(1800));
            let Ok(light) = LIGHT.lock() else {
                return;
            };
            if ROUND.load(Ordering::SeqCst) != round {
                return;
            }
            let _ = unload_script(PORTAL);
            if *light == Some(PLASMA5) {
                if let Err(error) = show(&app, PLASMA5, TRAIL, &serde_json::json!([])) {
                    eprintln!("The window trail is unavailable: {error}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_speed_comes_from_the_kde_section() {
        assert_eq!(parse_pace(""), 1.0);
        assert_eq!(parse_pace("[General]\nAnimationDurationFactor=3\n"), 1.0);
        let settings =
            "[General]\nx=1\n[KDE]\nLookAndFeel=a\nAnimationDurationFactor=0.5\n[Icons]\n";
        assert_eq!(parse_pace(settings), 0.5);
        assert_eq!(parse_pace("[KDE]\nAnimationDurationFactor=0\n"), 0.0);
        assert_eq!(parse_pace("[KDE]\nAnimationDurationFactor=nan\n"), 1.0);
    }

    #[test]
    fn every_blank_in_the_light_script_is_filled() {
        let source = include_str!("../kwin/motion/light.qml");
        for blank in ["@KWIN@", "@APP@", "@PORTALS@", "@TICKET@", "@PACE@"] {
            assert_eq!(source.matches(blank).count(), 1, "{blank}");
        }
    }
}
