use super::*;
use std::collections::BTreeSet;

fn table(l: Locale) -> &'static [(K, &'static str)] {
    match l {
        Locale::En => en::TABLE,
        Locale::Ko => ko::TABLE,
    }
}

fn placeholders(s: &str) -> BTreeSet<u8> {
    let b = s.as_bytes();
    (0..b.len().saturating_sub(2))
        .filter(|&i| b[i] == b'{' && b[i + 1].is_ascii_digit() && b[i + 2] == b'}')
        .map(|i| b[i + 1] - b'0')
        .collect()
}

#[test]
fn every_key_exists_in_every_table() {
    for l in Locale::ALL {
        let keys: Vec<K> = table(l).iter().map(|(k, _)| *k).collect();
        let set: BTreeSet<usize> = keys.iter().map(|k| *k as usize).collect();
        assert_eq!(set.len(), keys.len(), "{l:?}: a key is listed twice");
        for k in K::ALL {
            assert!(
                keys.contains(k),
                "{l:?} table has no string for {}",
                k.name()
            );
            assert!(
                !text(l, *k).trim().is_empty(),
                "{l:?} {} is blank",
                k.name()
            );
        }
        assert_eq!(keys.len(), K::COUNT, "{l:?}: unknown extra keys");
    }
}

#[test]
fn placeholders_match_across_tables() {
    for k in K::ALL {
        let en = placeholders(text(Locale::En, *k));
        let ko = placeholders(text(Locale::Ko, *k));
        assert_eq!(en, ko, "{}: {{n}} placeholders differ", k.name());
    }
}

/// How a Korean particle is written depends on the sound before it, which nobody can tell from
/// "api", "zsh" or "v2". So none follows a name: a noun stands between them ("api 패널을").
#[test]
fn no_korean_particle_depends_on_a_name() {
    const PAIRS: [&str; 5] = ["을(를)", "이(가)", "은(는)", "과(와)", "(으)로"];
    const CHANGING: [&str; 11] = [
        "을", "를", "이", "가", "은", "는", "과", "와", "으로", "로", "이나",
    ];
    // Words that begin like a particle, right after a count or a name.
    let word = |rest: &str| {
        CHANGING.iter().any(|p| {
            rest.strip_prefix(p)
                .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric()))
        })
    };
    let mut bad = Vec::new();
    for k in K::ALL {
        let s = text(Locale::Ko, *k);
        let after = s.match_indices('}').map(|(i, _)| &s[i + 1..]);
        if PAIRS.iter().any(|p| s.contains(p)) || after.clone().any(word) {
            bad.push(format!("{}: {s:?}", k.name()));
        }
    }
    assert!(
        bad.is_empty(),
        "put a noun between the name and the particle:\n{}",
        bad.join("\n")
    );
    let prev = current();
    set(Locale::Ko);
    assert_eq!(f(K::ClosePaneAsk, &["api"]), "api 패널을 닫을까요?");
    assert_eq!(
        f(K::SetRemoveServer, &["devbox"]),
        "devbox 서버를 제거할까요?"
    );
    set(prev);
}

#[test]
fn words_go_with_their_count() {
    let prev = current();
    set(Locale::En);
    let body = |c, n| f(K::RvConfirmMergeBody, &[c, n]);
    assert_eq!(body("1", "3"), "1 commit, 3 files.");
    assert_eq!(body("0", "1"), "0 commits, 1 file.");
    let first = |n| f(K::RvConfirmCommit, &[n]);
    assert_eq!(first("1"), "1 uncommitted file is committed first.");
    assert_eq!(first("12"), "12 uncommitted files are committed first.");
    assert_eq!(f(K::AgAsking, &["1"]), "1 needs you");
    // What is put in is left as it is.
    assert_eq!(f(K::ClosePaneAsk, &["a[b|c]"]), "Close pane a[b|c]?");
    set(prev);
}

#[test]
fn korean_table_is_korean() {
    // Guard against copy-pasted English: most Korean strings contain Hangul. The exceptions
    // are pure formats like "{0}, {1}".
    let hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
    let english_left: Vec<&str> = K::ALL
        .iter()
        .filter(|k| !hangul(text(Locale::Ko, **k)))
        .map(|k| k.name())
        .collect();
    assert_eq!(english_left, ["AxPaneLabel"], "untranslated Korean strings");
}

#[test]
fn formatting_and_reordering() {
    let prev = current();
    set(Locale::En);
    assert_eq!(f(K::PasteTitle, &["6.0 MB"]), "Paste 6.0 MB?");
    assert_eq!(f(K::TabsMany, &["3"]), "3 tabs");
    // A missing argument drops the placeholder instead of panicking.
    assert_eq!(f(K::EnterMode, &[]), "Enter mode: ");
    set(Locale::Ko);
    assert_eq!(f(K::TabsMany, &["3"]), "탭 3개");
    assert_eq!(f(K::PasteTitle, &["6.0 MB"]), "6.0 MB 붙여넣을까요?");
    assert_eq!(action("split.right"), Some("오른쪽으로 분할"));
    assert_eq!(action("no.such"), None);
    set(prev);
}

#[test]
fn locale_is_per_thread() {
    set(Locale::Ko);
    let other = std::thread::spawn(current).join().unwrap();
    assert_eq!(other, Locale::En, "a new thread starts in English");
    assert!(set(Locale::En));
    assert!(!set(Locale::En));
}

#[test]
fn tags_and_system_choice() {
    assert_eq!(Locale::from_tag("ko-KR"), Some(Locale::Ko));
    assert_eq!(Locale::from_tag("ko_KR.UTF-8"), Some(Locale::Ko));
    assert_eq!(Locale::from_tag("en-US"), Some(Locale::En));
    assert_eq!(Locale::from_tag("C"), Some(Locale::En));
    assert_eq!(Locale::from_tag("ja-JP"), None);
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    // macOS order wins: Japanese is unsupported, Korean is next.
    assert_eq!(
        pick_system(&s(&["ja-JP", "ko-KR", "en-US"]), &s(&["en_US.UTF-8"])),
        Locale::Ko
    );
    assert_eq!(
        pick_system(&s(&["en-KR"]), &s(&["ko_KR.UTF-8"])),
        Locale::En
    );
    // No OS list: LC_ALL / LC_MESSAGES / LANG, empty values skipped.
    assert_eq!(pick_system(&[], &s(&["", "ko_KR.UTF-8"])), Locale::Ko);
    assert_eq!(pick_system(&[], &s(&["fr_FR.UTF-8"])), Locale::En);
    // Explicit settings beat the system.
    assert_eq!(resolve(Some("ko")), Locale::Ko);
    assert_eq!(resolve(Some(" en ")), Locale::En);
    assert_eq!(resolve(Some("auto")), system());
    assert_eq!(resolve(None), system());
}
