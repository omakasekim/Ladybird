//! Status bar (off by default, setting `status_bar`): one quiet line with the key mode,
//! the server and the focused pane's cwd and git branch.

use super::Ctx;
use super::style::*;
use super::widgets;
use crate::ui::{Rect, Weight};

/// Replaces a leading home directory with `~`.
pub fn tilde<'a>(path: &'a str, home: &str, out: &'a mut String) -> &'a str {
    if !home.is_empty()
        && let Some(rest) = path.strip_prefix(home)
        && (rest.is_empty() || rest.starts_with('/'))
    {
        out.clear();
        out.push('~');
        out.push_str(rest);
        return out;
    }
    path
}

pub fn draw(cx: &mut Ctx, r: Rect) {
    let t = cx.t;
    cx.p.rect(r, 0.0, t.chrome_bg);
    cx.p.rect(Rect::new(r.x, r.y, r.w, HAIRLINE), 0.0, t.hairline);
    let lh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
    let y = r.center_v(lh);
    let mut x = r.x + 12.0;

    if let Some(mode) = cx.state.mode.as_deref() {
        let (w, _) = cx.m.measure(cx.p, mode, FONT_XS, Weight::Medium);
        let pill = Rect::new(x, r.y + 4.0, (w + 12.0).round(), r.h - 8.0);
        cx.p.rect(pill, pill.h * 0.5, t.accent);
        cx.p.text(x + 6.0, y, mode, FONT_XS, Weight::Medium, t.accent_text);
        x = pill.right() + 8.0;
    }

    let Some(f) = cx.state.focus.as_ref() else {
        return;
    };
    let Some(sv) = cx.state.servers.get(&f.server) else {
        return;
    };
    let mut right = r.right() - 12.0;
    // The latest command block, at the right: "exit 1 · 2.4 s" / "running · 12 s".
    if let Some(b) = &cx.state.block_info {
        let s = crate::term::blocks_ui::status_text(b.exit, b.running, b.duration_ms);
        let (bw, _) = cx.m.measure(cx.p, &s, FONT_XS, Weight::Regular);
        if right - bw > x + 80.0 {
            let failed = b.exit.is_some_and(|c| c != 0);
            let color = if failed { t.failed } else { t.text_faint };
            cx.p.text((right - bw).round(), y, &s, FONT_XS, Weight::Regular, color);
            right -= bw + 16.0;
        }
        if b.running {
            cx.want_redraw_in(1.0);
        }
    }
    let w = cx.m.draw_fit(
        cx.p,
        x,
        y,
        &sv.name,
        FONT_XS,
        Weight::Regular,
        t.text_muted,
        right - x,
    );
    x += w;
    // A remote server's connection: "42 ms", "reconnecting".
    let link = sv.link_text();
    if !super::data::is_local(sv) && !link.is_empty() && right - x > 40.0 {
        x +=
            cx.p.text(x + 6.0, y, &link, FONT_XS, Weight::Regular, t.text_faint) + 6.0;
    }
    let Some(p) = sv.panes.get(&f.pane) else {
        return;
    };
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| std::env::var("HOME").unwrap_or_default());
    let mut buf = String::new();
    let cwd = tilde(
        &p.cwd,
        if super::data::is_local(sv) { home } else { "" },
        &mut buf,
    );
    if !cwd.is_empty() && right - x > 40.0 {
        x +=
            cx.p.text(x, y, "  ·  ", FONT_XS, Weight::Regular, t.text_faint);
        x += cx.m.draw_fit(
            cx.p,
            x,
            y,
            cwd,
            FONT_XS,
            Weight::Regular,
            t.text_muted,
            right - x,
        );
    }
    if let Some(g) = &p.git
        && let Some(b) = &g.branch
        && right - x > 40.0
    {
        x +=
            cx.p.text(x, y, "  ·  ", FONT_XS, Weight::Regular, t.text_faint);
        x += cx.m.draw_fit(
            cx.p,
            x,
            y,
            b,
            FONT_XS,
            Weight::Regular,
            t.text_muted,
            right - x - 12.0,
        );
        if g.dirty {
            widgets::dot(cx.p, x + 8.0, r.y + r.h * 0.5, 5.0, t.waiting, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::theme::Resolved;
    use crate::ui::Input;

    #[test]
    fn tilde_only_on_boundary() {
        let mut b = String::new();
        assert_eq!(tilde("/Users/me/code", "/Users/me", &mut b), "~/code");
        let mut b = String::new();
        assert_eq!(tilde("/Users/meow", "/Users/me", &mut b), "/Users/meow");
        let mut b = String::new();
        assert_eq!(tilde("/x", "", &mut b), "/x");
    }

    #[test]
    fn shows_mode_server_cwd_branch() {
        let mut st = fixture();
        st.mode = Some("resize".into());
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut p = Recorder::default();
        let mut out = Vec::new();
        let input = Input::default();
        let mut cx = Ctx {
            p: &mut p,
            m: &mut m,
            input: &input,
            state: &st,
            t: &t,
            out: &mut out,
            keys: true,
            window: Rect::new(0.0, 0.0, 1000.0, 700.0),
            redraw_in: None,
            tip: None,
        };
        draw(&mut cx, Rect::new(0.0, 676.0, 1000.0, STATUSBAR_H));
        assert!(p.has_text("resize"));
        assert!(p.has_text("this Mac"));
        assert!(p.has_text("ladybird"), "cwd");
        assert!(p.has_text("main"), "branch");
        assert!(out.is_empty());
    }
}
