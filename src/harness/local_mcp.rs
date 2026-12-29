//! The MCP servers this computer has — Rhino's, Blender's — as tools of a
//! Mafold Harness turn (flag `localMcp`; ops 12-28 «All three», after harry's
//! Astra drew its 3D in code because it had no way to Rhino).
//!
//! - **Linked and allowed.** Only a server its owner added in Connections and
//!   let this agent use; one they added and didn't is named, so the agent can
//!   ask for it. Never on a guest's turn (`mafold_harness`).
//! - **On this computer.** The turn and the server are on the same machine, so
//!   a call goes straight to it ([`crate::mcp_stdio`]): no relay and none of
//!   its 30 seconds.
//! - **A picture is seen.** A view the server hands back is shown to the model
//!   as a picture and kept in a file it can attach.
//! - **Never in the way.** The first turn waits [`FIRST`] for a server to
//!   start; after that what it offered last is used at once and looked up
//!   again behind the turn.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mafold_core::mcp::MethodSpec;
use mafold_core::mcp_local::{method_specs, Ask, LocalServer};
use mafold_harness::{HarnessPlugin, ToolCall, ToolSpec, TurnCtx};
use mafold_transcript::{AgentEvent, Transcript};
use serde_json::{json, Value};

use super::computer::{cap, picture, Said};
use crate::client::Client;

/// The server switch (`mafold-types` registry), read by the daemon as the bot.
pub const FLAG: &str = "localMcp";

/// How long a turn waits for a server it hasn't seen yet.
const FIRST: Duration = Duration::from_secs(15);
/// A model takes a name of 64 characters at most (OpenAI)…
const NAME_MAX: usize = 64;
/// …and 128 tools; the rest of the turn's own need room.
const TOOLS_MAX: usize = 96;

/// What each server offered last.
static KNOWN: LazyLock<Mutex<HashMap<LocalServer, Vec<MethodSpec>>>> = LazyLock::new(Default::default);

pub struct LocalMcp {
    tools: Vec<Tool>,
    prompt: String,
}

struct Tool {
    spec: ToolSpec,
    server: LocalServer,
    /// Its name on the server.
    tool: String,
}

impl LocalMcp {
    /// The servers this turn has, asked as the agent. `None` when there are none.
    pub async fn ask(client: &Client) -> Option<Self> {
        match crate::connection::local_servers_for(client).await {
            Ok((servers, unasked)) => Self::of(servers, &unasked).await,
            Err(e) => {
                eprintln!("mcp: none this turn — {}", crate::logfile::one_line(&format!("{e:#}")));
                None
            }
        }
    }

    /// `servers`, by connection, started where they aren't up; `unasked`: the
    /// ones the owner hasn't let this agent use.
    async fn of(servers: Vec<(String, LocalServer)>, unasked: &[String]) -> Option<Self> {
        let offers = futures_util::future::join_all(servers.iter().map(|(_, s)| offered(s.clone()))).await;
        let mut tools: Vec<Tool> = Vec::new();
        let mut says: Vec<String> = Vec::new();
        for ((conn, server), offer) in servers.into_iter().zip(offers) {
            match offer {
                Ok(methods) => {
                    let room = TOOLS_MAX.saturating_sub(tools.len());
                    let total = methods.len();
                    for m in methods.into_iter().take(room) {
                        let name = free_name(&format!("{conn}__{}", m.name), &tools);
                        tools.push(Tool {
                            spec: ToolSpec { name, description: m.description, parameters: m.input_schema, read_only: m.read_only },
                            server: server.clone(),
                            tool: m.name,
                        });
                    }
                    let left = total.saturating_sub(room);
                    let more = if left > 0 { format!(" ({left} more don't fit this turn)") } else { String::new() };
                    says.push(format!("- `{conn}`: its tools start with `{conn}__`{more}"));
                }
                Err(why) => says.push(format!("- `{conn}`: not available this turn — {}", crate::logfile::one_line(&why))),
            }
        }
        if !unasked.is_empty() {
            let names = unasked.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ");
            says.push(format!("- {names}: on this computer too, but your owner hasn't let you use it. They can in Settings ▸ Connections."));
        }
        (!says.is_empty()).then(|| Self {
            tools,
            prompt: format!(
                "## Apps on this computer\nMCP servers your owner added in Connections. When a job belongs in one of these apps, do it there with its tools, \
                 and look at the result (a view or a screenshot) before you say it is done.\n{}",
                says.join("\n")
            ),
        })
    }
}

/// What a server offers: at once when it has been asked before (and looked up
/// again behind this turn), else as soon as it is up.
async fn offered(server: LocalServer) -> Result<Vec<MethodSpec>, String> {
    let look = |wait: Duration| {
        let server = server.clone();
        async move {
            let answer = crate::mcp_stdio::ask_within(server.clone(), Ask::Tools, wait).await?;
            let methods = method_specs(&answer.ok_or_else(|| format!("{} is still starting; it will be here in a moment", server.name))?);
            KNOWN.lock().unwrap().insert(server, methods.clone());
            Ok::<_, String>(methods)
        }
    };
    let known = KNOWN.lock().unwrap().get(&server).cloned();
    if let Some(known) = known {
        let again = look(Duration::from_secs(90));
        let gone = server.clone();
        tokio::spawn(async move {
            // It can't start any more: the next turn says so.
            if again.await.is_err() {
                KNOWN.lock().unwrap().remove(&gone);
            }
        });
        return Ok(known);
    }
    look(FIRST).await
}

