//! Persistent frecency store for command palette entries.
//!
//! Entries are keyed by a stable string (action name, `"action:<args-json>"`,
//! `"theme:<name>"`, or `"mode:<name>"`).
//!
//! ## Scoring model
//!
//! Each entry stores a total use `count` and its `last_used` Unix timestamp in seconds.
//! `score(key, now_secs)` multiplies `count` by a recency bucket weight based on
//! `age = now_secs.saturating_sub(last_used)`:
//!
//! - `< 1 hour` (`age < 3_600`): `4.0`
//! - `< 1 day` (`age < 86_400`): `2.0`
//! - `< 1 week` (`age < 604_800`): `1.0`
//! - `>= 1 week`: `0.5`
//!
//! Using `saturating_sub` treats future timestamps (minor clock skew) as age 0.
//!
//! The store is capped at [`MAX_ENTRIES`] (200). When recording exceeds the cap, the entry with
//! the lowest score at `now_secs` is evicted (breaking ties by oldest `last_used`, then key).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum number of entries retained in a [`Recents`] store.
pub const MAX_ENTRIES: usize = 200;

const HOUR_SECS: u64 = 3_600;
const DAY_SECS: u64 = 86_400;
const WEEK_SECS: u64 = 604_800;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    count: u32,
    last_used: u64,
}

/// Frecency store for palette entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recents {
    entries: BTreeMap<String, Entry>,
}

fn recency_weight(age_secs: u64) -> f32 {
    if age_secs < HOUR_SECS {
        4.0
    } else if age_secs < DAY_SECS {
        2.0
    } else if age_secs < WEEK_SECS {
        1.0
    } else {
        0.5
    }
}

/// Bonus added to a fuzzy match score for a palette entry with frecency `score`.
///
/// In `fuzzy::Matcher`, a strong prefix/boundary match scores roughly 100+ points above a weak
/// mid-string match. Using a capped log curve:
///
/// `bonus = round(12.0 * ln(1.0 + score)).clamp(0, 60)`
///
/// gives ~+19 after 1 recent use (`score = 4`), ~+31 after 3 (`12`), ~+45 after 10 (`40`), and
/// caps at `+60`. Frequently used actions float to the top among tied or near-tied fuzzy matches,
/// while a much better fuzzy match still wins.
pub fn frecency_bonus(score: f32) -> i32 {
    if !score.is_finite() || score <= 0.0 {
        return 0;
    }
    (12.0 * (1.0 + score).ln()).round().clamp(0.0, 60.0) as i32
}

impl Recents {
    /// Creates an empty store.
    #[allow(dead_code)] // public Recents API
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored entries.
    #[allow(dead_code)] // public Recents API
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries are stored.
    #[allow(dead_code)] // public Recents API
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records a use of `key` at `now_secs` (Unix seconds).
    ///
    /// Evicts the lowest-scoring entry if the store exceeds [`MAX_ENTRIES`].
    pub fn record(&mut self, key: &str, now_secs: u64) {
        if key.is_empty() {
            return;
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.count = entry.count.saturating_add(1);
            entry.last_used = entry.last_used.max(now_secs);
        } else {
            self.entries.insert(
                key.to_string(),
                Entry {
                    count: 1,
                    last_used: now_secs,
                },
            );
            self.trim(now_secs);
        }
    }

    /// Returns the frecency score for `key` at `now_secs` (`0.0` if absent).
    pub fn score(&self, key: &str, now_secs: u64) -> f32 {
        let Some(entry) = self.entries.get(key) else {
            return 0.0;
        };
        if entry.count == 0 {
            return 0.0;
        }
        let age = now_secs.saturating_sub(entry.last_used);
        entry.count as f32 * recency_weight(age)
    }

    fn trim(&mut self, now_secs: u64) {
        while self.entries.len() > MAX_ENTRIES {
            let victim = self
                .entries
                .iter()
                .min_by(|(ka, ea), (kb, eb)| {
                    let sa =
                        ea.count as f32 * recency_weight(now_secs.saturating_sub(ea.last_used));
                    let sb =
                        eb.count as f32 * recency_weight(now_secs.saturating_sub(eb.last_used));
                    sa.total_cmp(&sb)
                        .then_with(|| ea.last_used.cmp(&eb.last_used))
                        .then_with(|| ka.cmp(kb))
                })
                .map(|(k, _)| k.clone());
            if let Some(k) = victim {
                self.entries.remove(&k);
            } else {
                break;
            }
        }
    }

