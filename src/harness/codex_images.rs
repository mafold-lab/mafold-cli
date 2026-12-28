//! Pictures for Mafold Harness on its owner's ChatGPT Codex plan (ops 12-16
//! «Build parity», flag `harnessImagegen`): sylvia's Carfold, asked for an
//! hourglass card, drew it in SVG while ChatGPT on the same plan painted one —
//! the Cloud agent on a Codex connection had `imagegen` and the Codex harness
//! had Codex's own `image_gen`, and this runtime alone had neither.
//!
//! The same tool as the Cloud agent's (`mafold_harness::codex::imagegen_spec`),
//! drawn on the turn's own login ([`CodexFuel`]) — the plan that is answering,
//! never a second one. The picture is kept in the working folder's
//! `generated_images/`, where `Read` shows it back to the model and a page it
//! builds can use it, and attached to the reply the way `mafold attach` does.
//! A guest's turn draws too (ops 12-27 「放开搜索, 其他的同理」), but nothing of it
//! stays on this computer: the picture is attached and its file removed.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use mafold_harness::{HarnessPlugin, ToolCall, ToolSpec, TurnCtx};
use mafold_transcript::{AgentEvent, Transcript};
use serde_json::{json, Value};

use super::codex_fuel::CodexFuel;
use crate::client::Client;

/// The server switch (`mafold-types` registry), read by the daemon as the bot.
pub const FLAG: &str = "harnessImagegen";

/// Where pictures are kept, inside the working folder.
const FOLDER: &str = "generated_images";

pub struct CodexImages {
    login: Arc<CodexFuel>,
    client: Client,
    /// The reply being written: what the picture is attached to.
    draft: String,
    /// The working folder pictures are kept in; `None` on a guest's turn.
    workdir: Option<PathBuf>,
}

impl CodexImages {
    pub fn new(login: Arc<CodexFuel>, client: Client, draft: String, workdir: Option<PathBuf>) -> Self {
        Self { login, client, draft, workdir }
    }

    /// Draw, keep, attach: the file's place in the working folder (`None` when
    /// it isn't kept), or what went wrong.
    async fn draw(&self, params: &Value) -> Result<Option<String>, String> {
        let image = mafold_harness::codex::generate_image(self.login.as_ref(), params).await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.b64.trim())
            .map_err(|e| format!("the picture didn't decode: {e}"))?;
        let Some(workdir) = &self.workdir else {
            return self.attach_only(&bytes).await.map(|()| None);
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let stamp = chrono::DateTime::from_timestamp(now.as_secs() as i64, now.subsec_nanos())
            .map(|t| t.format("%Y%m%d-%H%M%S%3f").to_string())
            .unwrap_or_else(|| now.as_millis().to_string());
        let name = format!("{FOLDER}/imagegen-{stamp}.png");
        let path = workdir.join(&name);
        std::fs::create_dir_all(workdir.join(FOLDER))
            .and_then(|_| std::fs::write(&path, &bytes))
            .map_err(|e| format!("couldn't keep the picture at {name}: {e}"))?;
        self.client
            .attach_media(&self.draft, &path)
            .await
            .map_err(|e| format!("the picture is drawn ({name}) but didn't attach to the reply: {}", crate::logfile::one_line(&format!("{e:#}"))))?;
        Ok(Some(name))
    }

    /// Attach from a file of its own that is gone again right after.
    async fn attach_only(&self, bytes: &[u8]) -> Result<(), String> {
        let path = std::env::temp_dir().join(format!("mafold-imagegen-{}.png", uuid::Uuid::new_v4().simple()));
        std::fs::write(&path, bytes).map_err(|e| format!("couldn't hand the picture over: {e}"))?;
        let attached = self.client.attach_media(&self.draft, &path).await;
        let _ = std::fs::remove_file(&path);
        attached
            .map(|_| ())
            .map_err(|e| format!("the picture is drawn but didn't attach to the reply: {}", crate::logfile::one_line(&format!("{e:#}"))))
    }
}

#[async_trait]
impl HarnessPlugin for CodexImages {
    fn id(&self) -> &'static str {
        "imagegen"
    }

    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        let kept = if self.workdir.is_some() {
            " Each picture is also kept in the working folder (the path comes back): `Read` it to look at what you made \
             before you answer."
        } else {
            ""
        };
        vec![format!("## Pictures\n\
              `imagegen` paints a picture with gpt-image-2 on your owner's ChatGPT plan and attaches it to your reply. \
              When someone asks for something to look at as a picture — an illustration, a poster, a card's art, a cover, \
              a scene in a style they describe or show you — paint it with `imagegen` rather than building it out of SVG or \
              HTML; build it as a page only when they ask for code, a page or something interactive. Write the prompt in \
              full: subject, composition, style, palette, mood, and any words that must appear.{kept}")]
    }

    async fn tools(&self, _ctx: &TurnCtx) -> Vec<ToolSpec> {
        vec![mafold_harness::codex::imagegen_spec()]
    }

    async fn execute(
        &self,
        _ctx: &TurnCtx,
        _state: &mut (dyn std::any::Any + Send),
        tx: &mut Transcript,
        call: &ToolCall,
    ) -> String {
        let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
        tx.push(&AgentEvent::ToolCall {
            id: call.id.clone(),
            name: "imagegen".into(),
            input: json!({ "prompt": args["prompt"].as_str().unwrap_or("") }),
        });
        let (shown, back) = match self.draw(&args).await {
            Ok(name) => (
                match &name {
                    Some(name) => format!("✓ picture painted and attached ({name})"),
                    None => "✓ picture painted and attached".into(),
                },
                json!({
                    "ok": true,
                    "file": name,
                    "note": "the picture is already attached to your reply — refer to it naturally; do not print base64 or invent a link"
                })
                .to_string(),
            ),
            Err(why) => {
                let said = format!("imagegen failed: {why}");
                (said.clone(), said)
            }
        };
        tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: shown });
        back
    }
}
