//! Expiry by age when the clock is wrong.

use super::*;

fn db_with(ages_days: &[i64], now: i64) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SCHEMA).unwrap();
    dates::upgrade(&db).unwrap();
    for a in ages_days {
        db.execute(
            "INSERT INTO cmd(command, start_ms) VALUES ('x', ?)",
            [now - a * DAY_MS],
        )
        .unwrap();
    }
    db
}

fn count(db: &Connection) -> i64 {
    db.query_row("SELECT COUNT(*) FROM cmd", [], |r| r.get(0))
        .unwrap()
}

/// Both clocks at `wall`, one hour after the computer started.
fn clocks(wall: i64, up_ms: u64) -> crate::shareclock::Reading {
    crate::shareclock::Reading {
        wall_ms: wall as u64,
        up_ms,
        boot: "this".into(),
    }
}

/// `prune_at` when nothing is known but the computer's clock.
fn prune_at(db: &Connection, cfg: &Cfg, now: i64) -> rusqlite::Result<u64> {
    let dates = Dates::new(db, &clocks(now, 3_600_000)).unwrap();
    super::prune_at(db, cfg, now, &dates)
}

fn cfg() -> Cfg {
    Cfg::from(&json!({ "retention_days": 30 }))
}

#[test]
fn a_clock_years_ahead_deletes_nothing() {
    let now = now_ms();
    for looked_before in [true, false] {
        let db = db_with(&[0, 5, 40], now);
        if looked_before {
            assert_eq!(prune_at(&db, &cfg(), now).unwrap(), 1, "the normal expiry");
        }
        let left = count(&db);
        let wrong = now + 30 * 365 * DAY_MS;
        for hours in [0, 1, 48] {
            prune_at(&db, &cfg(), wrong + hours * 3_600_000).unwrap();
        }
        assert_eq!(count(&db), left);
        // The clock is right again: expiry goes on as if nothing had happened.
        prune_at(&db, &cfg(), now + DAY_MS).unwrap();
        assert_eq!(count(&db), 2);
        prune_at(&db, &cfg(), now + 31 * DAY_MS).unwrap();
        assert_eq!(count(&db), 0);
    }
}

#[test]
fn after_a_long_break_expiry_resumes_within_a_week() {
    let now = now_ms();
    let db = db_with(&[0], now);
    prune_at(&db, &cfg(), now).unwrap();
    let back = now + 400 * DAY_MS;
    prune_at(&db, &cfg(), back).unwrap();
    assert_eq!(count(&db), 1);
    prune_at(&db, &cfg(), back + 8 * DAY_MS).unwrap();
    assert_eq!(count(&db), 0);
}

const HOUR_MS: i64 = 3_600_000;

