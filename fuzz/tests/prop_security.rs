//! Property tests for the security-relevant pure functions (docs/SECURITY.md).

use lb_proto::frame::{FRAME_BINARY, FRAME_JSON, MAX_FRAME, decode_frame, encode_frame};
use lb_server::net::{host_allowed, origin_allowed, parse_head, token_ok};
use lb_server::upload::sanitize_name;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use std::path::Path;

fn cfg() -> ProptestConfig {
    ProptestConfig {
        cases: 3000,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x5ec_0de5_1ad1_b12d),
        ..ProptestConfig::default()
    }
}

/// Names built from the characters that matter for traversal and spoofing.
fn nasty_name() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        Just("/".to_string()),
        Just("\\".to_string()),
        Just(".".to_string()),
        Just("..".to_string()),
        Just(" ".to_string()),
        Just("\0".to_string()),
        Just("\u{202e}".to_string()),
        Just("\u{1b}[2J".to_string()),
        Just("한글".to_string()),
        Just("😀".to_string()),
        Just("CON".to_string()),
        "[a-z]{1,12}",
        any::<char>().prop_map(String::from),
    ];
    proptest::collection::vec(piece, 0..40).prop_map(|v| v.concat())
}

proptest! {
    #![proptest_config(cfg())]

    #[test]
    fn upload_names_are_one_safe_component(name in prop_oneof![nasty_name(), any::<String>()]) {
        let s = sanitize_name(&name);
        prop_assert!(!s.is_empty() && s != "." && s != "..");
        prop_assert!(!s.contains(['/', '\\', '\0']));
        prop_assert!(!s.chars().any(char::is_control));
        prop_assert!(!s.starts_with(['.', ' ']));
        prop_assert!(s.len() <= 120);
        let joined = Path::new("/x").join(&s);
        prop_assert_eq!(joined.parent(), Some(Path::new("/x")));
        prop_assert_eq!(sanitize_name(&s), s);
    }

    #[test]
    fn simple_upload_names_are_kept(stem in "[A-Za-z0-9_-]{1,50}", ext in proptest::option::of("[a-z]{1,5}"), dir in "([a-z.]{1,5}/){0,3}") {
        let base = match ext {
            Some(e) => format!("{stem}.{e}"),
            None => stem,
        };
        prop_assert_eq!(sanitize_name(&format!("{dir}{base}")), base);
    }

    #[test]
    fn token_compare_is_equality(a in "[0-9a-f]{0,70}", b in "[0-9a-f]{0,70}") {
        prop_assert_eq!(token_ok(&a, &b), a == b && !b.is_empty());
        prop_assert!(token_ok(&b, &b) || b.is_empty());
    }

    #[test]
    fn only_loopback_hosts_pass(label in "[a-z][a-z0-9-]{0,15}", tld in "[a-z]{2,6}", port in proptest::option::of(0u16..)) {
        let p = port.map(|p| format!(":{p}")).unwrap_or_default();
        let name = format!("{label}.{tld}");
        let ok = !host_allowed(Some(&format!("{name}{p}")), true);
        prop_assert!(ok);
        let ok = !host_allowed(Some(&format!("127.0.0.1.{name}{p}")), true);
        prop_assert!(ok);
        let ok = !host_allowed(Some(&format!("localhost.{name}{p}")), true);
        prop_assert!(ok);
        let ok = host_allowed(Some(&format!("{name}{p}")), false);
        prop_assert!(ok);
        let ok = host_allowed(Some(&format!("localhost{p}")), true);
        prop_assert!(ok);
        let ok = host_allowed(Some(&format!("[::1]{p}")), true);
        prop_assert!(ok);
    }

    #[test]
    fn loopback_ips_pass(b in 0u8.., c in 0u8.., d in 0u8.., port in 1u16..) {
        let ok = host_allowed(Some(&format!("127.{b}.{c}.{d}:{port}")), true);
        prop_assert!(ok);
        if b != 127 {
            let ok = !host_allowed(Some(&format!("{b}.{c}.{d}.1:{port}")), true);
            prop_assert!(ok);
        }
    }

    #[test]
    fn any_browser_origin_is_refused(o in any::<String>()) {
        prop_assert!(!origin_allowed(Some(&o), ""));
        prop_assert!(origin_allowed(None, &o));
    }

    #[test]
    fn head_parser_never_panics(buf in proptest::collection::vec(any::<u8>(), 0..300), end in 0usize..400) {
        let _ = parse_head(&buf, end);
    }

    #[test]
    fn head_parser_reads_back_what_was_sent(
        path in "/[a-z0-9/._-]{0,20}",
        query in "[a-z0-9=&]{0,20}",
        hs in proptest::collection::vec(("[A-Za-z-]{1,12}", "[ -~]{0,20}"), 0..8),
        rest in proptest::collection::vec(any::<u8>(), 0..20),
    ) {
        let mut req = format!("GET {path}?{query} HTTP/1.1\r\n");
        for (k, v) in &hs {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        let end = req.len() - 4;
        let mut buf = req.into_bytes();
        buf.extend_from_slice(&rest);
        let h = parse_head(&buf, end).expect("valid head");
        prop_assert_eq!(&h.path, &path);
        prop_assert_eq!(&h.query, &query);
        prop_assert_eq!(h.headers.len(), hs.len());
        for ((k, v), (hk, hv)) in hs.iter().zip(&h.headers) {
            prop_assert_eq!(k, hk);
            prop_assert_eq!(v.trim(), hv.as_str());
        }
        prop_assert_eq!(&h.rest, &rest);
    }

    #[test]
    fn shell_words_round_trip(words in proptest::collection::vec("[^\0]{1,12}", 0..8)) {
        let joined = lb_term::shell_join(&words);
        prop_assert_eq!(lb_term::shell_split(&joined), words);
    }

    #[test]
    fn frames_round_trip(parts in proptest::collection::vec((any::<bool>(), proptest::collection::vec(any::<u8>(), 0..64)), 0..8)) {
        let mut buf = Vec::new();
        for (json, p) in &parts {
            encode_frame(if *json { FRAME_JSON } else { FRAME_BINARY }, p, &mut buf);
        }
        let mut off = 0;
        for (json, p) in &parts {
            let (k, payload, used) = decode_frame(&buf[off..]).unwrap().unwrap();
            prop_assert_eq!(k, if *json { FRAME_JSON } else { FRAME_BINARY });
            prop_assert_eq!(payload, &p[..]);
            off += used;
        }
        prop_assert_eq!(off, buf.len());
    }

    #[test]
    fn random_frames_are_bounded(buf in proptest::collection::vec(any::<u8>(), 0..64), len in any::<u32>()) {
        let mut b = buf.clone();
        if b.len() >= 5 {
            b[1..5].copy_from_slice(&len.to_le_bytes());
        }
        if let Ok(Some((_, payload, used))) = decode_frame(&b) {
            prop_assert!(payload.len() <= MAX_FRAME);
            prop_assert!(used <= b.len());
        }
    }

    #[test]
    fn links_are_well_formed(text in any::<String>()) {
        let found = lb_term::links::find_links(&text);
        let mut last = 0;
        for l in &found {
            prop_assert!(l.range.start >= last && l.range.start < l.range.end && l.range.end <= text.len());
            prop_assert!(text.is_char_boundary(l.range.start) && text.is_char_boundary(l.range.end));
            last = l.range.end;
        }
    }

    #[test]
    fn plain_urls_are_found_exactly(host in "[a-z]{1,10}", tld in "[a-z]{2,4}", path in "[a-z0-9]{0,10}", pre in "[a-z ]{0,10}", post in "[a-z ]{0,10}") {
        let url = format!("https://{host}.{tld}/{path}");
        let text = format!("{pre} {url} {post}");
        let found = lb_term::links::find_links(&text);
        prop_assert!(found.iter().any(|l| text[l.range.clone()] == url), "{text:?} -> {found:?}");
    }
}
