//! The time an attempt worked, when the computer's clock is set while it works.

use super::*;
use crate::shareclock::{self, Reading};

fn attempt() -> Attempt {
    serde_json::from_value(json!({
        "id": "claude-1", "kind": "claude", "command": ["claude"], "state": "running",
        "started_at": 1_800_000_000,
    }))
    .unwrap()
}

#[test]
fn setting_the_clock_does_not_change_the_time_worked() {
    const HOUR: u64 = 3_600_000;
    let mut a = attempt();
    assert_eq!(a.elapsed_ms(), Some(0));
    a.begin();
    let start = shareclock::now();
    for wall_ms in [0, start.wall_ms - 72 * HOUR, start.wall_ms + 72 * HOUR] {
        let later = Reading {
            wall_ms,
            up_ms: start.up_ms + HOUR,
            boot: start.boot.clone(),
        };
        let worked = a.stretch(&later);
        assert!((HOUR..HOUR + 1000).contains(&worked), "{worked}");
    }
    assert!(a.pause());
    assert!(!a.pause(), "counted once");
    let worked = a.elapsed_ms().unwrap();
    assert!(worked < 60_000, "{worked}");
    // Asked for more: the time in between does not count.
    a.begin();
    assert!(a.elapsed_ms().unwrap() < worked + 60_000);
}

#[test]
fn a_start_from_an_older_file_still_counts() {
    let mut a = attempt();
    let now = shareclock::now();
    a.since_ms = Some(now.wall_ms - 5000);
    let worked = a.stretch(&now);
    assert_eq!(worked, 5000);
}
