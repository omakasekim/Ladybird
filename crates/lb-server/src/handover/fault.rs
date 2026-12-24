//! Faults on purpose, for the tests: `LADYBIRDD_FAULT=<stage>:<crash|hang|exit|kill|slow>`, several with a comma
//! in between. Each stage belongs to one of the programs that take part, so the others go on. `slow` waits a
//! moment there, for what may happen just then.
//! `LADYBIRDD_PATIENCE_MS` is how long anybody waits for anything. There is nothing of this in a release build.

use std::time::Duration;

/// The stage is reached.
#[cfg(debug_assertions)]
pub(crate) fn at(stage: &str) {
    let Ok(all) = std::env::var("LADYBIRDD_FAULT") else {
        return;
    };
    let wanted = all.split(',').filter_map(|f| f.split_once(':'));
    for (_, kind) in wanted.filter(|(s, _)| *s == stage) {
        lb_common::errln!("ladybirdd: fault at {stage}: {kind}");
        match kind {
            "crash" => std::process::abort(),
            "exit" => std::process::exit(3),
            "slow" => std::thread::sleep(Duration::from_millis(100)),
            "hang" => for_ever(),
            "kill" => {
                // SAFETY: kill(2) takes no pointers.
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                // macOS may give the signal to another thread. When this one executes the new program first,
                // it is lost with that thread.
                for_ever()
            }
            _ => lb_common::errln!("ladybirdd: unknown fault {kind}"),
        }
    }
}

#[cfg(debug_assertions)]
fn for_ever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(not(debug_assertions))]
pub(crate) fn at(_: &str) {}

/// Whether the stage is to fail in an ordinary way.
#[cfg(debug_assertions)]
pub(crate) fn fails(stage: &str) -> bool {
    std::env::var("LADYBIRDD_FAULT").is_ok_and(|all| {
        all.split(',')
            .any(|f| f.split_once(':') == Some((stage, "fail")))
    })
}

#[cfg(not(debug_assertions))]
pub(crate) fn fails(_: &str) -> bool {
    false
}

/// How long to wait for something that usually may take so long.
#[cfg(debug_assertions)]
pub(crate) fn patience(usual: Duration) -> Duration {
    let ms = std::env::var("LADYBIRDD_PATIENCE_MS");
    let ms = ms.ok().and_then(|v| v.parse().ok());
    ms.map_or(usual, Duration::from_millis)
}

#[cfg(not(debug_assertions))]
pub(crate) fn patience(usual: Duration) -> Duration {
    usual
}
