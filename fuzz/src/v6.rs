//! Targets added in 0.6.0 for input surfaces the older targets did not reach.

use crate::Bytes;
use std::collections::BTreeMap;

/// Escape sequences and text that drive the bidi pass: BDSM, SCP, DECSET 2500/2501, RTL letters
/// (Hebrew, Arabic, Syriac, N'Ko), Arabic digits, marks, isolates, brackets and box drawing.
const BIDI_DICT: &[&[u8]] = &[
    b"\x1b[8h",
    b"\x1b[8l",
    b"\x1b[0 k",
    b"\x1b[1 k",
    b"\x1b[2 k",
    b"\x1b[?2500h",
    b"\x1b[?2500l",
    b"\x1b[?2501h",
    b"\x1b[?2501l",
    "שלום".as_bytes(),
    "مرحبا".as_bytes(),
    "ܫܠܡ".as_bytes(),
    "ߒߞߏ".as_bytes(),
    "١٢٣".as_bytes(),
    "\u{200F}\u{202B}\u{202E}\u{2067}\u{2069}\u{202C}".as_bytes(),
    "\u{064B}\u{0651}".as_bytes(),
    "(]{<".as_bytes(),
    "┌─┐│└┘".as_bytes(),
    "👨\u{200D}👩".as_bytes(),
    "漢字".as_bytes(),
    b"abc 123",
    b"\r\n",
    b"\x1b[2J",
    b"\x1b[H",
    b"\x1b[5D",
    b"\x1b[?1049h",
];

/// lb_term bidi display order (`Terminal::row_layout`, what the GUI draws every frame) on
/// program-chosen text and modes. Oracles: no panic; each layout covers at most the row;
/// visual/logical maps are inverse permutations; out-of-range columns map to themselves.
pub fn bidi_rows(data: &[u8]) {
    let mut r = Bytes::new(data);
    let cols = 1 + u16::from(r.u8() % 40);
    let rows = 1 + u16::from(r.u8() % 6);
    let mut t = lb_term::Terminal::new(cols, rows, 10);
    let mut input = Vec::new();
    while !r.is_empty() && input.len() < 4096 {
        let pick = r.u8();
        if pick < 160 {
            input.extend_from_slice(BIDI_DICT[usize::from(pick) % BIDI_DICT.len()]);
        } else {
            let n = 1 + usize::from(r.u8() % 8);
            input.extend_from_slice(r.take(n));
        }
    }
    let mut events = Vec::new();
    for part in input.chunks(7) {
        t.feed_into(part, &mut events);
        events.clear();
    }
    for row in 0..=usize::from(rows) {
        let Some(l) = t.row_layout(row) else {
            continue;
        };
        let n = l.len();
        // The grid may be wider than asked (alacritty's minimum width).
        let width = t.row_cells(row).len();
        assert!(n <= width, "layout of {n} cols in a {width}-col row");
        let mut seen = vec![false; n];
        for v in 0..n {
            let lg = l.logical(v);
            assert!(lg < n, "logical {lg} out of {n}");
            assert!(!seen[lg], "logical {lg} drawn twice");
            seen[lg] = true;
            assert_eq!(l.visual(lg), v, "maps are not inverse");
            let _ = l.display_char(lg, ')');
            let _ = l.is_rtl(lg);
        }
        assert_eq!(l.visual(n + 3), n + 3);
        assert_eq!(l.logical(n + 3), n + 3);
        let _ = l.is_identity();
    }
}

