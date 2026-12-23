//! Expiry by age when the clock is wrong.

use super::*;

fn db_with(ages_days: &[i64], now: i64) -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(SCHEMA).unwrap();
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