/// Ages and `since` go by the time that has passed, whatever the clock says now or said then.
#[test]
fn ages_stay_when_the_clock_is_set() {
    let now = now_ms();
    let up = 10 * HOUR_MS;
    let mut db = db_with(&[], now);
    let row = |db: &mut Connection, cmd: &str, wall: i64, up_ms: Option<i64>, boot: &str| {
        db.execute("INSERT OR IGNORE INTO boots(boot) VALUES (?)", [boot])
            .unwrap();
        db.execute(
            "INSERT INTO cmd(command, start_ms, up_ms, boot)
             SELECT ?, ?, ?, id FROM boots WHERE boot = ?",
            rusqlite::params![cmd, wall, up_ms, boot],
        )
        .unwrap();
    };
    // From an older server, from before the computer was restarted, and from this start of it: when
    // the clock was right, and when it was a year behind.
    row(&mut db, "old", now - 30 * HOUR_MS, None, "this");
    row(&mut db, "before", now - 20 * HOUR_MS, Some(up), "last");
    row(
        &mut db,
        "right",
        now - 3 * HOUR_MS,
        Some(up - 3 * HOUR_MS),
        "this",
    );
    let behind = now - 365 * DAY_MS - 2 * HOUR_MS;
    row(&mut db, "behind", behind, Some(up - 2 * HOUR_MS), "this");
    let mut dates = Dates::new(&db, &clocks(now, up as u64)).unwrap();
    let ages = |dates: &Dates, wall: i64, since: Option<i64>| -> Vec<(String, i64)> {
        let q = Query {
            limit: 10,
            since_ms: since,
            ..Default::default()
        };
        let v = search(&db, &q, dates).unwrap();
        let age = |e: &Value| {
            let start = e["start"].as_i64().unwrap();
            (
                e["command"].as_str().unwrap().to_string(),
                (wall - start) / HOUR_MS,
            )
        };
        v["entries"].as_array().unwrap().iter().map(age).collect()
    };
    let list = |v: &[(&str, i64)]| -> Vec<(String, i64)> {
        v.iter().map(|(c, a)| (c.to_string(), *a)).collect()
    };
    let all = [("behind", 2), ("right", 3), ("before", 20), ("old", 30)];
    assert_eq!(ages(&dates, now, None), list(&all));
    let recent = |wall: i64| Some(wall - 4 * HOUR_MS);
    assert_eq!(ages(&dates, now, recent(now)), list(&all[..2]));
    // An hour later the clock is set ten hours ahead, then right again.
    let later = up + HOUR_MS;
    let ahead = now + 11 * HOUR_MS;
    dates.update(&db, &clocks(ahead, later as u64)).unwrap();
    let moved = [("behind", 3), ("right", 4), ("before", 31), ("old", 41)];
    assert_eq!(ages(&dates, ahead, None), list(&moved));
    assert_eq!(
        ages(&dates, ahead, Some(ahead - 5 * HOUR_MS)),
        list(&moved[..2])
    );
    let again = now + HOUR_MS;
    dates.update(&db, &clocks(again, later as u64)).unwrap();
    let all = [("behind", 3), ("right", 4), ("before", 21), ("old", 31)];
    assert_eq!(ages(&dates, again, None), list(&all));
    // One entry and the expiry go by the same time: a year behind is no year ago.
    let e = get(&db, 4, &dates).unwrap();
    assert_eq!((again - e["entry"]["start"].as_i64().unwrap()) / HOUR_MS, 3);
    super::prune_at(&db, &cfg(), again, &dates).unwrap();
    assert_eq!(count(&db), 4);
    // What was written is still there.
    let kept: i64 = db
        .query_row("SELECT start_ms FROM cmd WHERE id = 4", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, behind);
}

/// A clock that a time server keeps right is never exactly the other one: that moves nothing, and the
/// index on the start is used.
#[test]
fn a_clock_that_was_not_set_changes_nothing() {
    let now = now_ms();
    let db = db_with(&[], now);
    let boot = Dates::boot_of(&db, &clocks(now, 0)).unwrap();
    let up = 20 * DAY_MS;
    db.execute(
        "INSERT INTO cmd(command, start_ms, up_ms, boot) VALUES ('x', ?, ?, ?)",
        // Ten days ago, and the two clocks drifted apart by half a minute since.
        [now - 10 * DAY_MS + 30_000, up - 10 * DAY_MS, boot],
    )
    .unwrap();
    let dates = Dates::new(&db, &clocks(now, up as u64)).unwrap();
    assert_eq!(dates.start(), "start_ms");
}

/// A history from before 1.0 gets the new columns once, and an older server can go on with it.
#[test]
fn an_old_history_is_upgraded() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SCHEMA).unwrap();
    db.execute("INSERT INTO cmd(command, start_ms) VALUES ('old', 5)", [])
        .unwrap();
    dates::upgrade(&db).unwrap();
    dates::upgrade(&db).unwrap();
    let mut new = [Record {
        command: "new".into(),
        // The clock was a year behind when it began.
        start_ms: now_ms() - 365 * DAY_MS,
        up_ms: i64::try_from(crate::shareclock::now().up_ms).ok(),
        ..Default::default()
    }];
    insert(&db, &mut new).unwrap();
    let start: i64 = db
        .query_row("SELECT start_ms FROM cmd WHERE id = 2", [], |r| r.get(0))
        .unwrap();
    assert!((now_ms() - start).abs() < 5000);
    db.execute("INSERT INTO cmd(command, start_ms) VALUES ('older', 7)", [])
        .unwrap();
    let boots: Vec<Option<i64>> = db
        .prepare("SELECT boot FROM cmd ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(boots, [None, Some(1), None]);
}
