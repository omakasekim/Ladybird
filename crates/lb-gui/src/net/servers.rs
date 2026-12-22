//! Remote servers registered by `lb connect` in `$LADYBIRD_HOME/servers.json` (lb_remote::registry).

use std::path::Path;

use super::Endpoint;

pub struct Registered {
    pub name: String,
    /// What the GUI shows as the server's address.
    pub display: String,
    pub endpoint: Endpoint,
    pub clipboard_sync: lb_remote::registry::ClipboardSync,
}

/// Endpoints for every registered server. A missing file is no servers; a corrupt one is reported.
pub fn load(home: &Path) -> Result<Vec<Registered>, String> {
    use lb_remote::registry::{Registry, Transport};
    let reg = Registry::load(home).map_err(|e| format!("{e:#}"))?;
    Ok(reg
        .servers
        .into_iter()
        .map(|e| (e.clipboard_sync, e))
        .map(|(clipboard_sync, e)| match e.transport {
            Transport::Ssh { socket, ssh } => Registered {
                name: e.name,
                display: format!("ssh://{}", ssh.target),
                endpoint: Endpoint::Ssh {
                    socket: socket.into(),
                    spec: Box::new(ssh),
                },
                clipboard_sync,
            },
            Transport::Ws {
                url,
                token,
                fingerprint,
            } => Registered {
                name: e.name,
                display: url.clone(),
                endpoint: Endpoint::Remote {
                    url,
                    token: token.unwrap_or_default(),
                    home: home.to_path_buf(),
                    fingerprint,
                },
                clipboard_sync,
            },
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_both_kinds() {
        let d = tempfile::tempdir().unwrap();
        assert!(load(d.path()).unwrap().is_empty());
        std::fs::write(
            d.path().join("servers.json"),
            r#"{"version":1,"servers":[
              {"name":"dev","transport":"ssh","socket":"/h/remote/dev.sock",
               "ssh":{"target":"me@dev","control_path":"/h/ssh/dev.ctl"}},
              {"name":"lan","transport":"ws","url":"wss://10.0.0.2:7711/ws","token":"t"}]}"#,
        )
        .unwrap();
        let v = load(d.path()).unwrap();
        assert_eq!(v.len(), 2);
        assert!(
            matches!(&v[0].endpoint, Endpoint::Ssh { socket, .. } if socket.ends_with("dev.sock"))
        );
        assert_eq!(v[0].display, "ssh://me@dev");
        assert!(matches!(&v[1].endpoint, Endpoint::Remote { token, .. } if token == "t"));
        std::fs::write(d.path().join("servers.json"), "{").unwrap();
        assert!(load(d.path()).is_err());
    }
}
