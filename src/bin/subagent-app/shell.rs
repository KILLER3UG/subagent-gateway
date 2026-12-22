//! The Windows window: one instance per gateway, a remembered placement, and a
//! WebView2 view of the dashboard that keeps outside links in the browser.
use std::cell::RefCell;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use reqwest::Url;
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, Theme, Window, WindowBuilder};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, SetCurrentProcessExplicitAppUserModelID, SetWindowSubclass, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, FindWindowW, GetSystemMetrics, GetWindowThreadProcessId, IsIconic,
    MessageBoxW, SendMessageTimeoutW, SetForegroundWindow, ShowWindow, MB_ICONERROR, MB_ICONINFORMATION,
    MB_OK, MSGFLT_ALLOW, SMTO_ABORTIFHUNG, SM_CXICON, SM_CXSMICON, SW_RESTORE, SW_SHOWNORMAL, WM_COPYDATA,
};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebViewBuilder, WebViewBuilderExtWindows};

use crate::icon;
use crate::launch::{
    external_link, gateway_origin, instance_key, is_dashboard, navigate_script, placement_fits,
    route_fragment, start_url, stays_inside, Screen, WindowPlacement,
};

const TITLE: &str = "Subagent Gateway";
const APP_ID: &str = "SubagentGateway.Dashboard";
/// Tags the WM_COPYDATA a second launch sends ("SGAP").
const COPYDATA_ROUTE: usize = 0x5347_4150;
/// The dashboard's own background (`--bg` in ui/src/styles.css), so the window
/// never flashes the wrong colour before the page loads.
fn background(theme: Theme) -> (u8, u8, u8, u8) {
    match theme {
        Theme::Light => (255, 255, 255, 255),
        _ => (42, 46, 55, 255),
    }
}
/// Right-click shows a menu only where it helps (fields, selected text); the
/// browser's Back/Reload/Inspect menu elsewhere would give the page away.
const CONTEXT_MENU_SCRIPT: &str = r#"document.addEventListener("contextmenu", (event) => {
  const target = event.target;
  const editable = target instanceof Element && target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])");
  if (!editable && !String(window.getSelection() || "").trim()) event.preventDefault();
}, true);"#;

#[derive(Parser)]
#[command(
    name = "subagent-app",
    about = "Open the Subagent Gateway dashboard in its own window (or focus the open one)"
)]
struct Args {
    /// Page to show: reviews, settings/providers, settings/gateway, settings/connect (default: jobs)
    #[arg(default_value = "")]
    route: String,
    /// Gateway base URL
    #[arg(long, env = "SUBAGENT_URL", default_value = "http://127.0.0.1:8077")]
    url: String,
    /// Bearer token, when the gateway requires one (falls back to GATEWAY_TOKEN)
    #[arg(long, env = "SUBAGENT_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

#[derive(Debug)]
enum UserEvent {
    /// Another launch asked for this route (unchecked: it came from outside).
    Show(String),
    /// The gateway started answering while the waiting page was up.
    GatewayUp,
    /// A page finished loading in the webview.
    PageLoaded(String),
    /// A link that leaves the dashboard, for the default browser.
    OpenExternal(String),
}

thread_local! {
    /// Lets the window procedure hand a second launch's request to the event loop.
    static PROXY: RefCell<Option<EventLoopProxy<UserEvent>>> = const { RefCell::new(None) };
}

pub fn run() {
    match start() {
        Ok(()) => {}
        Err(Exit::Info(text)) => message_box(&text, MB_ICONINFORMATION),
        Err(Exit::Error(text)) => {
            message_box(&text, MB_ICONERROR);
            std::process::exit(1);
        }
    }
}

enum Exit {
    Info(String),
    Error(String),
}

impl From<String> for Exit {
    fn from(text: String) -> Self {
        Exit::Error(text)
    }
}

fn start() -> Result<(), Exit> {
    dotenvy::dotenv().ok();
    let args = Args::try_parse().map_err(|error| match error.kind() {
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
            Exit::Info(error.to_string())
        }
        _ => Exit::Error(error.to_string()),
    })?;
    let origin = gateway_origin(&args.url)?;
    let route = route_fragment(&args.route)
        .ok_or_else(|| format!("'{}' is not a dashboard page.", args.route))?;
    let token = args
        .token
        .or_else(|| std::env::var("GATEWAY_TOKEN").ok())
        .filter(|token| !token.trim().is_empty());

