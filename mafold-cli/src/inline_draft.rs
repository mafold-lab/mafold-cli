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
//! - `last|` answers the same for the newest draft the reader asked for in this
//!   chat, with the words it was asked for. The card forgets its draft whenever
//!   the panel goes — another chat, the input losing focus, another device —
//!   and asks this when it opens again, so a draft goes on where it was left
//!   (ops 12-09 「和draft一样 可以保存并且多端同步」);
//! - `send|<job>` answers `insert` + `send` with the draft, which the reader's
//!   app sends as THEIR message. The draft never travels back in an action, so
//!   what is sent is exactly what was drafted for that same person.
//!
//! Only the reader who asked may poll or send a job, and a reader has one draft
//! per chat: asking again forgets the one before. A draft is one `claude -p`
//! with no tools, on the seat the chat's turns use; other harnesses say they
//! can't yet. Drafts live in this daemon's memory, so a restart forgets them.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

/// How long one draft may take before it is called failed. It runs on the
/// chat's own model, which may be Opus at a high effort.
const DRAFT_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a job is kept for its Send: as long as words might sit unsent in
/// an input, not just while the panel happens to be open.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);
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
    /// The chat it was asked in, and what was typed — `last|` hands both back.
    chat: String,
    words: String,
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

/// `last|`: asked every time the panel opens, by whoever it opens for — so it
/// needs no standing (someone who may not ask for drafts simply has none) and
/// never answers an error, which would be a toast nobody tapped for.
pub fn asks_last(action: &str) -> bool {
    action.starts_with("last|")
}

/// Where `from`'s newest draft in `chat` stands, or `{}` when there is none.
pub fn last(from: &str, chat: &str) -> Value {
    let mut held = jobs().lock().unwrap();
    held.retain(|_, j| j.at.elapsed() < KEEP);
    let newest = held
        .iter()
        .filter(|(_, j)| j.from.eq_ignore_ascii_case(from) && j.chat == chat)
        .max_by_key(|(_, j)| j.at);
    data(newest.map_or_else(|| json!({}), |(id, j)| view(id, j)))
}

/// Where a job stands, as `job|` and `last|` answer it.
fn view(id: &str, job: &Job) -> Value {
    match &job.state {
        State::Done(d) => json!({ "job": id, "state": "done", "words": job.words, "draft": d }),
        State::Failed(m) => json!({ "job": id, "state": "failed", "words": job.words, "message": m }),
        State::Drafting if job.at.elapsed() > DRAFT_TIMEOUT => {
            json!({ "job": id, "state": "failed", "words": job.words, "message": "That took too long. Try again." })
        }
        State::Drafting => json!({ "job": id, "state": "drafting", "words": job.words }),
    }
}

fn data(v: Value) -> Value {
    json!({ "kind": "data", "json": v })
}

fn error(message: &str) -> Value {
    json!({ "kind": "error", "message": message })
}

/// The answer to one of the three actions, from `from` in `chat`, for this agent.
pub fn answer(action: &str, from: &str, chat: &str, me: &str, harness_id: &str, seat: Vec<(String, String)>, pick: Pick) -> Value {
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
        let id = begin(&mut held, from, chat, request);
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
        (State::Drafting, true) if job.at.elapsed() <= DRAFT_TIMEOUT => error("Still drafting."),
        _ => data(view(id, job)),
    }
}

