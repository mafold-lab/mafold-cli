//! The `mcp-stdio` driver: an MCP server that is a program on one of your own
//! computers — Rhino's, Blender's — rather than an address.
//!
//! Split like [`computer`](crate::computer) is: what the sealed row says and
//! what a server's tools look like live here; starting a program is installed
//! by the one host that may ([`Runtime::attach_local_mcp`](crate::connections::Runtime::attach_local_mcp),
//! mafold-cli's daemon). A host without it declines the call before claiming it.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::mcp::MethodSpec;

/// The name the registry row uses in `native_api`.
pub const DRIVER: &str = "mcp-stdio";

/// One server, as its computer's own settings start it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LocalServer {
    /// Its name in those settings (`rhino`).
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
}

/// Arguments and environment may hold a key: never in a log.
impl std::fmt::Debug for LocalServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LocalServer({}, {} args, {} env)", self.name, self.args.len(), self.env.len())
    }
}

/// What is asked of a server.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Its `tools/list`: answers `{ "tools": [ … ] }`, every page.
    Tools,
    /// Its `tools/call`: answers the server's own result.
    Call { tool: String, arguments: Value },
}

impl LocalServer {
    /// The sealed payload of a row.
    pub fn to_payload(&self, device_id: &str, machine: &str, bound_at_ms: i64) -> Map<String, Value> {
        let mut out = Map::new();
        let mut put = |k: &str, v: String| {
            if !v.is_empty() {
                out.insert(k.into(), Value::String(v));
            }
        };
        put("device_id", device_id.into());
        put("machine", machine.into());
        put("server", self.name.clone());
        put("command", self.command.clone());
        put("args", json!(self.args).to_string());
        put("env", json!(self.env).to_string());
        put("cwd", self.cwd.clone().unwrap_or_default());
        put("bound_at", bound_at_ms.to_string());
        out
    }

    /// The server a row's payload names.
    pub fn from_payload(p: &Map<String, Value>) -> Result<Self, String> {
        let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default();
        if text("command").is_empty() {
            return Err("this connection names no server to run — add it again".into());
        }
        let whole = |k: &str| if text(k).is_empty() { None } else { Some(text(k)) };
        Ok(Self {
            name: text("server").to_string(),
            command: text("command").to_string(),
            args: whole("args").map(serde_json::from_str).transpose().map_err(|e| format!("arguments: {e}"))?.unwrap_or_default(),
            env: whole("env").map(serde_json::from_str).transpose().map_err(|e| format!("environment: {e}"))?.unwrap_or_default(),
            cwd: whole("cwd").map(str::to_string),
        })
    }
}

/// A `{ "tools": [ … ] }` answer as methods.
pub fn method_specs(answer: &Value) -> Vec<MethodSpec> {
    let tools = answer.get("tools").and_then(Value::as_array);
    tools.into_iter().flatten().map(crate::mcp::tool_from_wire).filter(|m| !m.name.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_survives_its_payload() {
        let s = LocalServer {
            name: "rhino".into(),
            command: "uvx".into(),
            args: vec!["rhinomcp".into(), "--port".into(), "1999".into()],
            env: [("TOKEN".to_string(), "sec\"ret".to_string())].into(),
            cwd: None,
        };
        let p = s.to_payload("dev-1", "Harry's PC", 7);
        let info = mafold_types::connections::provider_infos().into_iter().find(|i| i.id == mafold_types::connections::MCP_LOCAL).unwrap();
        let kept = crate::connections::filter_payload(&info, &p);
        assert_eq!(kept, p, "every key is one the registry keeps");
        assert_eq!(LocalServer::from_payload(&kept).unwrap(), s);
        assert!(!format!("{s:?}").contains("sec"), "nothing of the environment in a log");
        assert!(LocalServer::from_payload(&Map::new()).is_err());
    }
}