    // One window per gateway: a second launch hands its page to the first and exits.
    let key = instance_key(&origin);
    let class = format!("SubagentGatewayApp_{key}");
    let mutex_name = wide(&format!("Local\\SubagentGatewayApp_{key}"));
    // The handle stays open for the life of the process; Windows closes it on exit.
    let _mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return forward_to_running(&class, &route).map_err(Exit::Error);
    }

    // Its own taskbar group, not the shell's or another app's.
    unsafe { SetCurrentProcessExplicitAppUserModelID(wide(APP_ID).as_ptr()) };
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    PROXY.with(|slot| *slot.borrow_mut() = Some(proxy.clone()));

    let screens: Vec<Screen> = event_loop
        .available_monitors()
        .map(|monitor| {
            let (position, size) = (monitor.position(), monitor.size());
            Screen { x: position.x, y: position.y, width: size.width, height: size.height }
        })
        .collect();
    let saved = load_placement().filter(|placement| placement_fits(placement, &screens));
    let (small, big) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CXICON)) };

    let mut builder = WindowBuilder::new()
        .with_title(TITLE)
        .with_window_classname(&class)
        .with_min_inner_size(LogicalSize::new(760.0, 520.0))
        .with_window_icon(Some(app_icon(small)))
        .with_taskbar_icon(Some(app_icon(big)))
        .with_visible(false);
    builder = match saved {
        Some(p) => builder
            .with_position(PhysicalPosition::new(p.x, p.y))
            .with_inner_size(PhysicalSize::new(p.width, p.height))
            .with_maximized(p.maximized),
        None => builder.with_inner_size(default_size(&event_loop)),
    };
    let window = builder
        .build(&event_loop)
        .map_err(|error| format!("Could not create the window: {error}"))?;
    if saved.is_none() {
        center(&window);
    }
    let hwnd = window.hwnd() as HWND;
    unsafe {
        SetWindowSubclass(hwnd, Some(subclass_proc), 1, 0);
        // A second launch may run at a lower integrity level than this window (say this one
        // was opened from an elevated terminal). Its WM_COPYDATA only carries a route, which
        // is checked on arrival, so let it through.
        ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, std::ptr::null_mut());
    }

    let mut context = WebContext::new(Some(app_dir().join("WebView2")));
    let (nav_origin, nav_proxy, popup_proxy, load_proxy) =
        (origin.clone(), proxy.clone(), proxy.clone(), proxy.clone());
    let mut view = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color(background(window.theme()))
        .with_theme(wry::Theme::Auto)
        .with_devtools(cfg!(debug_assertions))
        .with_initialization_script(CONTEXT_MENU_SCRIPT)
        .with_navigation_handler(move |url| {
            if stays_inside(&url, &nav_origin) {
                return true;
            }
            // Hand the link to the browser from the event loop, not inside WebView2's callback.
            let _ = nav_proxy.send_event(UserEvent::OpenExternal(url));
            false
        })
        .with_new_window_req_handler(move |url, _features| {
            let _ = popup_proxy.send_event(UserEvent::OpenExternal(url));
            NewWindowResponse::Deny
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::PageLoaded(url));
            }
        });
    // The page the first launch asked for, kept while the waiting screen shows.
    let mut pending: Option<String> = None;
    let mut requested = gateway_reachable(&origin);
    view = if requested {
        view.with_url(start_url(&origin, token.as_deref(), &route))
    } else {
        pending = Some(route);
        wait_for_gateway(origin.clone(), proxy);
        view.with_html(waiting_page(&origin))
    };
    let webview = view.build(&window).map_err(|error| {
        format!(
            "Could not start WebView2: {error}\n\nInstall the Microsoft Edge WebView2 Runtime \
             (it ships with Windows 11) and try again."
        )
    })?;
    window.set_visible(true);
    window.set_focus();

    let mut ready = false; // the dashboard has finished loading and can change pages
    let mut normal = saved;
    let mut save_at: Option<Instant> = None;
    event_loop.run(move |event, _target, control_flow| {
        // Keeps the WebView2 profile alive as long as the window.
        let _ = &context;
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Show(raw)) => {
                // No page means "bring it forward": leave whatever is on screen alone.
                if let Some(route) = route_fragment(&raw).filter(|route| !route.is_empty()) {
                    if ready {
                        let _ = webview.evaluate_script(&navigate_script(&route));
                    } else if requested {
                        // Still loading: the app may not listen for page changes yet, so
                        // restart the load on the new page (nothing is on screen to lose).
                        let _ = webview.load_url(&start_url(&origin, token.as_deref(), &route));
                    } else {
                        pending = Some(route);
                    }
                }
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
            }
            Event::UserEvent(UserEvent::GatewayUp) if !requested => {
                requested = true;
                let route = pending.take().unwrap_or_default();
                let _ = webview.load_url(&start_url(&origin, token.as_deref(), &route));
            }
            Event::UserEvent(UserEvent::PageLoaded(url)) if is_dashboard(&url, &origin) => {
                ready = true;
            }
            Event::UserEvent(UserEvent::OpenExternal(url)) => open_external(&url),
            Event::WindowEvent { event: WindowEvent::Moved(_) | WindowEvent::Resized(_), .. } => {
                remember(&window, &mut normal);
                save_at = Some(Instant::now() + Duration::from_millis(600));
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                remember(&window, &mut normal);
                if let Some(placement) = normal {
                    save_placement(&placement);
                }
                *control_flow = ControlFlow::Exit;
                return;
            }
            _ => {}
        }
        // Save a moment after the last move or resize, not on every pixel of a drag.
        if let Some(at) = save_at {
            if Instant::now() >= at {
                save_at = None;
                if let Some(placement) = normal {
                    save_placement(&placement);
                }
            } else {
                *control_flow = ControlFlow::WaitUntil(at);
            }
        }
    })
}