/// Markdown runbooks from any repo (`lb runbook`, the GUI panel, plan tasks): parse, then build
/// every step's script with every variable set. Oracles: no panic; steps are numbered 1..=n with
/// unique names that `find` resolves; parsing is deterministic; substitution succeeds.
pub fn runbook(data: &[u8]) {
    let src = String::from_utf8_lossy(data);
    let Ok(rb) = lb_common::runbook::parse(&src) else {
        return;
    };
    let mut names = std::collections::HashSet::new();
    for (i, s) in rb.steps.iter().enumerate() {
        assert_eq!(s.index, i + 1, "step numbering");
        assert!(
            names.insert(s.name.clone()),
            "duplicate step name {}",
            s.name
        );
        if s.name.trim().parse::<usize>().is_err() {
            assert!(rb.find(&s.name).is_some(), "find by name {:?}", s.name);
        }
        assert_eq!(rb.find(&(i + 1).to_string()), Some(i), "find by number");
    }
    let again = lb_common::runbook::parse(&src).ok().map(|r| r.steps.len());
    assert_eq!(again, Some(rb.steps.len()), "parse is not deterministic");
    let vars: BTreeMap<String, String> = rb
        .vars()
        .into_iter()
        .enumerate()
        .map(|(i, v)| (v, format!("v{i} '$(x)\"")))
        .collect();
    let base = std::path::Path::new("/tmp/lb-fuzz-runbook");
    for s in &rb.steps {
        let _ = lb_common::runbook::step_script(s, rb.steps.len(), &vars, base, "zsh", true);
        // Every variable the runbook names is defined, so substitution must succeed.
        assert!(
            lb_common::runbook::substitute(&s.script, &vars).is_ok(),
            "substitution failed with every variable set"
        );
    }
    let _ = lb_common::runbook::parse_duration(&src);
    let _ = lb_common::runbook::slug(&src);
}

/// `~/.ssh/config` text, forward specs, destinations, `%` tokens, host globs and key blobs
/// (lb-remote; known_hosts lines go through the same `glob`). `Include` lines are dropped so the
/// fuzzer never reads real files. Oracles: no panic, no stack overflow, bounded time.
pub fn ssh_config(data: &[u8]) {
    use lb_remote::ssh_config::{Dest, ForwardSpec, SshConfig, expand_tokens, glob};
    let src = String::from_utf8_lossy(data);
    let text: String = src
        .lines()
        .filter(|l| !l.to_ascii_lowercase().contains("include"))
        .flat_map(|l| [l, "\n"])
        .collect();
    let dir = std::path::Path::new("/nonexistent/lb-fuzz-ssh");
    let cfg = SshConfig::parse(&text, dir);
    for alias in cfg.aliases().iter().take(8) {
        let _ = cfg.resolve(alias);
    }
    let _ = cfg.resolve("fuzz.example");
    for l in text.lines().take(64) {
        let _ = ForwardSpec::parse(l.trim());
        let _ = Dest::parse(l.trim());
        let _ = expand_tokens(l, "h", 22, "u", dir);
        if let Some((p, t)) = l.split_once(' ') {
            let _ = glob(p, t);
        }
    }
    let _ = lb_remote::known_hosts::blob_algorithm(data);
    let _ = lb_remote::known_hosts::fingerprint(data);
}

/// Private key files (lb-remote `keyfile`, v0.8). The first byte picks the kind of file, the second
/// the cipher named in it; the rest is the DER inside, or the whole text. Oracles: no panic, and an
/// answer that needs no passphrase is the same twice.
pub fn key_file(data: &[u8]) {
    use base64::Engine as _;
    use lb_remote::keyfile::{KeyFileError, read};
    let mut b = crate::Bytes::new(data);
    let (kind, cipher) = (b.u8(), b.u8());
    let rest = data.get(2..).unwrap_or_default();
    // Nobody waits for the key derivation of these two: how long it takes is up to the file.
    let (label, slow) = match kind % 6 {
        0 => ("PRIVATE KEY", false),
        1 => ("EC PRIVATE KEY", false),
        2 => ("RSA PRIVATE KEY", false),
        3 => ("ENCRYPTED PRIVATE KEY", true),
        4 => ("OPENSSH PRIVATE KEY", true),
        _ => ("", true),
    };
    let text = if label.is_empty() {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        let head = match cipher % 6 {
            0 => "DEK-Info: AES-128-CBC,00112233445566778899aabbccddeeff\n",
            1 => "DEK-Info: AES-192-CBC,00112233445566778899aabbccddeeff\n",
            2 => "DEK-Info: AES-256-CBC,00112233445566778899aabbccddeeff\n",
            3 => "DEK-Info: DES-EDE3-CBC,0011223344556677\n",
            _ => "",
        };
        let body = base64::engine::general_purpose::STANDARD.encode(rest);
        format!("-----BEGIN {label}-----\n{head}{body}\n-----END {label}-----\n")
    };
    let show = |r: Result<_, KeyFileError>| r.map(|_| ()).map_err(|e| e.to_string());
    assert_eq!(show(read(&text, None)), show(read(&text, None)));
    if !slow {
        let _ = read(&text, Some("passphrase"));
    }
}
