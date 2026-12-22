//! Windows console helpers: raw terminal mode, terminal size, TTY detection, process termination.

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleMode,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

fn std_handle(kind: u32) -> Option<HANDLE> {
    // SAFETY: GetStdHandle with a standard handle constant returns a borrowed process handle,
    // null, or INVALID_HANDLE_VALUE.
    let h = unsafe { GetStdHandle(kind) };
    (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(h)
}

pub struct RawMode {
    stdin: HANDLE,
    stdout: HANDLE,
    orig_in: CONSOLE_MODE,
    orig_out: CONSOLE_MODE,
}

impl RawMode {
    pub fn enter() -> Result<RawMode> {
        let stdin = std_handle(STD_INPUT_HANDLE)
            .ok_or_else(|| anyhow::anyhow!("lb attach needs a terminal on stdin"))?;
        let stdout = std_handle(STD_OUTPUT_HANDLE)
            .ok_or_else(|| anyhow::anyhow!("lb attach needs a terminal on stdout"))?;

        let mut orig_in: CONSOLE_MODE = 0;
        // SAFETY: `stdin` is a valid console handle and `orig_in` is a valid out-pointer.
        if unsafe { GetConsoleMode(stdin, &mut orig_in) } == 0 {
            bail!("lb attach needs a terminal on stdin");
        }
        let mut orig_out: CONSOLE_MODE = 0;
        // SAFETY: `stdout` is a valid console handle and `orig_out` is a valid out-pointer.
        if unsafe { GetConsoleMode(stdout, &mut orig_out) } == 0 {
            bail!("lb attach needs a terminal on stdout");
        }

        let raw_in = (orig_in & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT))
            | ENABLE_VIRTUAL_TERMINAL_INPUT;
        let raw_out = orig_out | ENABLE_VIRTUAL_TERMINAL_PROCESSING;

        // SAFETY: `stdin` is a valid console handle obtained from GetStdHandle.
        if unsafe { SetConsoleMode(stdin, raw_in) } == 0 {
            return Err(std::io::Error::last_os_error()).context("setting raw console input mode");
        }
        // SAFETY: `stdout` is a valid console handle obtained from GetStdHandle.
        if unsafe { SetConsoleMode(stdout, raw_out) } == 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: Best-effort restore of the original stdin console mode.
            unsafe { SetConsoleMode(stdin, orig_in) };
            return Err(err).context("enabling virtual terminal output processing");
        }

        Ok(RawMode {
            stdin,
            stdout,
            orig_in,
            orig_out,
        })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        // SAFETY: Restoring original modes on borrowed standard handles obtained in `enter`.
        unsafe {
            SetConsoleMode(self.stdin, self.orig_in);
            SetConsoleMode(self.stdout, self.orig_out);
        }
    }
}

pub fn is_tty() -> bool {
    let Some(stdin) = std_handle(STD_INPUT_HANDLE) else {
        return false;
    };
    let mut mode: CONSOLE_MODE = 0;
    // SAFETY: `stdin` is a non-null, non-invalid standard handle and `mode` is a valid out-pointer.
    unsafe { GetConsoleMode(stdin, &mut mode) != 0 }
}

pub fn term_size() -> Option<(u16, u16)> {
    let stdout = std_handle(STD_OUTPUT_HANDLE)?;
    // SAFETY: CONSOLE_SCREEN_BUFFER_INFO is a plain C struct where all-zero is a valid representation.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `stdout` is a valid standard handle and `info` is a valid out-pointer.
    if unsafe { GetConsoleScreenBufferInfo(stdout, &mut info) } == 0 {
        return None;
    }
    let cols = info
        .srWindow
        .Right
        .checked_sub(info.srWindow.Left)?
        .checked_add(1)?;
    let rows = info
        .srWindow
        .Bottom
        .checked_sub(info.srWindow.Top)?
        .checked_add(1)?;
    (cols > 0 && rows > 0).then_some((cols as u16, rows as u16))
}

/// Force-terminate a local process by PID (fallback when `server.stop` is unavailable).
pub fn terminate_process(pid: u32) -> Result<()> {
    // SAFETY: OpenProcess returns a new handle owned by this function, or null on failure.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error()).context("opening ladybirdd process");
    }
    // SAFETY: `handle` is non-null and opened with PROCESS_TERMINATE.
    let ok = unsafe { TerminateProcess(handle, 1) };
    let err = (ok == 0).then(std::io::Error::last_os_error);
    // SAFETY: `handle` is exclusively owned by this function and closed once.
    unsafe { CloseHandle(handle) };
    match err {
        Some(e) => Err(e).context("terminating ladybirdd process"),
        None => Ok(()),
    }
}
