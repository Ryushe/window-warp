//! Windows moved by a shortcut stretch across the desktop and trail light, and
//! workspace windows fly out of a portal.
//!
//! A click-through overlay shows a picture of the window flying while the real
//! window is already in its new place underneath, focused and taking input. The
//! overlay first covers the destination with what is on screen there, so the
//! window is not seen arriving early. If the overlay cannot be ready within
//! `BUDGET` the move simply happens without it.
use crate::geometry::Rect;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows::{
    core::{w, Interface, Result, PCWSTR},
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION},
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dwm::{DwmFlush, DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Dxgi::{Common::*, *},
            Gdi::*,
        },
        Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN},
            WindowsAndMessaging::*,
        },
    },
};
use windows_numerics::{Matrix3x2, Vector2};

/// The longest a shortcut may wait for the overlay before it goes ahead alone.
const BUDGET: Duration = Duration::from_millis(70);
const RING: [f32; 3] = [0.0, 0.898, 1.0];
const HOT: [f32; 3] = [0.84, 0.984, 1.0];
const DEEP: [f32; 3] = [0.016, 0.063, 0.086];
const PANE: [f32; 3] = [0.165, 0.157, 0.149];
const MARGIN: i32 = 96;
const TAU: f32 = std::f32::consts::TAU;

static ENABLED: AtomicBool = AtomicBool::new(false);
static ORDERS: Mutex<Option<Sender<Order>>> = Mutex::new(None);
/// Set while a workspace opens, so its windows leave from the portal.
static PORTALS: Mutex<Option<Portals>> = Mutex::new(None);

struct Portals {
    open: Arc<AtomicBool>,
    monitors: Vec<(isize, Instant)>,
}
/// How long a portal takes to open.
const OPENING: Duration = Duration::from_millis(380);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
    if on {
        // Create the graphics device now. It takes longer than one shortcut may.
        send(Order::Warm);
    }
}

fn send(order: Order) -> bool {
    let Ok(mut orders) = ORDERS.lock() else {
        return false;
    };
    let order = match orders.as_ref() {
        Some(sender) => match sender.send(order) {
            Ok(()) => return true,
            Err(mpsc::SendError(order)) => order,
        },
        None => order,
    };
    let (sender, receiver) = mpsc::channel();
    let _ = sender.send(order);
    let started = std::thread::Builder::new()
        .name("warp-motion".into())
        .spawn(move || worker(&receiver))
        .is_ok();
    *orders = started.then_some(sender);
    started
}

const WAITING: u8 = 0;
const GO: u8 = 1;
const CANCELLED: u8 = 2;

#[derive(Default)]
struct Signal {
    state: AtomicU8,
    landed: Mutex<Option<Rect>>,
}

enum Order {
    Warm,
    Fly {
        hwnd: isize,
        from: Rect,
        to: Rect,
        seen: bool,
        corner: f32,
        portal: Option<Gate>,
        signal: Arc<Signal>,
        ready: SyncSender<bool>,
    },
    Portal {
        gate: Gate,
        open: Arc<AtomicBool>,
    },
}

/// The portal's mouth on the desktop.
#[derive(Clone, Copy)]
struct Gate {
    x: f32,
    y: f32,
    rx: f32,
    ry: f32,
}

/// One move in progress. Dropping it without `landed` removes the overlay.
pub struct Flight {
    hwnd: isize,
    signal: Arc<Signal>,
}
impl Flight {
    pub fn landed(self) {
        if let Ok(mut landed) = self.signal.landed.lock() {
            *landed = visible_frame(handle(self.hwnd));
        }
        let _ = self
            .signal
            .state
            .compare_exchange(WAITING, GO, Ordering::SeqCst, Ordering::SeqCst);
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        let _ = self.signal.state.compare_exchange(
            WAITING,
            CANCELLED,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

fn handle(hwnd: isize) -> HWND {
    HWND(hwnd as *mut _)
}
fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
    }
}
/// What the user sees of a window, without its invisible resize borders.
fn visible_frame(hwnd: HWND) -> Option<Rect> {
    let mut frame = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    let frame = rect(frame);
    (frame.width > 0 && frame.height > 0).then_some(frame)
}
fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}
fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = (
        (a.x + a.width).min(b.x + b.width),
        (a.y + a.height).min(b.y + b.height),
    );
    (right > x && bottom > y).then_some(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}
fn grow(r: Rect, by: i32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        width: r.width + by * 2,
        height: r.height + by * 2,
    }
}
/// The parts of `whole` outside `hole`.
fn without(whole: Rect, hole: Rect) -> Vec<Rect> {
    let Some(hole) = intersect(whole, hole) else {
        return vec![whole];
    };
    let (right, bottom) = (whole.x + whole.width, whole.y + whole.height);
    let (inner_right, inner_bottom) = (hole.x + hole.width, hole.y + hole.height);
    [
        (whole.x, whole.y, right, hole.y),
        (whole.x, inner_bottom, right, bottom),
        (whole.x, hole.y, hole.x, inner_bottom),
        (inner_right, hole.y, right, inner_bottom),
    ]
    .into_iter()
    .filter(|(x, y, right, bottom)| right > x && bottom > y)
    .map(|(x, y, right, bottom)| Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
    .collect()
}
fn desktop() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}
fn work_area(r: Rect) -> (isize, Rect) {
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: r.x + r.width / 2,
                y: r.y + r.height / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let area = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            rect(info.rcWork)
        } else {
            r
        };
        (monitor.0 as isize, area)
    }
}
/// Whether the screen shows this window rather than something in front of it.
fn on_top(hwnd: HWND, frame: Rect) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        if cloaked != 0 || IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        (0..16).all(|i| {
            let point = POINT {
                x: frame.x + frame.width * (1 + 2 * (i % 4)) / 8,
                y: frame.y + frame.height * (1 + 2 * (i / 4)) / 8,
            };
            GetAncestor(WindowFromPoint(point), GA_ROOT) == hwnd
        })
    }
}

