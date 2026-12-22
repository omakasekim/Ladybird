//! The panic hook writes a local crash report (its own test binary: the hook is process-wide).

#[test]
fn panic_writes_scrubbed_crash_report() {
    let home = std::env::temp_dir().join(format!("lb-crashrep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    lb_server::crash::install(&home, "ladybirdd");
    let r = std::thread::Builder::new()
        .name("worker-x".into())
        .spawn(|| {
            let s = String::from("secret pane text é");
            // A real std panic that quotes its data: slicing inside a char.
            let i = s.len() - 1;
            let _ = &s[..i];
        })
        .unwrap()
        .join();
    assert!(r.is_err());
    let files: Vec<_> = std::fs::read_dir(home.join("crashes"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("program: ladybirdd"), "{text}");
    assert!(text.contains(&format!("version: {}", lb_proto::VERSION)));
    assert!(text.contains("thread: worker-x"));
    assert!(text.contains("crash_report.rs"));
    assert!(text.contains("backtrace:"));
    assert!(!text.contains("secret pane text"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&home);
}
