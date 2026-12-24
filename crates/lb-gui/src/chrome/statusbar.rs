//! Status bar (off by default, setting `status_bar`): one quiet line with the key mode,
//! the server and the focused pane's cwd and git branch.

use super::Ctx;
use super::style::*;
use crate::ui::{Rect, Weight};
use lb_proto::model::StatusState;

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
        cx.p.rect(pill, pill.h * 0.5, t.selected);
        cx.p.border(pill, pill.h * 0.5, HAIRLINE, t.hairline);
        cx.p.text(x + 6.0, y, mode, FONT_XS, Weight::Medium, t.text);
        x = pill.right() + 8.0;
    }

    let Some(f) = cx.state.focus.as_ref() else {
        return;
    };
    let Some(sv) = cx.state.servers.get(&f.server) else {
        return;
    };
    let mut right = r.right() - 12.0;
    // The latest command block, at the right: "exit 1 · 2.4s" / "running · 12s".
    if let Some(b) = &cx.state.block_info {
        let s = crate::term::blocks_ui::status_text(b.exit, b.running, b.duration_ms);
        let (bw, _) = cx.m.measure(cx.p, &s, FONT_XS, Weight::Regular);
        if right - bw > x + 80.0 {
            let failed = b.exit.is_some_and(|c| c != 0);
            let color = if failed {
                t.ink(StatusState::Failed)
            } else {
                t.text_faint
            };
            cx.p.text((right - bw).round(), y, &s, FONT_XS, Weight::Regular, color);
            right -= bw + 16.0;
        }
        if b.running {
            cx.want_redraw_in(1.0);
        }
    }
    // Which machine, as soon as there are several. A remote one says how its connection is.
    let mut parts: Vec<(String, crate::ui::Rgba)> = Vec::new();
    if cx.state.servers.len() > 1 || !super::data::is_local(sv) {
        parts.push((sv.name.clone(), t.text_muted));
    }
    let link = sv.link_text();
    if !super::data::is_local(sv) && !link.is_empty() {
        parts.push((link.into_owned(), t.text_faint));
    }
    if let Some(p) = sv.panes.get(&f.pane) {
        parts.push((super::data::short_path(sv, &p.cwd), t.text_muted));
        if let Some(g) = &p.git
            && let Some(b) = &g.branch
        {
            let star = if g.dirty { "*" } else { "" };
            parts.push((format!("{b}{star}"), t.text_muted));
        }
    }
    let mut first = true;
    for (text, color) in parts.iter().filter(|(s, _)| !s.is_empty()) {
        if right - x < 40.0 {
            break;
        }
        if !std::mem::take(&mut first) {
            x +=
                cx.p.text(x, y, "  ·  ", FONT_XS, Weight::Regular, t.text_faint);
        }
        x += cx.m.draw_fit(
            cx.p,
            x,
            y,
            text,
            FONT_XS,
            Weight::Regular,
            *color,
            right - x,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::*;
    use crate::chrome::text::Measurer;
    use crate::model::AppState;
    use crate::theme::Resolved;
    use crate::ui::Input;

    fn frame(st: &AppState) -> Recorder {
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut p = Recorder::default();
        let mut out = Vec::new();
        let input = Input::default();
        let mut cx = Ctx {
            p: &mut p,
            m: &mut m,
            input: &input,
            state: st,
            t: &t,
            out: &mut out,
            keys: true,
            window: Rect::new(0.0, 0.0, 1000.0, 700.0),
            redraw_in: None,
            tip: None,
        };
        draw(&mut cx, Rect::new(0.0, 676.0, 1000.0, STATUSBAR_H));
        assert!(out.is_empty());
        p
    }

    #[test]
    fn shows_mode_server_cwd_branch() {
        let mut st = fixture();
        st.mode = Some("resize".into());
        assert_eq!(
            frame(&st).texts(),
            [
                "resize",
                "this Mac",
                "  ·  ",
                "~/code/ladybird",
                "  ·  ",
                "main"
            ]
        );
    }

    /// With this machine alone its name says nothing. What is not committed is a star.
    #[test]
    fn one_machine_is_not_named() {
        let mut st = fixture();
        st.servers.remove("build");
        st.focus.as_mut().unwrap().pane = "p2".into();
        assert_eq!(frame(&st).texts(), ["~/code/ladybird", "  ·  ", "main*"]);
    }
}
