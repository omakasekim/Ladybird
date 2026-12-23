use lb_server::server::Options;

const HELP: &str = "ladybirdd — the Ladybird server

USAGE: ladybirdd [--home DIR] [--port N] [--listen ADDR] [--tls] [--no-restore]

  --home DIR     data dir (default $LADYBIRD_HOME or ~/.ladybird)
  --port N       HTTP/WebSocket port (default 7711, 0 = pick a free one)
  --listen ADDR  bind address (default 127.0.0.1; 0.0.0.0 to allow the LAN, token always required).
                 A non-loopback address turns on TLS (wss://) with a self-signed certificate kept
                 in DIR/tls/; clients pin its fingerprint (see `lb server status`).
  --tls          serve TLS on the TCP port even on loopback
  --no-restore   start empty instead of restoring sessions
";

fn main() {
    let mut opts = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => match args.next() {
                Some(h) => opts.home = h.into(),
                None => fail("--home needs a value"),
            },
            "--port" => match args.next().and_then(|p| p.parse().ok()) {
                Some(p) => opts.port = Some(p),
                None => fail("--port needs a number"),
            },
            "--listen" => match args.next() {
                Some(l) => opts.listen = l,
                None => fail("--listen needs an address"),
            },
            "--no-restore" => opts.no_restore = true,
            "--tls" => opts.tls = true,
            "--version" | "-V" => {
                println!("ladybirdd {}", lb_proto::VERSION);
                return;
            }
            "--help" | "-h" => {
                print!("{HELP}");
                return;
            }
            other => fail(&format!("unknown argument {other}")),
        }
    }
    #[cfg(target_os = "macos")]
    lb_server::use_lean_malloc();
    lb_server::crash::install(&opts.home, "ladybirdd");
    if let Err(e) = lb_server::run_blocking(opts) {
        lb_common::errln!("ladybirdd: {e:#}");
        std::process::exit(1);
    }
}

fn fail(msg: &str) -> ! {
    lb_common::errln!("ladybirdd: {msg}\n\n{HELP}");
    std::process::exit(2);
}