/// `raw` as a name every model takes and none of `tools` has.
fn free_name(raw: &str, tools: &[Tool]) -> String {
    let plain: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || "_-".contains(c) { c } else { '_' }).collect();
    let taken = |n: &str| tools.iter().any(|t| t.spec.name == n);
    let short: String = plain.chars().take(NAME_MAX).collect();
    if !taken(&short) {
        return short;
    }
    (2..)
        .map(|i| format!("{}_{i}", plain.chars().take(NAME_MAX - 4).collect::<String>()))
        .find(|n| !taken(n))
        .unwrap_or(short)
}

/// A server's answer as the step shows it, as the model gets it, and whether
/// the tool failed.
fn said(mut answer: Value) -> (String, String, bool) {
    let failed = answer["isError"].as_bool() == Some(true);
    let kept = crate::mcp_stdio::keep_pictures(&mut answer);
    let mut text: Vec<String> = Vec::new();
    for item in answer["content"].as_array().into_iter().flatten() {
        let said = item["text"].as_str().or_else(|| item["resource"]["text"].as_str()).or_else(|| item["uri"].as_str());
        text.extend(said.map(str::to_string));
    }
    if text.is_empty() {
        text.push(answer.get("structuredContent").map_or_else(|| "Done.".into(), Value::to_string));
    }
    let text = cap(text.join("\n"));
    let mut parts = vec![json!({ "type": "text", "text": text })];
    for path in kept {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if let Some(Said::Picture { parts: Value::Array(p), .. }) = picture(&path.to_string_lossy(), &bytes) {
            parts.extend(p);
        }
    }
    let back = if parts.len() == 1 { text.clone() } else { json!({ "mafold_content": parts }).to_string() };
    (text, back, failed)
}

#[async_trait]
impl HarnessPlugin for LocalMcp {
    fn id(&self) -> &'static str {
        "local-mcp"
    }

    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        vec![self.prompt.clone()]
    }

    async fn tools(&self, _ctx: &TurnCtx) -> Vec<ToolSpec> {
        self.tools.iter().map(|t| t.spec.clone()).collect()
    }

    async fn execute(&self, _ctx: &TurnCtx, _state: &mut (dyn std::any::Any + Send), tx: &mut Transcript, call: &ToolCall) -> String {
        let input: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
        tx.push(&AgentEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), input: super::model_tool_input(&call.name, &input) });
        let asked = match self.tools.iter().find(|t| t.spec.name == call.name) {
            Some(t) => crate::mcp_stdio::ask(t.server.clone(), Ask::Call { tool: t.tool.clone(), arguments: input }).await,
            None => Err(format!("no tool {}", call.name)),
        };
        let (shown, back, failed) = match asked {
            Ok(answer) => said(answer),
            Err(why) => (why.clone(), why, true),
        };
        tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: shown });
        tx.push(&AgentEvent::ToolStatus { id: call.id.clone(), failed });
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server's tools are the turn's, a call reaches it and a view comes
    /// back as a picture; one that can't start and one not allowed are said.
    #[tokio::test]
    async fn a_linked_server_is_tools_of_the_turn() {
        let up = crate::mcp_stdio::tests::stand_in("harness");
        let missing = LocalServer { name: "blender".into(), command: "no-such-program-here".into(), ..up.clone() };
        let p = LocalMcp::of(vec![("rhino".into(), up), ("blender".into(), missing)], &["notes".into()]).await.unwrap();
        assert_eq!(p.tools.iter().map(|t| t.spec.name.as_str()).collect::<Vec<_>>(), ["rhino__add", "rhino__draw", "rhino__slow", "rhino__die"]);
        assert!(p.prompt.contains("`blender`: not available this turn") && p.prompt.contains("`notes`: on this computer too"), "{}", p.prompt);

        let ctx = TurnCtx::default();
        let mut tx = Transcript::new();
        let call = |name: &str, arguments: &str| ToolCall { id: format!("c-{name}"), name: name.into(), arguments: arguments.into(), extra: Default::default() };
        assert!(p.execute(&ctx, &mut (), &mut tx, &call("rhino__add", r#"{"a":2,"b":3}"#)).await.starts_with("5 hello"));
        let seen: Value = serde_json::from_str(&p.execute(&ctx, &mut (), &mut tx, &call("rhino__draw", "{}")).await).unwrap();
        let parts = seen["mafold_content"].as_array().unwrap();
        assert!(parts[0]["text"].as_str().unwrap().starts_with("The view.\n[picture saved at "), "{seen}");
        assert!(parts.iter().any(|p| p["image_url"]["url"].as_str().is_some_and(|u| u.starts_with("data:image/png;base64,"))));
        assert!(p.execute(&ctx, &mut (), &mut tx, &call("rhino__die", "{}")).await.contains("Rhino closed"));
        assert!(LocalMcp::of(Vec::new(), &[]).await.is_none(), "nothing linked adds nothing");
    }

    #[test]
    fn a_name_every_model_takes() {
        let tool = |name: String| Tool {
            spec: ToolSpec { name, description: String::new(), parameters: json!({}), read_only: false },
            server: LocalServer { name: String::new(), command: String::new(), args: vec![], env: Default::default(), cwd: None },
            tool: String::new(),
        };
        assert_eq!(free_name("rhino__get.view/3d", &[]), "rhino__get_view_3d");
        let long = format!("rhino__{}", "x".repeat(90));
        let first = free_name(&long, &[]);
        assert_eq!(first.len(), 64);
        let second = free_name(&long, &[tool(first.clone())]);
        assert!(second != first && second.len() <= 64, "{second}");
    }
}