    /// Serializes the store to JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.entries).unwrap_or_else(|_| "{}".to_string())
    }

    /// Deserializes a store from JSON. Invalid or malformed input yields an empty store.
    pub fn from_json(input: &str) -> Self {
        let Ok(mut entries) = serde_json::from_str::<BTreeMap<String, Entry>>(input) else {
            return Self::default();
        };
        entries.retain(|k, e| !k.is_empty() && e.count > 0);
        let ref_now = entries.values().map(|e| e.last_used).max().unwrap_or(0);
        let mut r = Self { entries };
        r.trim(ref_now);
        r
    }

    /// Loads a store from `path`. Missing, unreadable, or corrupt files yield an empty store.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::from_json(&s),
            Err(_) => Self::default(),
        }
    }

    /// Atomically writes the store to `path` via a sibling temporary file and rename.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("recents");
        let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
        let data = self.to_json();
        let write_res = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(data.as_bytes())?;
            file.flush()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_and_bucket_decay() {
        let mut r = Recents::new();
        let t0 = 1_000_000;
        r.record("split.right", t0);
        r.record("split.right", t0);
        assert_eq!(r.score("missing", t0), 0.0);
        assert_eq!(r.score("split.right", t0), 8.0, "<1h x4");
        assert_eq!(r.score("split.right", t0 + HOUR_SECS - 1), 8.0, "still <1h");
        assert_eq!(r.score("split.right", t0 + HOUR_SECS), 4.0, "<1d x2");
        assert_eq!(r.score("split.right", t0 + DAY_SECS), 2.0, "<1w x1");
        assert_eq!(r.score("split.right", t0 + WEEK_SECS), 1.0, "older x0.5");
        assert_eq!(r.score("split.right", t0 - 10), 8.0, "clock skew safe");
    }

    #[test]
    fn frecency_bonus_is_bounded() {
        assert_eq!(frecency_bonus(0.0), 0);
        assert_eq!(frecency_bonus(-5.0), 0);
        assert_eq!(frecency_bonus(f32::NAN), 0);
        let one = frecency_bonus(4.0);
        let three = frecency_bonus(12.0);
        let huge = frecency_bonus(100_000.0);
        assert!(one > 0 && three > one);
        assert_eq!(huge, 60);
    }

    #[test]
    fn json_round_trip_and_garbage_tolerance() {
        let mut r = Recents::new();
        r.record("split.right", 100);
        r.record("split.right", 200);
        r.record("theme:Ladybird Day", 150);
        let json = r.to_json();
        let parsed = Recents::from_json(&json);
        assert_eq!(parsed, r);

        for bad in [
            "",
            "not json",
            "[]",
            "42",
            "{\"a\": \"bad\"}",
            "{\"a\": {\"count\": -1, \"last_used\": 10}}",
            "{\"a\": {\"count\": 1}}",
        ] {
            let empty = Recents::from_json(bad);
            assert!(empty.is_empty(), "expected empty store for {bad:?}");
        }

        // Zero-count and empty-key entries are discarded.
        let filtered = Recents::from_json(
            r#"{"": {"count": 2, "last_used": 10}, "zero": {"count": 0, "last_used": 10}, "ok": {"count": 1, "last_used": 10}}"#,
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered.score("ok", 10), 4.0);
    }

    #[test]
    fn cap_evicts_lowest_score() {
        let mut r = Recents::new();
        let t = 50_000;
        r.record("weak", t);
        r.record("strong", t);
        r.record("strong", t);
        for i in 0..MAX_ENTRIES {
            let k = format!("k{i:03}");
            r.record(&k, t + 10);
            r.record(&k, t + 10);
        }
        assert_eq!(r.len(), MAX_ENTRIES);
        assert_eq!(r.score("weak", t + 10), 0.0, "lowest score evicted");
        assert!(r.score("strong", t + 10) > 0.0, "higher score kept");

        // Also enforce cap on deserialization.
        let mut raw = BTreeMap::new();
        for i in 0..(MAX_ENTRIES + 25) {
            raw.insert(
                format!("e{i:03}"),
                Entry {
                    count: if i == 0 { 1 } else { 5 },
                    last_used: t,
                },
            );
        }
        let s = serde_json::to_string(&raw).unwrap();
        let loaded = Recents::from_json(&s);
        assert_eq!(loaded.len(), MAX_ENTRIES);
        assert_eq!(loaded.score("e000", t), 0.0);
    }

    #[test]
    fn load_and_atomic_save_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/recents.json");
        assert!(Recents::load(&path).is_empty());

        let mut r = Recents::new();
        r.record("tab.new", 500);
        r.save(&path).unwrap();
        assert_eq!(Recents::load(&path), r);

        // No stray temp files left behind.
        let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);

        // Corrupt file on disk yields an empty store rather than panicking.
        std::fs::write(&path, "{broken").unwrap();
        assert!(Recents::load(&path).is_empty());
    }
}
