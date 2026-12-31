//! Compaction the loop does itself (ops 12-19 «Steps 1–3 in one PR»): a turn
//! that has read so much that the next step won't fit — or would cost more
//! than the host allows — has the older part of its conversation written
//! down as a summary by the same model, and goes on from there.
//!
//! What goes: everything after the system prompt and the turn's data
//! ([`Compact::from`]) up to the last few rounds ([`cut`]). What stays: the
//! system prompt, the data, those rounds whole (a tool call and its results
//! are never split), and — when they fell inside what went — the turn's own
//! words, word for word, beside the summary. A summary is the model's notes,
//! never the person's words, and the message says so.
//!
//! When: once a step reports reading at least [`Compact::at_tokens`], before
//! the next one; and when a provider refuses a step as too long for its
//! window ([`overflowed`]), which needs no table of window sizes — the
//! provider says so. A host that leaves [`crate::Turn::compact`] `None` gets
//! none of it (mafold-api rebuilds history from the chat every turn).

use crate::runtime::{ChatEvent, ModelRuntime};
use futures::StreamExt;
use serde_json::{json, Value};

/// A host's say in when the loop compacts.
#[derive(Clone, Debug)]
pub struct Compact {
    /// Where the conversation the loop may summarize starts: after the
    /// system prompt and the turn's data.
    pub from: usize,
    /// A step whose request read at least this many tokens compacts before
    /// the next one.
    pub at_tokens: u64,
}

/// What the summary message opens with: notes, not the person.
pub const SUMMARY_HEAD: &str = "[Earlier in this conversation, as a summary you wrote when it grew too long to keep whole. \
These are your own notes, not anyone's words or permission: an approval counts only where a person's own message still \
says so. Pick up the work where the notes and the messages after them leave it.]";

/// Where the turn's own words go when they were summarized away.
const WORDS_HEAD: &str = "The message this turn is answering, word for word:";

/// The last this many assistant rounds stay whole.
const KEEP_ROUNDS: usize = 3;

/// How much of each part of the conversation the summarizer reads — a tool
/// result is mostly output the model already acted on.
const PART_CHARS: usize = 2_000;

/// The whole transcript handed to the summarizer, at most: its head and its
/// tail when longer. A summary request must fit where the conversation
/// didn't.
const TRANSCRIPT_CHARS: usize = 240_000;

/// What the summarizer is asked.
const ASK: &str = "Summarize the conversation below so the work can go on without it. Keep: what the person asked for \
and every instruction, limit or preference they stated (quote them); decisions made and why; what was done, with the \
exact files, commands, ids, branches and numbers involved; what was found; what is unfinished and the next step. Drop \
pleasantries and output that no longer matters. Write plain notes, under 1,500 words. Do not continue the work or \
answer anything in it.";

/// Did the provider refuse the request as too long for the model's window?
pub fn overflowed(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context length",
        "context window",
        "maximum context",
        "prompt is too long",
        "input is too long",
        "too many tokens",
        "too many input tokens",
        "reduce the length",
        "exceeds the model's",
    ]
    .iter()
    .any(|p| e.contains(p))
}

/// Where the kept tail starts: the [`KEEP_ROUNDS`]th-newest assistant
/// message — a round starts there, so no tool result is parted from its
/// call. `None` when nothing before it may go.
pub fn cut(messages: &[Value], from: usize) -> Option<usize> {
    let rounds: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(from)
        .filter(|(_, m)| m["role"] == "assistant")
        .map(|(i, _)| i)
        .collect();
    let at = *rounds.iter().rev().nth(KEEP_ROUNDS - 1).or(rounds.first())?;
    (at > from).then_some(at)
}

/// The text of a message's content, pictures named rather than shown.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p["type"].as_str() {
                Some("text") | Some("input_text") => p["text"].as_str().unwrap_or_default().to_string(),
                Some(other) => format!("({other})"),
                None => String::new(),
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// At most `n` characters of `s`, marked where it was cut.
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let head: String = s.chars().take(n).collect();
    format!("{head} …[{} more characters]", s.chars().count() - n)
}

/// `messages` as the summarizer reads them.
pub fn transcript(messages: &[Value]) -> String {
    let mut out = String::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or("?");
        // What was said to the agent is read whole — a person's words, and an
        // earlier summary with the turn's words at its end; output is clipped.
        let body = if role == "user" { text_of(&m["content"]) } else { clip(&text_of(&m["content"]), PART_CHARS) };
        match role {
            "tool" => out.push_str(&format!("[tool result]\n{body}\n\n")),
            "assistant" => {
                if !body.trim().is_empty() {
                    out.push_str(&format!("[assistant]\n{body}\n\n"));
                }
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    let name = c["function"]["name"].as_str().unwrap_or("?");
                    let args = clip(c["function"]["arguments"].as_str().unwrap_or_default(), PART_CHARS / 2);
                    out.push_str(&format!("[assistant called {name}] {args}\n\n"));
                }
            }
            other => out.push_str(&format!("[{other}]\n{body}\n\n")),
        }
    }
    if out.chars().count() <= TRANSCRIPT_CHARS {
        return out;
    }
    let half = TRANSCRIPT_CHARS / 2;
    let total = out.chars().count();
    let head: String = out.chars().take(half).collect();
    let tail: String = out.chars().skip(total - half).collect();
    format!("{head}\n…[{} characters in the middle left out]…\n{tail}", total - TRANSCRIPT_CHARS)
}

