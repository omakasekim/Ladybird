//! Adapter over `lb_config`: config loading, themes and the Lua action host.

pub use lb_config::Host;
use lb_proto::{ConfigResult, Theme};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// What the server keeps from the loaded config. Serde: another server starts with it (`handover`), until it
/// has loaded the files itself.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ConfigState {
    pub result: ConfigResult,
    pub resume_rules: Vec<(String, Vec<String>)>,
    /// `ladybird.layout` specs (workspace.rs).
    pub layouts: std::collections::BTreeMap<String, lb_config::layout::LayoutSpec>,
    pub error: Option<String>,
}

impl ConfigState {
    fn from(cfg: lb_config::Config, error: Option<String>) -> ConfigState {
        let mut result = cfg.to_result();
        // The GUI shows this in a toast after a (hot) reload; absent when the config loaded.
        if let (Some(e), Some(o)) = (&error, result.settings.as_object_mut()) {
            o.insert("config_error".into(), Value::String(e.clone()));
        }
        ConfigState {
            result,
            resume_rules: cfg.resume_rules.clone(),
            layouts: cfg.layouts.clone(),
            error,
        }
    }
}

/// Handle to the Lua thread (non-blocking except `reload`).
#[derive(Clone)]
pub struct LuaHandle(lb_config::LuaHandle);

impl LuaHandle {
    pub fn run_action(
        &self,
        name: &str,
        args: Value,
        context: Value,
        conn: Option<u64>,
        reply: Sender<Result<Value, String>>,
    ) {
        self.0.run_action(name, args, context, conn, reply);
    }
    pub fn exec(&self, code: String, conn: Option<u64>, reply: Sender<Result<Value, String>>) {
        self.0.exec(code, conn, reply);
    }
    pub fn emit(&self, event: &str, data: &Value) {
        self.0.emit(event, data.clone());
    }
    pub fn wants(&self, event: &str) -> bool {
        self.0.wants(event)
    }
    /// Nothing runs in it until the result is dropped (`lb_config::LuaHandle::pause`). Blocking.
    #[cfg(unix)]
    pub fn pause(&self, within: std::time::Duration) -> Option<lb_config::Paused> {
        self.0.pause(within)
    }
    /// Blocking: call from a blocking context.
    pub fn reload(&self, _home: &Path) -> ConfigState {
        let (cfg, err) = self.0.reload();
        ConfigState::from(cfg, err)
    }
}

pub fn spawn(home: &Path, host: Arc<dyn Host>) -> (LuaHandle, ConfigState) {
    let (h, cfg, err) = lb_config::Lua::spawn(home, host);
    (LuaHandle(h), ConfigState::from(cfg, err))
}

pub fn themes(home: &Path) -> Vec<Theme> {
    lb_config::themes(home)
}