/// Call before moving a window. Returns once the overlay covers the move, or
/// None when there is nothing to show or it would hold up the shortcut.
pub fn before(hwnd: isize, target: Rect, maximized: bool) -> Option<Flight> {
    if !ENABLED.load(Ordering::SeqCst) {
        return None;
    }
    let window = handle(hwnd);
    unsafe {
        if GetSystemMetrics(SM_REMOTESESSION) != 0
            || SHQueryUserNotificationState()
                .is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN)
        {
            return None;
        }
    }
    let (monitor, area) = work_area(target);
    let gate = portal(monitor, area);
    unsafe {
        if IsIconic(window).as_bool() || (gate.is_some() && IsZoomed(window).as_bool()) {
            // Windows plays its own animation for a minimized window.
            gate?;
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
    }
    let mut outer = RECT::default();
    unsafe { GetWindowRect(window, &mut outer).ok()? };
    let (from, outer) = (visible_frame(window)?, rect(outer));
    let to = if maximized {
        area
    } else if unsafe { IsZoomed(window) }.as_bool() {
        target
    } else {
        // Keep the invisible borders the window has now.
        Rect {
            x: target.x + from.x - outer.x,
            y: target.y + from.y - outer.y,
            width: target.width - (outer.width - from.width),
            height: target.height - (outer.height - from.height),
        }
    };
    let still = (from.x - to.x).abs() + (from.y - to.y).abs() < 12
        && (from.width - to.width).abs() + (from.height - to.height).abs() < 12;
    if (still && gate.is_none()) || to.width < 40 || to.height < 40 {
        return None;
    }
    let seen = gate.is_none() && on_top(window, from);
    if gate.is_some() {
        // It is about to come out of the portal, so it must not be on screen
        // already. The move that follows brings it back.
        let whole = desktop();
        unsafe {
            SetWindowPos(
                window,
                None,
                outer.x,
                whole.y + whole.height + 40,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .ok()?;
        }
    }
    let signal = Arc::new(Signal::default());
    let (ready, covered) = mpsc::sync_channel(1);
    let flight = Flight {
        hwnd,
        signal: signal.clone(),
    };
    let corner = if maximized {
        0.0
    } else {
        8.0 * unsafe { GetDpiForWindow(window) }.max(96) as f32 / 96.0
    };
    let sent = send(Order::Fly {
        hwnd,
        from,
        to,
        seen,
        corner,
        portal: gate,
        signal,
        ready,
    });
    // Nobody is waiting on one key press while a workspace opens.
    let budget = if gate.is_some() { BUDGET * 5 } else { BUDGET };
    // Dropping the flight cancels an overlay that is not ready in time.
    (sent && covered.recv_timeout(budget) == Ok(true)).then_some(flight)
}

/// Where this monitor's portal is while a workspace opens, once it is open.
fn portal(monitor: isize, area: Rect) -> Option<Gate> {
    let since = open_portal(monitor, area)?;
    std::thread::sleep(OPENING.saturating_sub(since.elapsed()));
    Some(gate(area))
}
fn gate(area: Rect) -> Gate {
    let size = (area.width.min(area.height) as f32 * 0.16).clamp(90.0, 230.0);
    Gate {
        x: area.x as f32 + area.width as f32 / 2.0,
        y: (area.y + area.height) as f32 - size * 0.62,
        rx: size,
        ry: size * 0.27,
    }
}
fn open_portal(monitor: isize, area: Rect) -> Option<Instant> {
    let mut portals = PORTALS.lock().ok()?;
    let portals = portals.as_mut()?;
    if let Some((_, since)) = portals.monitors.iter().find(|(id, _)| *id == monitor) {
        return Some(*since);
    }
    let since = Instant::now();
    portals.monitors.push((monitor, since));
    send(Order::Portal {
        gate: gate(area),
        open: portals.open.clone(),
    });
    Some(since)
}
/// Windows placed until this is dropped fly out of a portal. `areas` are the
/// work areas they are headed for.
pub struct Workspace;
pub fn workspace(areas: &[Rect]) -> Workspace {
    if ENABLED.load(Ordering::SeqCst) {
        if let Ok(mut portals) = PORTALS.lock() {
            *portals = Some(Portals {
                open: Arc::new(AtomicBool::new(true)),
                monitors: Vec::new(),
            });
        }
        for area in areas {
            let (monitor, area) = work_area(*area);
            open_portal(monitor, area);
        }
    }
    Workspace
}
impl Drop for Workspace {
    fn drop(&mut self) {
        if let Ok(mut portals) = PORTALS.lock() {
            if let Some(portals) = portals.take() {
                portals.open.store(false, Ordering::SeqCst);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Timing and shape. Everything below is drawn from the time alone.

fn span(t: f32, from: f32, to: f32) -> f32 {
    ((t - from) / (to - from)).clamp(0.0, 1.0)
}
fn mix(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}
fn smooth(p: f32) -> f32 {
    p * p * (3.0 - 2.0 * p)
}
fn ease_out(p: f32) -> f32 {
    1.0 - (1.0 - p).powi(3)
}
fn ease_in(p: f32) -> f32 {
    p.powi(3)
}
fn back(p: f32, over: f32) -> f32 {
    1.0 + (over + 1.0) * (p - 1.0).powi(3) + over * (p - 1.0).powi(2)
}
fn noise(i: usize, salt: f32) -> f32 {
    (((i + 1) as f32 * 12.9898 * salt).sin() * 43758.547).rem_euclid(1.0)
}
fn blend(a: [f32; 3], b: [f32; 3], p: f32) -> [f32; 3] {
    std::array::from_fn(|i| mix(a[i], b[i], p))
}
fn vec2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

#[derive(Clone, Copy)]
struct Pose {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}
impl Pose {
    fn of(r: Rect) -> Self {
        Self {
            x: r.x as f32 + r.width as f32 / 2.0,
            y: r.y as f32 + r.height as f32 / 2.0,
            width: r.width as f32,
            height: r.height as f32,
        }
    }
}

struct Path {
    from: Pose,
    to: Pose,
    gate: Option<Gate>,
    /// Milliseconds in the air.
    time: f32,
}
impl Path {
    fn new(from: Rect, to: Rect, gate: Option<Gate>) -> Self {
        let (from, to) = (Pose::of(from), Pose::of(to));
        let far = (from.x - to.x).hypot(from.y - to.y);
        Self {
            from,
            to,
            gate,
            time: if gate.is_some() {
                640.0
            } else {
                270.0 + 110.0 * (far / 2200.0).min(1.0)
            },
        }
    }
    /// How far along the window is: quick off the mark, then a soft arrival.
    fn along(&self, ms: f32) -> f32 {
        let p = span(ms, 0.0, self.time);
        1.0 - (1.0 - p.powf(1.3)).powf(3.2)
    }
    fn landing(&self) -> f32 {
        self.time * 0.8
    }
    fn at(&self, ms: f32) -> Pose {
        let q = self.along(ms);
        if let Some(gate) = self.gate {
            // Up out of the portal, then over to its place.
            let start = vec2(gate.x, gate.y + gate.ry * 1.6);
            let turn = vec2(
                mix(gate.x, self.to.x, 0.12),
                self.to.y.min(gate.y - gate.rx * 1.7),
            );
            let bend = |a: f32, b: f32, c: f32| mix(mix(a, b, q), mix(b, c, q), q);
            let size = mix(0.1, 1.0, smooth(span(q, 0.04, 0.96)));
            return Pose {
                x: bend(start.X, turn.X, self.to.x),
                y: bend(start.Y, turn.Y, self.to.y),
                width: self.to.width * size,
                height: self.to.height * size,
            };
        }
        Pose {
            x: mix(self.from.x, self.to.x, q),
            y: mix(self.from.y, self.to.y, q),
            width: mix(self.from.width, self.to.width, q),
            height: mix(self.from.height, self.to.height, q),
        }
    }
    /// Direction of travel and how much the window stretches along it. After
    /// landing it squashes against its new place and springs back.
    fn stretch(&self, ms: f32) -> (f32, f32) {
        let (a, b) = (self.at((ms - 9.0).max(0.0)), self.at(ms + 9.0));
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let whole = if self.gate.is_some() {
            900.0
        } else {
            (self.to.x - self.from.x).hypot(self.to.y - self.from.y)
        };
        let reach = span(whole, 0.0, 700.0);
        let speed = dx.hypot(dy) / 18.0 * self.time / whole.max(1.0);
        let last = self.at(self.time * 0.6);
        let angle = if dx.hypot(dy) > 0.6 {
            dy.atan2(dx)
        } else {
            (self.to.y - last.y).atan2(self.to.x - last.x)
        };
        let after = ms - self.landing();
        let bounce = if after > 0.0 {
            -0.085 * (-after / 85.0).exp() * (after / 36.0).sin()
        } else {
            0.0
        };
        (
            angle,
            // Nothing changes in the first frame: it covers the real window.
            (speed * 0.2).min(if self.gate.is_some() { 0.24 } else { 0.46 })
                * reach
                * span(ms, 0.0, 30.0)
                + bounce * reach.max(0.35),
        )
    }
}

// ---------------------------------------------------------------------------
// Drawing.

struct Pen {
    factory: ID2D1Factory1,
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
}
type Stop = (f32, [f32; 3], f32);
fn color(c: [f32; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: a.clamp(0.0, 1.0),
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Back,
    Front,
}
impl Pen {
    fn solid(&self, c: [f32; 3], a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(c, a)) };
        &self.brush
    }
    fn stops(&self, stops: &[Stop]) -> Result<ID2D1GradientStopCollection> {
        let stops: Vec<_> = stops
            .iter()
            .map(|(position, c, a)| D2D1_GRADIENT_STOP {
                position: *position,
                color: color(*c, *a),
            })
            .collect();
        unsafe {
            // The base render target method takes straight-alpha stops.
            let target: &ID2D1RenderTarget = &self.dc;
            target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        }
    }
    fn linear(&self, a: Vector2, b: Vector2, stops: &[Stop]) -> Result<ID2D1LinearGradientBrush> {
        let stops = self.stops(stops)?;
        unsafe {
            self.dc.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: a,
                    endPoint: b,
                },
                None,
                &stops,
            )
        }
    }
    fn radial(
        &self,
        center: Vector2,
        origin: Vector2,
        radius: f32,
        stops: &[Stop],
    ) -> Result<ID2D1RadialGradientBrush> {
        let stops = self.stops(stops)?;
        unsafe {
            self.dc.CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center,
                    gradientOriginOffset: origin,
                    radiusX: radius,
                    radiusY: radius,
                },
                None,
                &stops,
            )
        }
    }
    fn shape(&self, points: &[Vector2], closed: bool) -> Result<ID2D1PathGeometry1> {
        unsafe {
            let path = self.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(
                points[0],
                if closed {
                    D2D1_FIGURE_BEGIN_FILLED
                } else {
                    D2D1_FIGURE_BEGIN_HOLLOW
                },
            );
            sink.AddLines(&points[1..]);
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            sink.Close()?;
            Ok(path)
        }
    }
    fn layer(&self, mask: &ID2D1Geometry, opacity: f32) {
        let everything = D2D_RECT_F {
            left: -1e6,
            top: -1e6,
            right: 1e6,
            bottom: 1e6,
        };
        unsafe {
            let mut layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: everything,
                geometricMask: std::mem::ManuallyDrop::new(Some(mask.clone())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&layer, None);
            std::mem::ManuallyDrop::drop(&mut layer.geometricMask);
        }
    }

    /// The light a window leaves behind it.
    /// `spine` runs from its tail to the window: each point and how wide it is.
    fn wake(&self, spine: &[(Vector2, f32)], power: f32) -> Result<()> {
        let (tail, head) = (spine[0].0, spine[spine.len() - 1].0);
        if (head.X - tail.X).hypot(head.Y - tail.Y) < 6.0 || power < 0.01 {
            return Ok(());
        }
        // `across` runs from -1 to 1 between the wake's two edges.
        let at = |step: usize, across: f32| {
            let (point, width) = spine[step];
            let (a, b) = (
                spine[step.saturating_sub(1)].0,
                spine[(step + 1).min(spine.len() - 1)].0,
            );
            let (dx, dy) = (b.X - a.X, b.Y - a.Y);
            let half = across * width / 2.0 / dx.hypot(dy).max(0.001);
            vec2(point.X - dy * half, point.Y + dx * half)
        };
        unsafe {
            for (wide, light, tone) in [(1.0, 0.5, 0.0), (0.62, 0.34, 0.15), (0.2, 0.5, 0.75)] {
                let brush = self.linear(
                    tail,
                    head,
                    &[
                        (0.0, RING, 0.0),
                        (0.5, blend(RING, HOT, tone * 0.5), light * 0.42 * power),
                        (1.0, blend(RING, HOT, tone), light * power),
                    ],
                )?;
                let mut edge: Vec<_> = (0..spine.len()).map(|step| at(step, wide)).collect();
                edge.extend((0..spine.len()).rev().map(|step| at(step, -wide)));
                self.dc
                    .FillGeometry(&self.shape(&edge, true)?, &brush, None);
            }
            // Bright threads, each starting a little further along.
            let thread = self.linear(
                tail,
                head,
                &[
                    (0.0, RING, 0.0),
                    (0.6, RING, 0.65 * power),
                    (1.0, HOT, power),
                ],
            )?;
            for i in 0..24 {
                let across = (noise(i, 1.0) - 0.5) * 1.92;
                let start = (noise(i, 3.0) * 0.62 * (spine.len() - 1) as f32) as usize;
                let line: Vec<_> = (start..spine.len()).map(|step| at(step, across)).collect();
                self.dc.DrawGeometry(
                    &self.shape(&line, false)?,
                    &thread,
                    0.8 + noise(i, 5.0) * 2.6,
                    None,
                );
            }
        }
        Ok(())
    }

    /// The flying window: its picture, stretched along its path, with a lit rim.
    #[allow(clippy::too_many_arguments)]
    fn window(
        &self,
        picture: Option<&ID2D1Bitmap1>,
        pose: Pose,
        angle: f32,
        stretch: f32,
        corner: f32,
        glow: f32,
        opacity: f32,
        base: Matrix3x2,
    ) -> Result<()> {
        let (width, height) = (pose.width.max(2.0), pose.height.max(2.0));
        let frame = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: -width / 2.0,
                top: -height / 2.0,
                right: width / 2.0,
                bottom: height / 2.0,
            },
            radiusX: corner,
            radiusY: corner,
        };
        let turn = Matrix3x2::rotation(-angle.to_degrees())
            * Matrix3x2::scale(1.0 + stretch, (1.0 - stretch * 0.62).max(0.3))
            * Matrix3x2::rotation(angle.to_degrees())
            * Matrix3x2::translation(pose.x, pose.y)
            * base;
        unsafe {
            self.dc.SetTransform(&turn);
            if let Some(picture) = picture {
                let size = picture.GetSize();
                let brush = self.dc.CreateBitmapBrush(
                    picture,
                    Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                        extendModeX: D2D1_EXTEND_MODE_CLAMP,
                        extendModeY: D2D1_EXTEND_MODE_CLAMP,
                        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                    }),
                    Some(&D2D1_BRUSH_PROPERTIES {
                        opacity,
                        transform: Matrix3x2::scale(width / size.width, height / size.height)
                            * Matrix3x2::translation(-width / 2.0, -height / 2.0),
                    }),
                )?;
                self.dc.FillRoundedRectangle(&frame, &brush);
            } else {
                // Something covers it, so there is no picture: send its shape.
                self.dc
                    .FillRoundedRectangle(&frame, self.solid(PANE, 0.94 * opacity));
                let bar = D2D_RECT_F {
                    left: -width / 2.0,
                    top: -height / 2.0,
                    right: width / 2.0,
                    bottom: -height / 2.0 + (height * 0.09).clamp(4.0, 34.0),
                };
                self.dc
                    .FillRectangle(&bar, self.solid(blend(PANE, HOT, 0.16), 0.9 * opacity));
            }
            if glow > 0.01 {
                for (wide, light, tone) in [(13.0, 0.13, 0.0), (6.0, 0.24, 0.0), (1.8, 0.95, 0.5)] {
                    self.dc.DrawRoundedRectangle(
                        &frame,
                        self.solid(blend(RING, HOT, tone), light * glow * opacity),
                        wide,
                        None,
                    );
                }
            }
            self.dc.SetTransform(&base);
        }
        Ok(())
    }

    /// The same portal the app draws, in two halves so windows can come out
    /// from between them. See `ui/warp-draw.js`.
    fn portal(
        &self,
        gate: Gate,
        open: f32,
        seconds: f32,
        power: f32,
        part: Part,
        base: Matrix3x2,
    ) -> Result<()> {
        let rx = gate.rx * (open * 1.5).clamp(0.0, 1.0 + (open - 1.0).max(0.0));
        let ry = gate.ry * open.max(0.02);
        if rx < 1.0 || open <= 0.0 {
            return Ok(());
        }
        let lean = (ry / rx).max(0.02);
        let (heat, power) = (power.clamp(0.0, 1.6), power.clamp(0.0, 1.0));
        // Work in a circle and let the transform lay it down.
        let flat = Matrix3x2::scale(1.0, lean) * Matrix3x2::translation(gate.x, gate.y) * base;
        let place = Matrix3x2::translation(gate.x, gate.y) * base;
        let rim = |scale: f32, salt: f32, squash: f32| -> Vec<Vector2> {
            (0..84)
                .map(|i| {
                    let a = i as f32 / 84.0 * TAU;
                    let time = seconds + salt;
                    let r = scale
                        * (1.0
                            + 0.035
                                * (0.5 * (a * 2.0 + time * 1.3).sin()
                                    + 0.34 * (a * 5.0 - time * 2.6).sin()
                                    + 0.26 * (a * 9.0 + time * 4.1).sin()));
                    vec2(a.cos() * rx * r, a.sin() * rx * squash * r)
                })
                .collect()
        };
        let zero = vec2(0.0, 0.0);
        unsafe {
            if part == Part::Back {
                self.dc.SetTransform(&flat);
                let reach = rx * 1.75;
                let halo = self.radial(
                    zero,
                    zero,
                    reach,
                    &[
                        (0.42, RING, 0.0),
                        (0.57, RING, 0.42 * power),
                        (0.7, RING, 0.16 * power),
                        (1.0, RING, 0.0),
                    ],
                )?;
                let disc = |r: f32| D2D1_ELLIPSE {
                    point: zero,
                    radiusX: r,
                    radiusY: r,
                };
                self.dc.FillEllipse(&disc(reach), &halo);
                let mouth: ID2D1Geometry = self.shape(&rim(0.97, 0.0, 1.0), true)?.cast()?;
                self.layer(&mouth, 1.0);
                self.dc.FillEllipse(&disc(rx * 1.2), self.solid(DEEP, 1.0));
                let sink = (1.0 - lean.min(1.0)) * rx * 0.5 / lean;
                let sink = sink.min(rx * 1.6);
                let glow = self.radial(
                    zero,
                    vec2(0.0, 0.0),
                    rx,
                    &[(0.12, RING, 0.0), (0.6, RING, 0.1), (1.0, RING, 0.5)],
                )?;
                self.dc.FillEllipse(&disc(rx * 1.1), &glow);
                for i in 0..5 {
                    let p = (i as f32 + (seconds * 0.9).fract()) / 5.0;
                    let r = rx * (1.0 - p).powf(1.25);
                    let ring = D2D1_ELLIPSE {
                        point: vec2(0.0, sink * p),
                        radiusX: r,
                        radiusY: r,
                    };
                    self.dc.DrawEllipse(
                        &ring,
                        self.solid(RING, 0.3 * (p * TAU / 2.0).sin() * power),
                        (rx * 0.03 * (1.0 - p)).max(0.5),
                        None,
                    );
                }
                for k in 0..9 {
                    let bright = k % 3 == 0;
                    let tone = if bright { 0.5 } else { 0.0 };
                    let turn = (k as f32 + noise(k, 2.0) * 0.5) / 9.0 * TAU
                        + seconds * mix(1.5, 2.5, noise(k, 3.0));
                    let sweep = mix(1.9, 3.1, noise(k, 1.0));
                    let wide = mix(0.1, 0.3, noise(k, 4.0));
                    let edge = |p: f32, side: f32| {
                        let a = turn + p * sweep + side * wide * (1.0 - p).powf(0.7);
                        let r = mix(1.04, 0.04, p.powf(0.8)) * rx;
                        vec2(a.cos() * r, a.sin() * r + sink * p)
                    };
                    let mut points: Vec<_> = (0..=18).map(|i| edge(i as f32 / 18.0, 0.0)).collect();
                    points.extend((0..=18).rev().map(|i| edge(i as f32 / 18.0, 1.0)));
                    let arm = self.shape(&points, true)?;
                    let light = if bright { 0.75 } else { 0.42 };
                    let brush = self.radial(
                        zero,
                        zero,
                        rx,
                        &[
                            (0.0, RING, 0.0),
                            (0.3, RING, 0.12 * power),
                            (0.8, blend(RING, HOT, tone), light * power),
                            (1.0, blend(RING, HOT, tone * 2.0), (light + 0.15) * power),
                        ],
                    )?;
                    self.dc.FillGeometry(&arm, &brush, None);
                }
                self.dc.PopLayer();
            }
            // The rim's near half goes in front of whatever is coming through.
            self.dc.SetTransform(&place);
            let wide = rx * 2.0;
            self.dc.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: -wide,
                    right: wide,
                    top: if part == Part::Front { 0.0 } else { -wide },
                    bottom: if part == Part::Front { wide } else { 0.0 },
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            let body = (rx * 0.055).max(1.6);
            for (scale, width, light, hot, salt) in [
                (1.02, 3.1, 0.16, false, 0.0),
                (1.005, 1.7, 0.38, false, 0.6),
                (1.0, 1.0, 0.95, false, 0.0),
                (0.99, 0.36, 0.9, true, 0.3),
            ] {
                let tone = if hot {
                    (0.35 + heat * 0.5).min(1.0)
                } else {
                    0.0
                };
                let line = self.shape(&rim(scale, salt, lean), true)?;
                self.dc.DrawGeometry(
                    &line,
                    self.solid(blend(RING, HOT, tone), light * power),
                    body * width,
                    None,
                );
            }
            for i in 0..15 {
                // Licks of light thrown off the turning rim.
                let life = (seconds * (0.55 + noise(i, 3.0) * 0.5) + noise(i, 2.0)).rem_euclid(1.0);
                let a = noise(i, 1.0) * TAU + seconds * 1.5 + life * 0.9;
                let r = 1.0 + life * (0.1 + noise(i, 5.0) * 0.22);
                let tail = 0.16 + noise(i, 7.0) * 0.2;
                let points: Vec<_> = (0..=6)
                    .map(|j| {
                        let step = j as f32 / 6.0;
                        let (b, q) = (a - tail * step, r - (r - 1.0) * step);
                        vec2(b.cos() * rx * q, b.sin() * ry * q)
                    })
                    .collect();
                self.dc.DrawGeometry(
                    &self.shape(&points, false)?,
                    self.solid(
                        blend(RING, HOT, noise(i, 4.0)),
                        (life * TAU / 2.0).sin() * 0.85 * power,
                    ),
                    (rx * 0.02 * (1.0 - life * 0.6)).max(0.7),
                    None,
                );
            }
            self.dc.PopAxisAlignedClip();
            self.dc.SetTransform(&base);
        }
        Ok(())
    }
}

