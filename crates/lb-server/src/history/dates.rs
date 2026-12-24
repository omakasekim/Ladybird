//! When a command ran, also after the computer's clock was set.
//!
//! An entry keeps two times: what the computer's clock said (`start_ms`), and the time since the
//! computer started (`up_ms`, with the start it counts from in `boot`), which nothing sets. As long as
//! the computer was not restarted, the second says exactly how long ago the command ran, and what
//! the clock would have said if it had been right as it is now. So `start` in an answer minus the
//! `now` next to it is the age, whatever happened to the clock in between.
//!
//! `start_ms` itself stays as it was written: a clock that is wrong for an hour changes nothing for
//! good. After a restart of the computer it is all there is.

use crate::shareclock::Reading;
use rusqlite::{Connection, OptionalExtension};

/// The clocks differ by less than this without anybody setting one.
const SLACK_MS: i64 = 2000;
/// A clock that a time server keeps right gains or loses this much against the other: one in 5000,
/// about 17 seconds a day.
const DRIFT: i64 = 5000;

/// What to take for the start of an entry.
pub struct Dates {
    /// Row in `boots` of this start of the computer.
    boot: i64,
    /// The computer's clock against the time since the start, when that was looked at last.
    offset: i64,
    /// An expression over the columns of `cmd`: `start_ms` alone while the clock was never set.
    start: String,
}

fn offset(now: &Reading) -> i64 {
    signed(now.wall_ms).saturating_sub(signed(now.up_ms))
}

fn signed(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

/// Add what a database from before 1.0 does not have. Older servers leave it empty.
pub fn upgrade(db: &Connection) -> rusqlite::Result<()> {
    let has = |col: &str| {
        db.query_row(
            "SELECT 1 FROM pragma_table_info('cmd') WHERE name = ?",
            [col],
            |_| Ok(()),
        )
        .optional()
    };
    for col in ["boot", "up_ms"] {
        if has(col)?.is_none() {
            db.execute_batch(&format!("ALTER TABLE cmd ADD COLUMN {col} INTEGER"))?;
        }
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS boots(id INTEGER PRIMARY KEY, boot TEXT NOT NULL UNIQUE)",
    )
}

/// The start of a command that ends now: the clock may have been set while it ran.
pub fn started(start_ms: i64, up_ms: Option<i64>, now: &Reading) -> i64 {
    match up_ms.map(|up| up + offset(now)) {
        Some(t) if (t - start_ms).abs() > SLACK_MS => t,
        _ => start_ms,
    }
}

impl Dates {
    pub fn new(db: &Connection, now: &Reading) -> rusqlite::Result<Dates> {
        let mut d = Dates {
            boot: Dates::boot_of(db, now)?,
            offset: offset(now),
            start: String::new(),
        };
        d.look(db, now)?;
        Ok(d)
    }

    /// Row in `boots` of this start of the computer.
    pub fn boot_of(db: &Connection, now: &Reading) -> rusqlite::Result<i64> {
        let known = db
            .query_row("SELECT id FROM boots WHERE boot = ?", [&now.boot], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(id) = known {
            return Ok(id);
        }
        db.execute("INSERT INTO boots(boot) VALUES (?)", [&now.boot])?;
        Ok(db.last_insert_rowid())
    }

    /// The clocks were read: was one of them set since the last time?
    pub fn update(&mut self, db: &Connection, now: &Reading) -> rusqlite::Result<()> {
        // Another number: a damaged database was replaced by a new one.
        let boot = Dates::boot_of(db, now)?;
        if boot != self.boot || (offset(now) - self.offset).abs() >= SLACK_MS / 2 {
            self.boot = boot;
            self.offset = offset(now);
            self.look(db, now)?;
        }
        Ok(())
    }

    /// While no entry disagrees, the plain column is the start, and its index is used.
    fn look(&mut self, db: &Connection, now: &Reading) -> rusqlite::Result<()> {
        let (boot, off, up) = (self.boot, self.offset, signed(now.up_ms));
        let set = format!(
            "boot = {boot} AND up_ms IS NOT NULL
             AND ABS(start_ms - up_ms - ({off})) > {SLACK_MS} + ABS({up} - up_ms) / {DRIFT}"
        );
        let differs: bool = db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM cmd WHERE {set})"),
            [],
            |r| r.get(0),
        )?;
        self.start = if differs {
            format!("(CASE WHEN {set} THEN up_ms + ({off}) ELSE start_ms END)")
        } else {
            "start_ms".into()
        };
        Ok(())
    }

    /// SQL for the time an entry started, on the clock as it is now.
    pub fn start(&self) -> &str {
        &self.start
    }
}
