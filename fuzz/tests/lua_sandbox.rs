//! The Lua sandbox facts docs/SECURITY.md relies on: no debug library, no native modules,
//! no binary chunks, and a watchdog that stops runaway loops at load time.

fn load(src: &str) -> Option<String> {
    let dir = std::env::temp_dir().join(format!("lb-luasb-{}-{}", std::process::id(), src.len()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.lua"), src).unwrap();
    let (_cfg, err) = lb_config::Config::load(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    err
}

#[test]
fn no_debug_no_native_modules_no_bytecode() {
    let err = load(
        "assert(debug == nil, 'debug loaded')\n\
         assert(package.cpath == '', 'cpath set')\n\
         assert(package.loadlib == nil or not pcall(package.loadlib, '/usr/lib/libSystem.B.dylib', '*'), 'loadlib works')\n\
         local ok, f = pcall(load, string.dump(function() return 1 end))\n\
         assert(not ok or f == nil, 'binary chunk loaded')\n",
    );
    assert_eq!(err, None);
}

#[test]
fn runaway_init_is_stopped() {
    let t = std::time::Instant::now();
    let err = load("while true do end");
    assert!(
        err.is_some_and(|e| e.contains("too long")),
        "no watchdog error"
    );
    assert!(t.elapsed() < std::time::Duration::from_secs(20));
}

#[test]
fn binary_init_lua_is_refused() {
    // A precompiled chunk as init.lua must not be executed.
    let err = load("\x1bLua\x54\x00garbage");
    assert!(err.is_some(), "binary init.lua was accepted");
}

#[test]
fn load_still_works_for_text_with_and_without_env() {
    let err = load(
        "assert(load('return 1')() == 1)\n\
         assert(load('return x', 'c', 't', {x = 2})() == 2)\n\
         assert(load('return y', 'c', 'bt')() == nil)\n",
    );
    assert_eq!(err, None);
}