/// One thing being shown.
enum Scene {
    Fly {
        path: Path,
        picture: Option<ID2D1Bitmap1>,
        /// What the destination looked like, and where that picture goes.
        cover: Option<(ID2D1Bitmap1, Rect)>,
        old: Rect,
        corner: f32,
    },
    Portal {
        gate: Gate,
        closed: Option<f32>,
    },
}
impl Scene {
    /// Draws the moment `ms` and says whether there is more to come.
    fn draw(
        &mut self,
        pen: &Pen,
        ms: f32,
        seconds: f32,
        base: Matrix3x2,
        open: bool,
    ) -> Result<bool> {
        match self {
            Scene::Fly {
                path,
                picture,
                cover,
                old,
                corner,
            } => {
                let landing = path.landing();
                let reveal = 1.0 - smooth(span(ms, landing + 50.0, landing + 190.0));
                let ring = span(ms, landing, landing + 300.0);
                unsafe {
                    pen.dc.SetTransform(&base);
                    if let Some((cover, area)) = cover {
                        // The window's old picture is still in this one, but the
                        // flying window keeps that part covered.
                        for piece in without(*area, *old) {
                            let edge = |r: Rect, x: i32, y: i32| D2D_RECT_F {
                                left: (r.x - x) as f32,
                                top: (r.y - y) as f32,
                                right: (r.x - x + r.width) as f32,
                                bottom: (r.y - y + r.height) as f32,
                            };
                            pen.dc.DrawBitmap(
                                &*cover,
                                Some(&edge(piece, 0, 0)),
                                reveal,
                                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                                Some(&edge(piece, area.x, area.y)),
                                None,
                            );
                        }
                        if let Some(gate) = path.gate {
                            // The cover was taken without the portal.
                            pen.dc.PushAxisAlignedClip(
                                &D2D_RECT_F {
                                    left: area.x as f32,
                                    top: area.y as f32,
                                    right: (area.x + area.width) as f32,
                                    bottom: (area.y + area.height) as f32,
                                },
                                D2D1_ANTIALIAS_MODE_ALIASED,
                            );
                            pen.portal(gate, 1.0, seconds, reveal, Part::Back, base)?;
                            pen.portal(gate, 1.0, seconds, reveal, Part::Front, base)?;
                            pen.dc.PopAxisAlignedClip();
                        }
                    }
                }
                let pose = path.at(ms);
                let (angle, stretch) = path.stretch(ms);
                let speed = (stretch / 0.4).clamp(0.0, 1.0);
                // The wake is as wide as the window looks from behind.
                let across = (pose.width * angle.sin()).abs() + (pose.height * angle.cos()).abs();
                let mut clip = false;
                if let Some(gate) = path.gate {
                    // Hidden until it clears the near lip.
                    let lip: Vec<_> =
                        [vec2(gate.x + 1e5, gate.y - 1e5), vec2(gate.x + 1e5, gate.y)]
                            .into_iter()
                            .chain((0..=40).map(|i| {
                                let a = i as f32 / 40.0 * TAU / 2.0;
                                vec2(
                                    gate.x + a.cos() * gate.rx * 0.97,
                                    gate.y + a.sin() * gate.ry * 0.97,
                                )
                            }))
                            .chain([vec2(gate.x - 1e5, gate.y), vec2(gate.x - 1e5, gate.y - 1e5)])
                            .collect();
                    if ms < path.time * 0.74 {
                        let shape: ID2D1Geometry = pen.shape(&lip, true)?.cast()?;
                        pen.layer(&shape, 1.0);
                        clip = true;
                    }
                }
                let fade = 1.0 - span(ms, landing, landing + 170.0);
                // From where the window was a moment ago to its trailing edge.
                const STEPS: usize = 14;
                let mut power = speed.max(0.6) * fade * span(ms, 0.0, 40.0);
                let spine: [(Vector2, f32); STEPS + 1] = if let Some(gate) = path.gate {
                    // Light pours out of the portal after it, then lets go.
                    power = span(ms, 0.0, 60.0)
                        * (1.0 - smooth(span(ms, path.time * 0.3, path.time * 0.72)));
                    std::array::from_fn(|i| {
                        let p = i as f32 / STEPS as f32;
                        let point = vec2(
                            mix(pose.x, gate.x, smooth(p)),
                            mix(pose.y + pose.height * 0.3, gate.y + gate.ry * 1.3, p),
                        );
                        (point, mix(pose.width * 0.86, gate.rx * 1.5, p.sqrt()))
                    })
                } else {
                    let long = |pose: Pose| {
                        (pose.width * angle.cos()).abs() + (pose.height * angle.sin()).abs()
                    };
                    let tail = path.at(ms - 230.0);
                    let (back, front) = (long(tail) * 0.5, long(pose) * 0.46);
                    let (c, s) = (angle.cos(), angle.sin());
                    let width = across * (1.0 - stretch * 0.6) * 0.94;
                    std::array::from_fn(|i| {
                        let p = i as f32 / STEPS as f32;
                        let point = vec2(
                            mix(tail.x - c * back, pose.x - c * front, p),
                            mix(tail.y - s * back, pose.y - s * front, p),
                        );
                        (point, width * mix(0.1, 1.0, 1.0 - (1.0 - p).powf(2.4)))
                    })
                };
                pen.wake(&spine, power)?;
                pen.window(
                    picture.as_ref(),
                    pose,
                    angle,
                    stretch,
                    *corner,
                    speed.max(0.0).max(fade * 0.35 * span(ms, 0.0, 60.0)),
                    reveal,
                    base,
                )?;
                if clip {
                    unsafe { pen.dc.PopLayer() };
                    if let Some(gate) = path.gate {
                        pen.portal(gate, 1.0, seconds, 1.0, Part::Front, base)?;
                    }
                }
                if ring > 0.0 && ring < 1.0 {
                    let out = ease_out(ring) * 30.0;
                    let r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: path.to.x - path.to.width / 2.0 - out,
                            top: path.to.y - path.to.height / 2.0 - out,
                            right: path.to.x + path.to.width / 2.0 + out,
                            bottom: path.to.y + path.to.height / 2.0 + out,
                        },
                        radiusX: *corner + out,
                        radiusY: *corner + out,
                    };
                    unsafe {
                        for (wide, light) in [(9.0, 0.14), (2.2, 0.7)] {
                            pen.dc.DrawRoundedRectangle(
                                &r,
                                pen.solid(RING, (1.0 - ring).powi(2) * light),
                                wide * (1.0 - ring * 0.6),
                                None,
                            );
                        }
                    }
                }
                Ok(ms < landing + 310.0)
            }
            Scene::Portal { gate, closed } => {
                if !open && closed.is_none() {
                    *closed = Some(ms + 120.0);
                }
                let shut = closed.map_or(0.0, |at| ease_in(span(ms, at, at + 260.0)));
                let mouth = back(span(ms, 0.0, 380.0), 1.7) * (1.0 - shut);
                pen.portal(*gate, mouth, seconds, 1.0, Part::Back, base)?;
                pen.portal(*gate, mouth, seconds, 1.0, Part::Front, base)?;
                Ok(shut < 1.0 && ms < 90_000.0)
            }
        }
    }
}

