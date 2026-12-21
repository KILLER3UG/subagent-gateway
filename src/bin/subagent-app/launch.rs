//! Platform-free pieces of the app window: which page to load, which routes a
//! second launch may ask for, which links stay inside the window, and whether a
//! remembered window position is still on a screen. Kept apart so CI tests them
//! on every platform.
use reqwest::Url;
use serde::{Deserialize, Serialize};

/// The gateway's origin (`http://127.0.0.1:8077`) from a URL the user gave.
pub fn gateway_origin(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw.trim()).map_err(|error| format!("invalid gateway URL '{raw}': {error}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!("the gateway URL must be http(s)://host[:port], not '{raw}'"));
    }
    Ok(url.origin().ascii_serialization())
}

/// A dashboard route (`reviews`, `settings/providers`, `jobs`) from `#reviews`
/// or `reviews`; empty means no particular page (a second launch then only
/// brings the window forward, so it never throws away what is on screen).
/// Anything else is refused: a launch can only move the window between the
/// dashboard's own pages.
pub fn route_fragment(raw: &str) -> Option<String> {
    let route = raw.trim().trim_start_matches('#').trim_matches('/');
    let ok = route.len() <= 200
        && route
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'));
    ok.then(|| route.to_string())
}

/// The URL fragment for a route: `jobs` is the dashboard's home, which has none.
pub fn hash_for(route: &str) -> &str {
    if route == "jobs" {
        ""
    } else {
        route
    }
}

/// The first page the window loads: the dashboard, the token once (the
/// dashboard stores it and strips it from the address), then the route.
pub fn start_url(origin: &str, token: Option<&str>, route: &str) -> String {
    let mut url = Url::parse(origin).expect("origin comes from gateway_origin");
    if let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) {
        url.query_pairs_mut().append_pair("token", token);
    }
    let hash = hash_for(route);
    if !hash.is_empty() {
        url.set_fragment(Some(hash));
    }
    url.to_string()
}

/// The script that moves an open dashboard to `route` (already checked).
pub fn navigate_script(route: &str) -> String {
    let literal = serde_json::to_string(hash_for(route)).expect("a string serializes");
    format!("if (location.hash.replace(/^#/, '') !== {literal}) location.hash = {literal};")
}

/// Whether a navigation stays in the window (the gateway's own pages and the
/// built-in waiting page) rather than going to the default browser.
pub fn stays_inside(url: &str, origin: &str) -> bool {
    url.starts_with("about:") || url.starts_with("data:") || is_dashboard(url, origin)
}

/// Whether `url` is one of the gateway's own pages.
pub fn is_dashboard(url: &str, origin: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.origin().ascii_serialization() == origin)
}

