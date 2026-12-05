//! "Let @agent help you with this" — the inline panel's paid step (ops 11-29).
//!
//! An agent's inline card (`mafold inline set`) shows what is being typed to it
//! for free; only a TAP spends. The tap reaches this daemon as an
//! `events.cardAction` with `inline: true`, and the server waits 8 s for the
//! answer, far less than a model takes to write anything. So it is three
//! actions, each answered at once:
//!
//! - `draft|<request>` starts a draft and answers `{job}`;
//! - `job|<id>` (not `poll|`: the server keeps that for {% mafold/poll %}) answers where it is: drafting, the draft, or why it failed;
//! - `send|<job>` answers `insert` + `send` with the draft, which the reader's
//!   app sends as THEIR message. The draft never travels back in an action, so
//!   what is sent is exactly what was drafted for that same person.
//!
//! Only the reader who asked may poll or send a job. A draft is one `claude -p`
//! with no tools, on the seat the chat's turns use; other harnesses say they
//! can't yet.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

/// How long one draft may take before it is called failed. It runs on the
/// chat's own model, which may be Opus at a high effort.
const DRAFT_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a finished job is kept for its Send.
const KEEP: Duration = Duration::from_secs(30 * 60);
/// What a draft runs on: the chat's own model and effort, or the sheet's
/// Inline draft model (resolved by the daemon). None = Claude Code's default.
#[derive(Default)]
pub struct Pick {
    pub model: Option<String>,
    pub effort: Option<String>,
}

enum State {
    Drafting,
    Done(String),
    Failed(String),
}