struct Engine {
    pen: Pen,
    dxgi: IDXGIDevice,
    swap: IDXGIFactory2,
    comp: IDCompositionDevice,
    /// Every portal turns by this one clock, so its two halves match.
    epoch: Instant,
}
struct Show {
    window: HWND,
    chain: IDXGISwapChain1,
    canvas: ID2D1Bitmap1,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    origin: (i32, i32),
    subject: isize,
    scene: Scene,
    began: Option<Instant>,
    signal: Option<Arc<Signal>>,
    open: Option<Arc<AtomicBool>>,
    waiting: Instant,
}
impl Drop for Show {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(hwnd, message, w, l) }
}
const CLASS: PCWSTR = w!("WindowWarpMotion");

impl Engine {
    fn new() -> Result<Self> {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = device.ok_or_else(windows::core::Error::empty)?.cast()?;
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = factory
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let brush = dc.CreateSolidColorBrush(&color(RING, 1.0), None)?;
            let swap: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let comp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            // Registering twice fails harmlessly after the device is remade.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: GetModuleHandleW(None)?.into(),
                lpszClassName: CLASS,
                ..Default::default()
            });
            Ok(Self {
                pen: Pen { factory, dc, brush },
                dxgi,
                swap,
                comp,
                epoch: Instant::now(),
            })
        }
    }

    /// Lets `draw` fill a picture, then keeps `part` of it. Pictures never
    /// leave graphics memory.
    fn picture(
        &self,
        size: (i32, i32),
        part: Rect,
        blank: bool,
        draw: impl FnOnce(HDC, HDC) -> Result<()>,
    ) -> Result<ID2D1Bitmap1> {
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.0,
                    biHeight: -size.1,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let result = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .and_then(|bitmap| {
                    let before = SelectObject(memory, bitmap.into());
                    let drawn = draw(memory, screen).and_then(|()| {
                        let _ = GdiFlush();
                        let row = size.0 as usize;
                        let at = |x: i32, y: i32| {
                            bits.cast::<u32>()
                                .add((part.y + y) as usize * row + (part.x + x) as usize)
                        };
                        // An app that has not drawn yet gives one flat colour.
                        let first = at(part.width / 32, part.height / 32).read();
                        if !blank
                            && (0..256).all(|i| {
                                let x = part.width * (2 * (i % 16) + 1) / 32;
                                let y = part.height * (2 * (i / 16) + 1) / 32;
                                at(x, y).read() == first
                            })
                        {
                            return Err(windows::core::Error::empty());
                        }
                        self.pen.dc.CreateBitmap(
                            D2D_SIZE_U {
                                width: part.width as u32,
                                height: part.height as u32,
                            },
                            Some(at(0, 0).cast()),
                            size.0 as u32 * 4,
                            &D2D1_BITMAP_PROPERTIES1 {
                                pixelFormat: D2D1_PIXEL_FORMAT {
                                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                                },
                                dpiX: 96.0,
                                dpiY: 96.0,
                                ..Default::default()
                            },
                        )
                    });
                    SelectObject(memory, before);
                    let _ = DeleteObject(bitmap.into());
                    drawn
                });
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            result
        }
    }
    /// What the screen shows there.
    fn screen(&self, area: Rect) -> Result<ID2D1Bitmap1> {
        let (width, height) = (area.width, area.height);
        let part = Rect { x: 0, y: 0, ..area };
        self.picture((width, height), part, true, |memory, screen| unsafe {
            BitBlt(
                memory,
                0,
                0,
                width,
                height,
                Some(screen),
                area.x,
                area.y,
                SRCCOPY,
            )
        })
    }
    /// What a window looks like behind whatever covers it.
    fn hidden_window(&self, hwnd: HWND) -> Result<ID2D1Bitmap1> {
        let mut outer = RECT::default();
        unsafe {
            if IsHungAppWindow(hwnd).as_bool() {
                return Err(windows::core::Error::empty());
            }
            GetWindowRect(hwnd, &mut outer)?;
        }
        let outer = rect(outer);
        let part = visible_frame(hwnd)
            .and_then(|frame| intersect(frame, outer))
            .ok_or_else(windows::core::Error::empty)?;
        let part = Rect {
            x: part.x - outer.x,
            y: part.y - outer.y,
            ..part
        };
        self.picture(
            (outer.width, outer.height),
            part,
            false,
            |memory, _| unsafe {
                PrintWindow(hwnd, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).ok()
            },
        )
    }

    fn show(&self, area: Rect, subject: isize, scene: Scene) -> Result<Show> {
        unsafe {
            let window = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TOPMOST
                    | WS_EX_TRANSPARENT
                    | WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                CLASS,
                w!(""),
                WS_POPUP,
                area.x,
                area.y,
                area.width,
                area.height,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?;
            let build = || -> Result<_> {
                SetLayeredWindowAttributes(
                    window,
                    windows::Win32::Foundation::COLORREF(0),
                    255,
                    LWA_ALPHA,
                )?;
                let chain = self.swap.CreateSwapChainForComposition(
                    &self.dxgi,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: area.width as u32,
                        Height: area.height as u32,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        Scaling: DXGI_SCALING_STRETCH,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                        ..Default::default()
                    },
                    None,
                )?;
                let canvas = self.pen.dc.CreateBitmapFromDxgiSurface(
                    &chain.GetBuffer::<IDXGISurface>(0)?,
                    Some(&D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        ..Default::default()
                    }),
                )?;
                let target = self.comp.CreateTargetForHwnd(window, true)?;
                let visual = self.comp.CreateVisual()?;
                visual.SetContent(&chain)?;
                target.SetRoot(&visual)?;
                Ok((chain, canvas, target, visual))
            };
            let (chain, canvas, target, visual) = build().inspect_err(|_| {
                let _ = DestroyWindow(window);
            })?;
            let mut show = Show {
                window,
                chain,
                canvas,
                _target: target,
                _visual: visual,
                origin: (area.x, area.y),
                subject,
                scene,
                began: None,
                signal: None,
                open: None,
                waiting: Instant::now(),
            };
            self.frame(&mut show, 0.0, true)?;
            self.comp.Commit()?;
            SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            Ok(show)
        }
    }

    fn frame(&self, show: &mut Show, ms: f32, flying: bool) -> Result<bool> {
        let open = flying
            || show
                .open
                .as_ref()
                .is_none_or(|open| open.load(Ordering::SeqCst));
        let more = self.paint(
            &show.canvas,
            &mut show.scene,
            ms,
            Matrix3x2::translation(-show.origin.0 as f32, -show.origin.1 as f32),
            open,
        )?;
        unsafe { show.chain.Present(0, DXGI_PRESENT(0)).ok()? };
        Ok(more)
    }
    fn paint(
        &self,
        canvas: &ID2D1Bitmap1,
        scene: &mut Scene,
        ms: f32,
        base: Matrix3x2,
        open: bool,
    ) -> Result<bool> {
        unsafe {
            self.pen.dc.SetTarget(canvas);
            self.pen.dc.BeginDraw();
            self.pen.dc.Clear(None);
            let more = scene.draw(
                &self.pen,
                ms,
                self.epoch.elapsed().as_secs_f32(),
                base,
                open,
            );
            let ended = self.pen.dc.EndDraw(None, None);
            self.pen.dc.SetTarget(None);
            ended?;
            more
        }
    }

    fn start(&self, order: Order, live: &mut Vec<Show>) -> Result<()> {
        match order {
            Order::Warm => {
                // Everything is slower the first time. Draw one frame that has
                // nothing to see in it, so the first shortcut is not the one.
                let whole = desktop();
                let corner = Rect {
                    width: 8,
                    height: 8,
                    ..whole
                };
                let _ = self.screen(corner)?;
                let gate = Gate {
                    x: whole.x as f32 - 4000.0,
                    y: whole.y as f32 - 4000.0,
                    rx: 100.0,
                    ry: 27.0,
                };
                let mut show = self.show(corner, 0, Scene::Portal { gate, closed: None })?;
                self.frame(&mut show, 200.0, false)?;
                Ok(())
            }
            Order::Portal { gate, open } => {
                let reach = gate.rx * 1.8;
                let area = Rect {
                    x: (gate.x - reach) as i32,
                    y: (gate.y - reach * 0.6) as i32,
                    width: (reach * 2.0) as i32,
                    height: (reach * 1.2) as i32,
                };
                let Some(area) = intersect(area, desktop()) else {
                    return Ok(());
                };
                let mut show = self.show(area, 0, Scene::Portal { gate, closed: None })?;
                show.open = Some(open);
                show.began = Some(Instant::now());
                live.push(show);
                Ok(())
            }
            Order::Fly {
                hwnd,
                from,
                to,
                seen,
                corner,
                portal,
                signal,
                ready,
            } => {
                // A second press replaces a flight that is still in the air, so
                // its light is not caught in the new picture.
                let before = live.len();
                live.retain(|show| show.subject != hwnd);
                // Take the pictures without other flights or portals in them.
                let hide = |hidden| {
                    for show in &*live {
                        let affinity = if hidden {
                            WDA_EXCLUDEFROMCAPTURE
                        } else {
                            WDA_NONE
                        };
                        unsafe {
                            let _ = SetWindowDisplayAffinity(show.window, affinity);
                        }
                    }
                };
                hide(true);
                if live.len() != before || !live.is_empty() || portal.is_some() {
                    unsafe {
                        let _ = DwmFlush();
                    }
                }
                let whole = desktop();
                let picture = if seen && intersect(from, whole) == Some(from) {
                    self.screen(from).ok()
                } else {
                    self.hidden_window(handle(hwnd)).ok()
                };
                // The new window's shadow reaches a little past its edge.
                let cover = intersect(grow(to, 26), whole)
                    .and_then(|area| Some((self.screen(area).ok()?, area)));
                hide(false);
                let mut area = union(from, to);
                if let Some(gate) = portal {
                    area = union(
                        to,
                        Rect {
                            x: (gate.x - gate.rx * 1.5) as i32,
                            y: (gate.y - gate.rx * 2.4) as i32,
                            width: (gate.rx * 3.0) as i32,
                            height: (gate.rx * 3.4) as i32,
                        },
                    );
                }
                let Some(area) = intersect(grow(area, MARGIN), whole) else {
                    return Ok(());
                };
                let old = if seen && portal.is_none() {
                    from
                } else {
                    Rect {
                        x: i32::MIN / 2,
                        y: 0,
                        width: 0,
                        height: 0,
                    }
                };
                let mut show = self.show(
                    area,
                    hwnd,
                    Scene::Fly {
                        path: Path::new(from, to, portal),
                        picture,
                        cover,
                        old,
                        corner,
                    },
                )?;
                // The cover is on screen once the desktop has been redrawn.
                unsafe {
                    let _ = DwmFlush();
                }
                show.signal = Some(signal);
                live.push(show);
                let _ = ready.try_send(true);
                Ok(())
            }
        }
    }

    /// Advances one overlay. False removes it.
    fn advance(&self, show: &mut Show, flying: bool) -> bool {
        let began = match show.began {
            Some(began) => began,
            None => {
                let state = show
                    .signal
                    .as_ref()
                    .map_or(GO, |signal| signal.state.load(Ordering::SeqCst));
                if state == CANCELLED || show.waiting.elapsed() > Duration::from_secs(2) {
                    return false;
                }
                if state == WAITING {
                    return true;
                }
                // Aim for where the window really ended up.
                let landed = show
                    .signal
                    .as_ref()
                    .and_then(|signal| signal.landed.lock().ok().and_then(|landed| *landed));
                if let (Some(landed), Scene::Fly { path, .. }) = (landed, &mut show.scene) {
                    path.to = Pose::of(landed);
                }
                *show.began.insert(Instant::now())
            }
        };
        self.frame(show, began.elapsed().as_secs_f32() * 1000.0, flying)
            .unwrap_or(false)
    }
}

