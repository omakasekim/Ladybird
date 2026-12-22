//! Windows desktop integration (type-checked only; see docs/platforms.md).
//! Notifications are not wired yet (toast notifications need an AppUserModelID registered by
//! an installer); waiting panes flash the taskbar button through winit's attention request.

/// argv that opens a URL with the default handler (no console window, no shell parsing).
pub fn open_url_argv(url: &str) -> Vec<String> {
    vec![
        "rundll32".to_string(),
        "url.dll,FileProtocolHandler".to_string(),
        url.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn opener() {
        assert_eq!(super::open_url_argv("https://x.y")[2], "https://x.y");
    }
}
