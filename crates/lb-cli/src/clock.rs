//! Clock times in output that people follow live (`lb agent watch`, `lb plan run`).

/// `HH:MM:SS` in the computer's time zone; where that is not known, UTC with a `Z`.
pub fn hms(unix_s: u64) -> String {
    #[cfg(unix)]
    if let Ok(t) = libc::time_t::try_from(unix_s) {
        // SAFETY: `tm` is plain data for which zeroes are valid, and localtime_r only writes to it.
        let tm = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            (!libc::localtime_r(&t, &mut tm).is_null()).then_some(tm)
        };
        if let Some(tm) = tm {
            return format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
        }
    }
    format!("{}Z", utc(unix_s))
}

fn utc(unix_s: u64) -> String {
    let s = unix_s % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), "00:00:00");
        assert_eq!(utc(3661), "01:01:01");
        assert_eq!(utc(86400 + 45296), "12:34:56");
    }

    /// The same as `date` prints, whatever the time zone of the machine.
    #[cfg(unix)]
    #[test]
    fn local_times_match_date() {
        let at = 1_798_000_000u64;
        let date = |args: &[&str]| {
            let o = std::process::Command::new("date")
                .args(args)
                .output()
                .ok()?;
            o.status
                .success()
                .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
        };
        // BSD, then GNU.
        let want = date(&["-r", &at.to_string(), "+%H:%M:%S"])
            .or_else(|| date(&["-d", &format!("@{at}"), "+%H:%M:%S"]))
            .expect("date");
        assert_eq!(hms(at), want);
    }
}
