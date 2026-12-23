//! Windows desktop integration (type-checked only; see docs/platforms.md).
//! Notifications are not wired yet (toast notifications need an AppUserModelID registered by
//! an installer); waiting panes flash the taskbar button through winit's attention request.
//! The URL opener (`rundll32 url.dll,FileProtocolHandler`) lives in
//! `lb_common::open::url_opener_argv`.