/// A new job for `from` in `chat`, in place of the one they had there.
fn begin(held: &mut HashMap<String, Job>, from: &str, chat: &str, words: &str) -> String {
    held.retain(|_, j| !(j.from.eq_ignore_ascii_case(from) && j.chat == chat));
    let id = uuid::Uuid::new_v4().simple().to_string();
    let job = Job { from: from.to_string(), chat: chat.to_string(), words: words.to_string(), at: Instant::now(), state: State::Drafting };
    held.insert(id.clone(), job);
    id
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
        // `claude -p` says some refusals (a signed-out login) on stdout only.
        let err = String::from_utf8_lossy(&out.stderr);
        let err = if err.trim().is_empty() { String::from_utf8_lossy(&out.stdout) } else { err };
        return Err(format!("claude exited {}: {}", out.status, err.trim().chars().take(300).collect::<String>()));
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

    fn held(id: &str, from: &str, chat: &str, words: &str, state: State) {
        let job = Job { from: from.into(), chat: chat.into(), words: words.into(), at: Instant::now(), state };
        jobs().lock().unwrap().insert(id.to_string(), job);
    }

    #[test]
    fn only_the_asker_may_poll_or_send() {
        let id = "t-ask".to_string();
        held(&id, "ada", "c-ask", "hi please", State::Done("hi".into()));
        let other = answer(&format!("send|{id}"), "bob", "c-ask", "me", "claude-code", vec![], Pick::default());
        assert_eq!(other["kind"], "error");
        let poll = answer(&format!("job|{id}"), "Ada", "c-ask", "me", "claude-code", vec![], Pick::default());
        assert_eq!(poll["json"]["draft"], "hi");
        let send = answer(&format!("send|{id}"), "ada", "c-ask", "me", "claude-code", vec![], Pick::default());
        assert_eq!((send["kind"].as_str(), send["send"].as_bool()), (Some("insert"), Some(true)));
        // Sent once: the job is gone.
        assert_eq!(answer(&format!("send|{id}"), "ada", "c-ask", "me", "claude-code", vec![], Pick::default())["kind"], "error");
    }

    #[test]
    fn other_harnesses_say_so() {
        let r = answer("draft|a poll", "ada", "c-other", "me", "codex", vec![], Pick::default());
        assert_eq!(r["kind"], "error");
    }

    #[test]
    fn the_panel_picks_up_the_newest_draft_it_asked_for_here() {
        // Nothing asked yet: an empty answer, never an error.
        let none = last("ada", "c-last");
        assert_eq!((none["kind"].as_str(), none["json"].as_object().map(|o| o.len())), (Some("data"), Some(0)));

        held("t-last-1", "ada", "c-last", "a poll", State::Done("{% mafold/poll /%}".into()));
        let got = last("Ada", "c-last");
        assert_eq!(got["json"]["job"], "t-last-1");
        assert_eq!(got["json"]["state"], "done");
        assert_eq!(got["json"]["words"], "a poll");
        assert_eq!(got["json"]["draft"], "{% mafold/poll /%}");

        // Someone else's, or another chat's, is not yours to pick up.
        assert_eq!(last("bob", "c-last")["json"].as_object().map(|o| o.len()), Some(0));
        assert_eq!(last("ada", "c-elsewhere")["json"].as_object().map(|o| o.len()), Some(0));

        // Still drafting comes back as drafting, with its words.
        held("t-last-2", "ada", "c-last-2", "a summary", State::Drafting);
        let going = last("ada", "c-last-2");
        assert_eq!((going["json"]["state"].as_str(), going["json"]["words"].as_str()), (Some("drafting"), Some("a summary")));

        // Sent: nothing left to pick up.
        answer("send|t-last-1", "ada", "c-last", "me", "claude-code", vec![], Pick::default());
        assert_eq!(last("ada", "c-last")["json"].as_object().map(|o| o.len()), Some(0));
    }

    #[test]
    fn asking_again_forgets_the_draft_before() {
        held("t-again-1", "ada", "c-again", "first", State::Done("one".into()));
        held("t-again-keep", "ada", "c-again-other", "elsewhere", State::Done("kept".into()));
        // What `draft|` does to the jobs, without the model it then starts.
        let id = begin(&mut jobs().lock().unwrap(), "Ada", "c-again", "second");
        assert_eq!(answer("job|t-again-1", "ada", "c-again", "me", "claude-code", vec![], Pick::default())["kind"], "error");
        let now = last("ada", "c-again");
        assert_eq!((now["json"]["job"].as_str(), now["json"]["words"].as_str()), (Some(id.as_str()), Some("second")));
        // Another chat's draft stays.
        assert_eq!(last("ada", "c-again-other")["json"]["draft"], "kept");
    }
}