fn worker(orders: &Receiver<Order>) {
    let mut engine: Option<Engine> = None;
    let mut live: Vec<Show> = Vec::new();
    loop {
        let order = if live.is_empty() {
            match orders.recv_timeout(Duration::from_secs(3600)) {
                Ok(order) => Some(order),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            orders.try_recv().ok()
        };
        if let Some(order) = order {
            if engine.is_none() {
                engine = Engine::new().ok();
            }
            let started = engine
                .as_ref()
                .is_none_or(|engine| engine.start(order, &mut live).is_ok());
            if !started {
                // The graphics device can be lost. Make a new one next time.
                live.clear();
                engine = None;
            }
        }
        if let Some(engine) = &engine {
            // A portal stays open until its last window has landed.
            let flying = live
                .iter()
                .any(|show| matches!(&show.scene, Scene::Fly { path, .. } if path.gate.is_some()));
            live.retain_mut(|show| engine.advance(show, flying));
        }
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            if !live.is_empty() && DwmFlush().is_err() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Rect = Rect {
        x: 200,
        y: 180,
        width: 900,
        height: 620,
    };
    const RIGHT: Rect = Rect {
        x: 2120,
        y: 180,
        width: 900,
        height: 620,
    };

    #[test]
    fn a_flight_starts_and_ends_exactly_on_the_window() {
        let path = Path::new(LEFT, RIGHT, None);
        let (start, end) = (path.at(0.0), path.at(path.time));
        assert!((start.x - path.from.x).abs() < 0.5 && (start.width - 900.0).abs() < 0.5);
        assert!((end.x - path.to.x).abs() < 0.5 && (end.height - 620.0).abs() < 0.5);
        assert!(path.time <= 380.0);
        // It never turns back on the way, and settles flat.
        let mut last = start.x;
        for ms in 0..=(path.time as i32) {
            let x = path.at(ms as f32).x;
            assert!(x >= last - 0.01);
            last = x;
        }
        assert!(path.stretch(path.time * 0.35).1 > 0.25);
        assert!(path.stretch(path.landing() + 300.0).1.abs() < 0.01);
    }

    #[test]
    fn a_portal_flight_leaves_from_inside_the_portal() {
        let gate = Gate {
            x: 960.0,
            y: 900.0,
            rx: 170.0,
            ry: 46.0,
        };
        let path = Path::new(LEFT, RIGHT, Some(gate));
        let start = path.at(0.0);
        assert!(start.y > gate.y && start.width < gate.rx);
        let end = path.at(path.time);
        assert!((end.x - path.to.x).abs() < 0.5 && (end.width - 900.0).abs() < 0.5);
    }

    #[test]
    fn the_cover_leaves_out_the_window_that_is_still_in_its_picture() {
        let whole = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 80,
        };
        let area = |pieces: &[Rect]| pieces.iter().map(|r| r.width * r.height).sum::<i32>();
        assert_eq!(area(&without(whole, RIGHT)), 8000);
        let hole = Rect {
            x: 50,
            y: -20,
            width: 200,
            height: 60,
        };
        let pieces = without(whole, hole);
        assert_eq!(area(&pieces), 8000 - 50 * 40);
        assert!(pieces.iter().all(|piece| intersect(*piece, hole).is_none()));
        assert!(without(whole, grow(whole, 5)).is_empty());
    }

    /// How long pictures of the windows open now take. Shows and keeps nothing.
    #[test]
    #[ignore = "measures the desktop it runs on"]
    fn time_pictures() -> Result<()> {
        unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
            unsafe {
                let mut cloaked = 0u32;
                let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
                if cloaked == 0 && IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                    (*(found.0 as *mut Vec<isize>)).push(hwnd.0 as isize);
                }
            }
            true.into()
        }
        let engine = Engine::new()?;
        let mut found: Vec<isize> = Vec::new();
        unsafe { EnumWindows(Some(collect), LPARAM(&raw mut found as isize))? };
        for hwnd in found {
            let Some(frame) = visible_frame(handle(hwnd)) else {
                continue;
            };
            if frame.width < 300 || frame.height < 200 {
                continue;
            }
            let began = Instant::now();
            let picture = engine.hidden_window(handle(hwnd));
            let hidden = began.elapsed();
            let began = Instant::now();
            let screen = intersect(frame, desktop()).map(|area| engine.screen(area).is_ok());
            println!(
                "{}x{} top={} window {:?} ok={} screen {:?} ok={screen:?}",
                frame.width,
                frame.height,
                on_top(handle(hwnd), frame),
                hidden,
                picture.is_ok(),
                began.elapsed()
            );
        }
        Ok(())
    }

    /// Draws a flight to image files without showing anything on screen.
    /// WARP_MOTION_FRAMES names the folder.
    #[test]
    #[ignore = "writes pictures for a person to look at"]
    fn draw_frames() -> Result<()> {
        let folder = std::env::var("WARP_MOTION_FRAMES").expect("WARP_MOTION_FRAMES");
        let engine = Engine::new()?;
        let (width, height) = (3240u32, 1080u32);
        let bitmap = |options| D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            ..Default::default()
        };
        let size = D2D_SIZE_U { width, height };
        // A made-up window, so no picture of this desktop is ever saved.
        let pixels: Vec<u32> = (0..900 * 620)
            .map(|i| {
                let (x, y) = (i % 900, i / 900);
                match (x, y) {
                    (_, 0..36) => 0xff4a4640,
                    (40..620, _) if y > 80 && y % 34 < 9 => 0xff8d877c,
                    _ => 0xff26241f,
                }
            })
            .collect();
        unsafe {
            let canvas =
                engine
                    .pen
                    .dc
                    .CreateBitmap(size, None, 0, &bitmap(D2D1_BITMAP_OPTIONS_TARGET))?;
            let copy = engine.pen.dc.CreateBitmap(
                size,
                None,
                0,
                &bitmap(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
            )?;
            let gate = Gate {
                x: 2280.0,
                y: 960.0,
                rx: 172.0,
                ry: 46.0,
            };
            for (name, gate) in [("push", None), ("portal", Some(gate))] {
                let picture = engine.pen.dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: 900,
                        height: 620,
                    },
                    Some(pixels.as_ptr().cast()),
                    3600,
                    &bitmap(D2D1_BITMAP_OPTIONS_NONE),
                )?;
                let mut scene = Scene::Fly {
                    path: Path::new(LEFT, RIGHT, gate),
                    picture: Some(picture),
                    cover: None,
                    old: LEFT,
                    corner: 8.0,
                };
                let moments = if gate.is_some() {
                    [60, 120, 180, 240, 300, 380, 460, 560]
                } else {
                    [0, 50, 90, 130, 180, 230, 290, 360]
                };
                for ms in moments {
                    engine.pen.dc.SetTarget(&canvas);
                    engine.pen.dc.BeginDraw();
                    engine.pen.dc.Clear(None);
                    let (at, base) = (ms as f32, Matrix3x2::identity());
                    if let Some(gate) = gate {
                        let mut portal = Scene::Portal { gate, closed: None };
                        portal.draw(&engine.pen, at + 300.0, at / 1000.0, base, true)?;
                    }
                    scene.draw(&engine.pen, at, at / 1000.0, base, true)?;
                    engine.pen.dc.EndDraw(None, None)?;
                    engine.pen.dc.SetTarget(None);
                    copy.CopyFromBitmap(None, &canvas, None)?;
                    let map = copy.Map(D2D1_MAP_OPTIONS_READ)?;
                    let mut file = vec![0u8; 54];
                    let rows = width as usize * 4;
                    let bytes = (rows * height as usize + 54) as u32;
                    file[..2].copy_from_slice(b"BM");
                    file[2..6].copy_from_slice(&bytes.to_le_bytes());
                    file[10] = 54;
                    file[14] = 40;
                    file[18..22].copy_from_slice(&width.to_le_bytes());
                    file[22..26].copy_from_slice(&(-(height as i32)).to_le_bytes());
                    file[26] = 1;
                    file[28] = 32;
                    for y in 0..height as usize {
                        file.extend_from_slice(std::slice::from_raw_parts(
                            map.bits.add(y * map.pitch as usize),
                            rows,
                        ));
                    }
                    copy.Unmap()?;
                    std::fs::write(format!("{folder}/{name}-{ms:03}.bmp"), file).unwrap();
                }
            }
        }
        Ok(())
    }

    /// Moves real windows with the overlay turned on. They live on a desktop of
    /// their own that is never shown, so nothing appears on the user's screen.
    #[test]
    #[ignore = "opens windows on a hidden desktop"]
    fn flies_real_windows() -> Result<()> {
        use windows::{
            core::PWSTR,
            Win32::{
                Foundation::{CloseHandle, GENERIC_ALL, WAIT_OBJECT_0},
                System::{
                    StationsAndDesktops::{CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS},
                    Threading::*,
                },
            },
        };
        const HERE: &str = "WARP_MOTION_HIDDEN_DESKTOP";
        if std::env::var_os(HERE).is_some() {
            return fly_real_windows();
        }
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let program = std::env::current_exe().expect("this test's program");
        let mut command = wide(&format!(
            "\"{}\" platform::motion::tests::flies_real_windows --exact --include-ignored --nocapture",
            program.display()
        ));
        let mut name = wide("WindowWarpMotionTest");
        unsafe {
            let hidden = CreateDesktopW(
                PCWSTR(name.as_ptr()),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL.0,
                None,
            )?;
            let startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            let mut child = PROCESS_INFORMATION::default();
            std::env::set_var(HERE, "1");
            let started = CreateProcessW(
                None,
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                PROCESS_CREATION_FLAGS(0),
                None,
                None,
                &startup,
                &mut child,
            );
            std::env::remove_var(HERE);
            started?;
            let ended = WaitForSingleObject(child.hProcess, 60_000);
            let mut code = 1;
            if ended == WAIT_OBJECT_0 {
                GetExitCodeProcess(child.hProcess, &mut code)?;
            } else {
                TerminateProcess(child.hProcess, 1)?;
            }
            let _ = CloseHandle(child.hThread);
            let _ = CloseHandle(child.hProcess);
            let _ = CloseDesktop(hidden);
            assert_eq!(code, 0, "the moves on the hidden desktop failed");
        }
        Ok(())
    }

    fn fly_real_windows() -> Result<()> {
        unsafe extern "system" fn proc(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        let (sender, windows) = mpsc::channel();
        std::thread::spawn(move || unsafe {
            let class = w!("WindowWarpMotionFixture");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                lpszClassName: class,
                hbrBackground: HBRUSH(6 as _),
                ..Default::default()
            });
            for i in 0..3 {
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!("Fixture"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    100 + i * 60,
                    100 + i * 40,
                    700,
                    500,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("a window");
                sender.send(window.0 as isize).expect("the test");
            }
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
        });
        let windows: Vec<isize> = windows.iter().take(3).collect();
        let overlay = || unsafe { FindWindowW(CLASS, None).is_ok() };
        let landed = |hwnd: isize, target: Rect| {
            let mut outer = RECT::default();
            unsafe { GetWindowRect(handle(hwnd), &mut outer) }.expect("its place");
            assert_eq!(rect(outer), target);
        };
        let push = |hwnd: isize, target: Rect| {
            let began = Instant::now();
            unsafe { super::super::place(hwnd as *mut _, target, false) }.expect("the move");
            landed(hwnd, target);
            (began.elapsed(), overlay())
        };
        let place = |x, y| Rect {
            x,
            y,
            width: 720,
            height: 480,
        };
        set_enabled(false);
        println!("off: {:?}", push(windows[0], place(40, 60)));
        assert!(!overlay());
        set_enabled(true);
        std::thread::sleep(Duration::from_millis(700));
        let mut shown = 0;
        for i in 0..6 {
            let (time, seen) = push(windows[0], place(if i % 2 == 0 { 800 } else { 40 }, 60));
            println!("push {i}: {time:?}, overlay {seen}");
            assert!(
                time < BUDGET * 3,
                "A shortcut may not wait for its animation"
            );
            shown += usize::from(seen);
            // The last ones come while the one before is still in the air.
            std::thread::sleep(Duration::from_millis(if i < 3 { 900 } else { 60 }));
        }
        assert!(shown > 0, "No push was animated");
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!overlay(), "An overlay was left behind");
        let (_, area) = work_area(place(40, 60));
        let opening = workspace(&[area]);
        for (i, hwnd) in windows.iter().enumerate() {
            let (time, seen) = push(*hwnd, place(60 + 200 * i as i32, 80 + 60 * i as i32));
            println!("workspace {i}: {time:?}, overlay {seen}");
            assert!(seen, "The portal must be open");
        }
        drop(opening);
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!overlay(), "The portal was left behind");
        for (i, hwnd) in windows.iter().enumerate() {
            landed(*hwnd, place(60 + 200 * i as i32, 80 + 60 * i as i32));
        }
        Ok(())
    }
}