/// A link that leaves the window opens in the default browser, http(s) only.
pub fn external_link(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

/// A short stable key per gateway, so windows for two gateways (say a test one
/// on another port) are separate instances.
pub fn instance_key(origin: &str) -> String {
    // FNV-1a: stable across builds and platforms, unlike std's hasher.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in origin.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// Where the window was, in physical pixels, and whether it was maximized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

/// A monitor's rectangle in physical pixels.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Whether a remembered placement can be reused: big enough to use, and its
/// title bar (where you grab it) still shows on one of today's monitors, so an
/// unplugged screen never strands the window off-screen.
pub fn placement_fits(placement: &WindowPlacement, screens: &[Screen]) -> bool {
    const MIN_SIDE: u32 = 200;
    const GRAB_W: i64 = 120;
    const GRAB_H: i64 = 24;
    if placement.width < MIN_SIDE || placement.height < MIN_SIDE {
        return false;
    }
    let (left, top) = (i64::from(placement.x), i64::from(placement.y));
    let right = left + i64::from(placement.width);
    let bar_bottom = top + 40;
    screens.iter().any(|s| {
        let (sl, st) = (i64::from(s.x), i64::from(s.y));
        let (sr, sb) = (sl + i64::from(s.width), st + i64::from(s.height));
        let overlap_w = right.min(sr) - left.max(sl);
        let overlap_h = bar_bottom.min(sb) - top.max(st);
        overlap_w >= GRAB_W && overlap_h >= GRAB_H
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "http://127.0.0.1:8077";

    #[test]
    fn origin_drops_path_and_refuses_other_schemes() {
        assert_eq!(gateway_origin("http://127.0.0.1:8077/").unwrap(), ORIGIN);
        assert_eq!(gateway_origin(" http://127.0.0.1:8077/x/y?z#w ").unwrap(), ORIGIN);
        assert_eq!(gateway_origin("http://localhost").unwrap(), "http://localhost");
        assert!(gateway_origin("file:///C:/x").is_err());
        assert!(gateway_origin("javascript:alert(1)").is_err());
        assert!(gateway_origin("not a url").is_err());
    }

    #[test]
    fn routes_accept_dashboard_pages_only() {
        assert_eq!(route_fragment("").as_deref(), Some(""));
        assert_eq!(route_fragment("#reviews").as_deref(), Some("reviews"));
        assert_eq!(route_fragment("settings/providers").as_deref(), Some("settings/providers"));
        assert_eq!(route_fragment("#/settings/connect/").as_deref(), Some("settings/connect"));
        assert_eq!(route_fragment("x';alert(1)//"), None);
        assert_eq!(route_fragment("a\"b"), None);
        assert_eq!(route_fragment("a b"), None);
        assert_eq!(route_fragment(&"a".repeat(201)), None);
    }

    #[test]
    fn start_url_carries_token_once_and_route() {
        assert_eq!(start_url(ORIGIN, None, ""), "http://127.0.0.1:8077/");
        assert_eq!(start_url(ORIGIN, Some("  "), "reviews"), "http://127.0.0.1:8077/#reviews");
        assert_eq!(start_url(ORIGIN, None, "jobs"), "http://127.0.0.1:8077/");
        assert_eq!(
            start_url(ORIGIN, Some("a b&c=d"), "settings/providers"),
            "http://127.0.0.1:8077/?token=a+b%26c%3Dd#settings/providers"
        );
    }

    #[test]
    fn navigate_script_quotes_the_route() {
        assert_eq!(
            navigate_script("reviews"),
            r#"if (location.hash.replace(/^#/, '') !== "reviews") location.hash = "reviews";"#
        );
        assert_eq!(
            navigate_script("jobs"),
            r#"if (location.hash.replace(/^#/, '') !== "") location.hash = "";"#
        );
    }

    #[test]
    fn only_the_gateway_stays_inside() {
        assert!(stays_inside("http://127.0.0.1:8077/#reviews", ORIGIN));
        assert!(stays_inside("http://127.0.0.1:8077/jobs/1", ORIGIN));
        assert!(stays_inside("about:blank", ORIGIN));
        assert!(stays_inside("data:text/html,hi", ORIGIN));
        assert!(!stays_inside("http://127.0.0.1:9000/", ORIGIN));
        assert!(!stays_inside("https://openrouter.ai/keys", ORIGIN));
        assert!(is_dashboard("http://127.0.0.1:8077/?token=x#reviews", ORIGIN));
        assert!(!is_dashboard("about:blank", ORIGIN));
        assert!(!is_dashboard("data:text/html,hi", ORIGIN));
        assert_eq!(external_link("https://openrouter.ai/keys").as_deref(), Some("https://openrouter.ai/keys"));
        assert_eq!(external_link("file:///C:/Windows/notepad.exe"), None);
        assert_eq!(external_link("ms-settings:"), None);
    }

    #[test]
    fn instance_key_is_stable_and_per_gateway() {
        assert_eq!(instance_key(ORIGIN), instance_key(ORIGIN));
        assert_ne!(instance_key(ORIGIN), instance_key("http://127.0.0.1:9077"));
        assert_eq!(instance_key(ORIGIN).len(), 8);
        // Pinned so a refactor can't silently split one gateway into two windows.
        assert_eq!(instance_key(""), "811c9dc5");
    }

    #[test]
    fn placement_must_keep_its_title_bar_on_a_screen() {
        let screens = [Screen { x: 0, y: 0, width: 1920, height: 1080 }];
        let at = |x, y| WindowPlacement { x, y, width: 1200, height: 800, maximized: false };
        assert!(placement_fits(&at(100, 100), &screens));
        assert!(placement_fits(&at(-1000, 0), &screens)); // mostly off the left, bar still grabbable
        assert!(!placement_fits(&at(2500, 100), &screens)); // the monitor it was on is gone
        assert!(!placement_fits(&at(100, 1070), &screens)); // bar below the bottom edge
        assert!(!placement_fits(&at(100, -100), &screens)); // bar above the top edge
        let tiny = WindowPlacement { width: 50, ..at(100, 100) };
        assert!(!placement_fits(&tiny, &screens));
        let second = [screens[0], Screen { x: 1920, y: 0, width: 2560, height: 1440 }];
        assert!(placement_fits(&at(2500, 100), &second));
    }
}
