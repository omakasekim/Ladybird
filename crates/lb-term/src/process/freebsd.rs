//! FreeBSD process introspection via `sysctl(KERN_PROC_*)` (no procfs needed).

/// Reads a sysctl MIB into a fresh buffer (size probe, then fetch).
fn sysctl_bytes(mib: &[libc::c_int]) -> Option<Vec<u8>> {
    let mut len: libc::size_t = 0;
    // SAFETY: a size probe: null output buffer, `len` receives the needed size.
    let r = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    if r != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: `buf` is `len` bytes long; the kernel writes at most `len` bytes and updates `len`.
    let r = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    buf.truncate(len);
    Some(buf)
}

fn c_string(raw: &[libc::c_char]) -> Option<String> {
    let bytes: Vec<u8> = raw.iter().map(|&c| c as u8).collect();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    (end > 0).then(|| String::from_utf8_lossy(&bytes[..end]).into_owned())
}

pub(super) fn process_name(pid: i32) -> Option<String> {
    let buf = sysctl_bytes(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid])?;
    if buf.len() < std::mem::size_of::<libc::kinfo_proc>() {
        return None;
    }
    // SAFETY: the buffer holds at least one kinfo_proc; read_unaligned copes with Vec<u8> alignment.
    let kp: libc::kinfo_proc = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    c_string(&kp.ki_comm)
}

pub(super) fn process_argv(pid: i32) -> Option<Vec<String>> {
    let buf = sysctl_bytes(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_ARGS, pid])?;
    Some(
        buf.split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
    )
}

pub fn process_cwd(pid: i32) -> Option<String> {
    let buf = sysctl_bytes(&[libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_CWD, pid])?;
    if buf.len() < std::mem::size_of::<libc::kinfo_file>() {
        return None;
    }
    // SAFETY: the buffer holds at least one kinfo_file.
    let kf: libc::kinfo_file = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
    c_string(&kf.kf_path)
}