struct Job {
    from: String,
    at: Instant,
    state: State,
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn handles(action: &str) -> bool {
    ["draft|", "job|", "send|"].iter().any(|p| action.starts_with(p))
}

fn data(v: Value) -> Value {
    json!({ "kind": "data", "json": v })
}

fn error(message: &str) -> Value {
    json!({ "kind": "error", "message": message })
}

/// The answer to one of the three actions, from `from`, for this agent.
pub fn answer(action: &str, from: &str, me: &str, harness_id: &str, seat: Vec<(String, String)>, pick: Pick) -> Value {
    let mut held = jobs().lock().unwrap();
    held.retain(|_, j| j.at.elapsed() < KEEP);
    if let Some(request) = action.strip_prefix("draft|") {
        let request = request.trim();
        if request.is_empty() {
            return error("Type what you want first.");
        }
        if harness_id != "claude-code" {
            return error("This agent can't draft here yet.");
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        held.insert(id.clone(), Job { from: from.to_string(), at: Instant::now(), state: State::Drafting });
        let (job, prompt) = (id.clone(), prompt(me, from, request));
        tokio::spawn(async move {
            let state = match run(&prompt, &seat, &pick).await {
                Ok(d) => State::Done(d),
                Err(e) => {
                    eprintln!("inline draft {job}: {e}");
                    State::Failed("The draft didn't come through. Try again.".into())
                }
            };
            if let Some(j) = jobs().lock().unwrap().get_mut(&job) {
                j.state = state;
            }
        });
        return data(json!({ "job": id, "state": "drafting" }));
    }
    let (send, id) = match (action.strip_prefix("job|"), action.strip_prefix("send|")) {
        (Some(id), _) => (false, id),
        (_, Some(id)) => (true, id),
        _ => return error("Unknown action."),
    };
    let Some(job) = held.get(id).filter(|j| j.from.eq_ignore_ascii_case(from)) else {
        return error("That draft is gone. Ask again.");
    };
    match (&job.state, send) {
        (State::Done(d), true) => {
            let content = d.clone();
            held.remove(id);
            json!({ "kind": "insert", "content": content, "send": true })
        }
        (State::Done(d), false) => data(json!({ "job": id, "state": "done", "draft": d })),
        (State::Failed(m), _) => data(json!({ "job": id, "state": "failed", "message": m })),
        (State::Drafting, _) if job.at.elapsed() > DRAFT_TIMEOUT => {
            data(json!({ "job": id, "state": "failed", "message": "That took too long. Try again." }))
        }
        (State::Drafting, true) => error("Still drafting."),
        (State::Drafting, false) => data(json!({ "job": id, "state": "drafting" })),
    }
}

fn prompt(me: &str, from: &str, request: &str) -> String {
    // How to write a card is the guide every agent reads (`mafold_transcript::guide`),
    // with the menu this daemon holds — not a cut-down copy of our own: a hand-kept
    // copy here dropped `window.mafold` (shared state, viewer), and the first poll
    // drafted from it kept its votes in one screen's memory (ops 11-29).
    let guide = mafold_transcript::guide::cards(&crate::cardtags::held_menu(), mafold_transcript::guide::Reader::Computer);
    format!(
        "You are @{me}, an AI agent on Mafold, a chat app. @{from} is typing a message to you \
in a chat and tapped \"Let @{me} help you with this\". Draft the message THEY will send to that \
chat, as themselves. Their request:\n\n<request>\n{request}\n</request>\n\n\
Write ONLY that message: no preamble, no explanation, no code fence around it. Write in the \
request's language. It is plain text (markdown is fine) or a card; the guide below says how to \
write cards — it speaks of your replies, and the same holds for this message, which @{from} sends. \
You have no tools this turn: anything the guide says to run, leave out.\n\n{guide}"
    )
}

async fn run(prompt: &str, seat: &[(String, String)], pick: &Pick) -> Result<String, String> {
    // An empty directory: no project CLAUDE.md, no repo to wander in.
    let cwd = std::env::temp_dir().join("mafold-inline-draft");
    std::fs::create_dir_all(&cwd).map_err(|e| format!("scratch dir: {e}"))?;
    let mut cmd = crate::harness::claude();
    cmd.args(["-p", "--output-format", "text", "--tools", ""]);
    if let Some(m) = &pick.model {
        cmd.arg("--model").arg(m);
    }
    if let Some(e) = &pick.effort {
        cmd.arg("--effort").arg(e);
    }
    cmd.args(["--no-session-persistence", "--setting-sources", "", "--strict-mcp-config"])
        .current_dir(&cwd)
        .env_remove("CLAUDECODE")
        .envs(seat.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("spawn claude: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(prompt.as_bytes()).await.map_err(|e| format!("write prompt: {e}"))?;
    }
    let out = tokio::time::timeout(DRAFT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| format!("wait: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("claude exited {}: {}", out.status, err.chars().take(300).collect::<String>()));
    }
    let draft = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if draft.is_empty() {
        return Err("empty answer".into());
    }
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_asker_may_poll_or_send() {
        let id = "t-ask".to_string();
        jobs().lock().unwrap().insert(
            id.clone(),
            Job { from: "ada".into(), at: Instant::now(), state: State::Done("hi".into()) },
        );
        let other = answer(&format!("send|{id}"), "bob", "me", "claude-code", vec![], Pick::default());
        assert_eq!(other["kind"], "error");
        let poll = answer(&format!("job|{id}"), "Ada", "me", "claude-code", vec![], Pick::default());
        assert_eq!(poll["json"]["draft"], "hi");
        let send = answer(&format!("send|{id}"), "ada", "me", "claude-code", vec![], Pick::default());
        assert_eq!((send["kind"].as_str(), send["send"].as_bool()), (Some("insert"), Some(true)));
        // Sent once: the job is gone.
        assert_eq!(answer(&format!("send|{id}"), "ada", "me", "claude-code", vec![], Pick::default())["kind"], "error");
    }

    #[test]
    fn other_harnesses_say_so() {
        let r = answer("draft|a poll", "ada", "me", "codex", vec![], Pick::default());
        assert_eq!(r["kind"], "error");
    }
}