/// Hand the route to the window that is already open and bring it forward.
fn forward_to_running(class: &str, route: &str) -> Result<(), String> {
    let class = wide(class);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !hwnd.is_null() {
            unsafe {
                // This launch came from a click, so it may bring a window forward;
                // pass that right on to the open window's process.
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                AllowSetForegroundWindow(pid);
                let data = COPYDATASTRUCT {
                    dwData: COPYDATA_ROUTE,
                    cbData: route.len() as u32,
                    lpData: route.as_ptr() as *mut _,
                };
                let mut result = 0usize;
                SendMessageTimeoutW(
                    hwnd,
                    WM_COPYDATA,
                    0,
                    &data as *const COPYDATASTRUCT as LPARAM,
                    SMTO_ABORTIFHUNG,
                    3000,
                    &mut result,
                );
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("Subagent Gateway is already opening, but its window did not appear.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Window procedure hook: a second launch's WM_COPYDATA becomes a `Show` event.
unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam != 0 {
        let data = &*(lparam as *const COPYDATASTRUCT);
        if data.dwData == COPYDATA_ROUTE {
            let len = data.cbData as usize;
            let bytes = if len == 0 || len > 1024 || data.lpData.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(data.lpData as *const u8, len)
            };
            let route = String::from_utf8_lossy(bytes).into_owned();
            PROXY.with(|slot| {
                if let Some(proxy) = slot.borrow().as_ref() {
                    let _ = proxy.send_event(UserEvent::Show(route));
                }
            });
            return 1;
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Track where the window sits when it is neither minimized nor maximized, so
/// a maximized window still restores to the size it had.
fn remember(window: &Window, normal: &mut Option<WindowPlacement>) {
    if window.is_minimized() {
        return;
    }
    let maximized = window.is_maximized();
    if !maximized {
        if let Ok(position) = window.outer_position() {
            let size = window.inner_size();
            *normal = Some(WindowPlacement {
                x: position.x,
                y: position.y,
                width: size.width,
                height: size.height,
                maximized: false,
            });
        }
    }
    if let Some(placement) = normal.as_mut() {
        placement.maximized = maximized;
    }
}

/// 1280x820, or less on a small screen.
fn default_size<T>(event_loop: &tao::event_loop::EventLoop<T>) -> LogicalSize<f64> {
    let (mut width, mut height) = (1280.0, 820.0);
    if let Some(monitor) = event_loop.primary_monitor() {
        let size = monitor.size().to_logical::<f64>(monitor.scale_factor());
        width = f64::min(width, size.width * 0.9);
        height = f64::min(height, size.height * 0.85);
    }
    LogicalSize::new(width, height)
}

fn center(window: &Window) {
    if let Some(monitor) = window.current_monitor() {
        let (screen, origin, outer) = (monitor.size(), monitor.position(), window.outer_size());
        let x = origin.x + (screen.width as i32 - outer.width as i32) / 2;
        let y = origin.y + (screen.height as i32 - outer.height as i32) / 2;
        window.set_outer_position(PhysicalPosition::new(x, y.max(origin.y)));
    }
}

fn app_icon(size: i32) -> Icon {
    let size = size.clamp(16, 256) as u32;
    Icon::from_rgba(icon::rgba(size), size, size).expect("icon pixels match their size")
}

/// %LOCALAPPDATA%\SubagentGateway: the window's placement and WebView2 profile.
fn app_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("SubagentGateway")
}

fn placement_path() -> PathBuf {
    app_dir().join("window.json")
}

fn load_placement() -> Option<WindowPlacement> {
    let text = std::fs::read_to_string(placement_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_placement(placement: &WindowPlacement) {
    let path = placement_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(placement) {
        let _ = std::fs::write(path, text);
    }
}

fn gateway_reachable(origin: &str) -> bool {
    let Ok(url) = Url::parse(origin) else { return false };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (host, port)
        .to_socket_addrs()
        .map(|mut addrs| addrs.any(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok()))
        .unwrap_or(false)
}

/// Poll until the gateway answers, then tell the window to load the dashboard.
fn wait_for_gateway(origin: String, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(1000));
        if gateway_reachable(&origin) {
            let _ = proxy.send_event(UserEvent::GatewayUp);
            return;
        }
    });
}

fn waiting_page(origin: &str) -> String {
    let shown = origin
        .trim_start_matches("http://")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r##"<!doctype html><html><head><meta charset="utf-8"><title>{TITLE}</title><style>
:root{{color-scheme:light dark}}
html,body{{height:100%;margin:0;background:light-dark(#fff,#2a2e37);color:light-dark(#1a2030,#eef0f5);font:14px/1.5 "Segoe UI Variable Text","Segoe UI",system-ui,sans-serif;user-select:none;cursor:default}}
main{{height:100%;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:12px;text-align:center}}
h1{{font-size:15px;font-weight:600;margin:6px 0 0}}
p{{margin:0;color:light-dark(#5c667c,#a2abbc);max-width:380px}}
code{{color:light-dark(#465068,#c3c9d6);font:12.5px "Cascadia Mono",Consolas,monospace}}
svg{{color:light-dark(#2459cf,#8fb1ff);animation:pulse 1.8s ease-in-out infinite}}
@keyframes pulse{{50%{{opacity:.4}}}}
</style></head><body><main>
<svg width="40" height="40" viewBox="0 0 40 40" aria-hidden="true"><path d="M20 4 36 20 20 36 4 20Z" fill="none" stroke="currentColor" stroke-width="3" stroke-linejoin="round"/><path d="M20 14 26 20 20 26 14 20Z" fill="currentColor"/></svg>
<h1>Waiting for the gateway</h1>
<p>Nothing answers at <code>{shown}</code> yet. Start it from the tray; this window connects on its own.</p>
</main></body></html>"##
    )
}

fn open_external(url: &str) {
    if let Some(url) = external_link(url) {
        let (verb, target) = (wide("open"), wide(&url));
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
    }
}

fn message_box(text: &str, icon: u32) {
    let (text, title) = (wide(text), wide(TITLE));
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | icon) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
