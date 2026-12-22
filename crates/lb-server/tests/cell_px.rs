//! `pane.resize` with the real cell size in pixels (`cell_w`/`cell_h`): the server terminal
//! answers `CSI 14 t` from it, a cell-only change still applies, and old requests still work.
mod common;
use common::*;
use serde_json::json;

/// Ask the pane's terminal for its text area size in pixels (`CSI 14 t`) from the shell and
/// wait for the reply, printed as `<tag>:[4;H;Wt`. The replies used here are all 12 bytes.
fn query_px(c: &mut Client, p: &str, tag: &str, want: &str) {
    let cmd = format!(
        "stty -echo -icanon min 1; printf '\\033[14t'; r=$(dd bs=1 count=12 2>/dev/null | tr -d '\\033'); stty sane; echo \"{tag}:$r\"\n"
    );
    c.call("pane.input", json!({ "target": p, "data": cmd }));
    c.wait_text(p, &format!("{tag}:{want}"), 15);
}

#[test]
fn pane_resize_cell_pixels() {
    let home = Home::new("cellpx");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({ "name": "main" }));
    let p = r["pane"]["id"].as_str().unwrap().to_string();
    // Schema advertises the optional fields.
    let api = c.call("api.list", json!({}));
    assert!(api.to_string().contains("cell_w?"), "{api}");

    // Old form: no cell size, default 8x16 cell.
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 80, "rows": 24 }),
    );
    query_px(&mut c, &p, "a", "[4;384;640t");

    // New fields: 80x24 cells of 10x20 px.
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 80, "rows": 24, "cell_w": 10, "cell_h": 20 }),
    );
    query_px(&mut c, &p, "b", "[4;480;800t");

    // Same grid, only the cell size changed (font reload): still applied.
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 80, "rows": 24, "cell_w": 12, "cell_h": 24 }),
    );
    query_px(&mut c, &p, "c", "[4;576;960t");

    // A later old-form resize keeps the last cell size.
    c.call(
        "pane.resize",
        json!({ "target": p, "cols": 70, "rows": 24 }),
    );
    query_px(&mut c, &p, "d", "[4;576;840t");
}