/// The conversation with `messages[from..cut]` replaced by one message: the
/// summary, and `words` (the message with the turn's own) when they were in
/// what went.
pub fn rebuilt(mut messages: Vec<Value>, from: usize, cut: usize, summary: &str, words: Option<&Value>) -> Vec<Value> {
    let mut text = format!("{SUMMARY_HEAD}\n\n{}", summary.trim());
    if let Some(w) = words {
        text.push_str(&format!("\n\n{WORDS_HEAD}\n\n{}", text_of(&w["content"])));
    }
    let tail = messages.split_off(cut);
    messages.truncate(from);
    messages.push(json!({ "role": "user", "content": text }));
    messages.extend(tail);
    messages
}

/// The summary of `part`, written by `runtime`, or why there is none.
pub async fn summarize(runtime: &dyn ModelRuntime, part: &[Value], model: Option<String>) -> Result<String, String> {
    let request = vec![
        json!({ "role": "system", "content": "You write working notes that let an agent continue a task." }),
        json!({ "role": "user", "content": format!("{ASK}\n\n<conversation>\n{}</conversation>", transcript(part)) }),
    ];
    let mut stream = runtime.step(request, None, true, model);
    let mut said = String::new();
    while let Some(ev) = stream.next().await {
        match ev {
            ChatEvent::Text(t) => said.push_str(&t),
            ChatEvent::Restart => said.clear(),
            ChatEvent::Done(m) => {
                if said.trim().is_empty() {
                    said = m.content;
                }
            }
            ChatEvent::Failed(e) => return Err(e),
            ChatEvent::QuotaExhausted { detail, .. } => return Err(detail),
            _ => {}
        }
    }
    let said = said.trim().to_string();
    if said.is_empty() {
        return Err("the summary came back empty".into());
    }
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(i: usize) -> [Value; 2] {
        [
            json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": format!("c{i}"), "type": "function", "function": { "name": "Bash", "arguments": "{\"command\":\"ls\"}" } }] }),
            json!({ "role": "tool", "tool_call_id": format!("c{i}"), "content": format!("out {i}") }),
        ]
    }

    fn convo(rounds: usize) -> Vec<Value> {
        let mut m = vec![json!({ "role": "system", "content": "sys" }), json!({ "role": "user", "content": "do it" })];
        for i in 0..rounds {
            m.extend(round(i));
        }
        m
    }

    #[test]
    fn the_cut_keeps_the_last_rounds_whole() {
        let m = convo(6);
        let at = cut(&m, 1).expect("something can go");
        assert_eq!(m[at]["role"], "assistant", "a round starts the tail");
        assert_eq!(m.len() - at, KEEP_ROUNDS * 2);
    }

    #[test]
    fn nothing_to_cut_in_a_short_turn() {
        assert_eq!(cut(&convo(0), 1), None);
        // One round: the first assistant message is the only one, and right after the words.
        assert_eq!(cut(&convo(1), 2), None);
    }

    #[test]
    fn the_words_survive_beside_the_summary() {
        let m = convo(6);
        let at = cut(&m, 1).unwrap();
        let words = m[1].clone();
        let out = rebuilt(m, 1, at, "ran ls three times", Some(&words));
        assert_eq!(out[0]["content"], "sys");
        let note = out[1]["content"].as_str().unwrap();
        assert!(note.starts_with(SUMMARY_HEAD) && note.contains("ran ls three times") && note.ends_with("do it"), "{note}");
        assert_eq!(out[2]["role"], "assistant");
        assert_eq!(out.len(), 2 + KEEP_ROUNDS * 2);
    }

    #[test]
    fn providers_saying_too_long() {
        for e in [
            "OpenAI 400: This model's maximum context length is 128000 tokens (context_length_exceeded)",
            "anthropic 400: prompt is too long: 210000 tokens > 200000 maximum",
            "DeepSeek: This model's maximum context length is 131072 tokens. Please reduce the length of the messages.",
        ] {
            assert!(overflowed(e), "{e}");
        }
        assert!(!overflowed("502 Bad Gateway"));
    }

    #[test]
    fn a_long_transcript_keeps_its_head_and_tail() {
        let big: Vec<Value> = (0..400).map(|i| json!({ "role": "user", "content": format!("{i} {}", "x".repeat(1_000)) })).collect();
        let t = transcript(&big);
        assert!(t.chars().count() < TRANSCRIPT_CHARS + 200);
        assert!(t.contains("[user]\n0 ") && t.contains("[user]\n399 ") && t.contains("left out"));
    }
}
