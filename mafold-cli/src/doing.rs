//! What an agent says it is doing, and how much it may say in between
//! (ops 12-04, flag `quietTurns`: 「额外回复的能力 … 过于嘈杂了 … 最长的情况 也是:
//! 3-4条最多两行(手机宽度)的额外回复 … 结合generating卡片 … 需要控制字数」,
//! picked «3 条 40 字»).
//!
//! `mafold doing "在合并 #2102"` writes one line into a file keyed by the
//! turn's draft; the daemon reads it into the generating card's `doing=` each
//! time it pushes the reply, so a step costs no message. `mafold send` to the
//! chat the turn answers is held to [`brain::QUIET_SENDS`] messages of at most
//! [`brain::QUIET_SEND_WIDTH`], counted in a file beside it.
//!
//! Files, like the draft pointer (`agent::draft_ptr_path`): the harness child
//! is a separate process, and its environment can't follow the turn.

use anyhow::{bail, Context, Result};
use mafold_core::mafold_types::brain;
use std::path::PathBuf;

fn keyed(kind: &str, draft: &str) -> PathBuf {
    let safe: String = draft.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    std::env::temp_dir().join(format!("mafold-{kind}-{safe}.txt"))
}

/// Where the line for the reply `draft` is kept.
pub fn line_path(draft: &str) -> PathBuf {
    keyed("doing", draft)
}

fn sends_path(draft: &str) -> PathBuf {
    keyed("sends", draft)
}

/// The line the agent last set for the reply `draft`, if any.
pub fn read(draft: &str) -> Option<String> {
    let s = std::fs::read_to_string(line_path(draft)).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// A new turn on `draft` starts with no line and no messages counted.
pub fn reset(draft: &str) {
    let _ = std::fs::remove_file(line_path(draft));
    let _ = std::fs::remove_file(sends_path(draft));
}

/// `mafold doing <text>`: set the line, cut to [`brain::DOING_WIDTH`].
pub fn set(text: &str) -> Result<()> {
    let draft = crate::turnenv::draft().context("`mafold doing` only works inside an agent's turn")?;
    let line = brain::clip(text, brain::DOING_WIDTH);
    if line.is_empty() {
        bail!("say what you are doing, e.g. mafold doing \"在合并 #2102\"");
    }
    std::fs::write(line_path(&draft), &line)?;
    let cut = if line.ends_with('…') && !text.trim().ends_with('…') { " (cut to fit)" } else { "" };
    println!("✓ working card: {line}{cut}");
    Ok(())
}

/// Before `mafold send` to `chat_id`: inside a quiet turn, a message to the
/// chat it answers must fit two phone lines, and only so many go out.
pub fn gate_send(chat_id: &str, text: &str) -> Result<()> {
    let Some(draft) = quiet_here(chat_id) else { return Ok(()) };
    check(text, count(&draft))
}

/// After a send [`gate_send`] let through: count it.
pub fn sent(chat_id: &str) {
    if let Some(draft) = quiet_here(chat_id) {
        let _ = std::fs::write(sends_path(&draft), (count(&draft) + 1).to_string());
    }
}

/// The turn's draft, when this turn is quiet and `chat_id` is the chat it
/// answers — a send anywhere else (handing work to another agent's room) is
/// not an interruption here.
fn quiet_here(chat_id: &str) -> Option<String> {
    if !crate::turnenv::quiet() {
        return None;
    }
    let here = std::env::var("MAFOLD_CONV").ok()?;
    if here.trim() != chat_id {
        return None;
    }
    crate::turnenv::draft()
}

fn count(draft: &str) -> usize {
    std::fs::read_to_string(sends_path(draft)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

fn check(text: &str, sent: usize) -> Result<()> {
    if sent >= brain::QUIET_SENDS {
        bail!(
            "not sent: this turn already sent {} messages here. Put the step on the working card \
             (mafold doing \"…\") and the rest in your reply.",
            brain::QUIET_SENDS
        );
    }
    let w = brain::width(text);
    if w > brain::QUIET_SEND_WIDTH {
        bail!(
            "not sent: {} Chinese characters / {} letters at most (two lines on a phone); this is about {}. \
             Say only the point; detail goes in your reply.",
            brain::QUIET_SEND_WIDTH / 2,
            brain::QUIET_SEND_WIDTH,
            w.div_ceil(2),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_short_messages_then_no_more() {
        assert!(check("开始做：卡片、cli、说明三处。", 0).is_ok());
        assert!(check("ok", 2).is_ok());
        let fourth = check("ok", 3).unwrap_err().to_string();
        assert!(fourth.contains("mafold doing"), "{fourth}");
    }

    #[test]
    fn a_message_past_two_phone_lines_is_refused() {
        assert!(check(&"字".repeat(40), 0).is_ok());
        let long = check(&"字".repeat(41), 0).unwrap_err().to_string();
        assert!(long.contains("two lines"), "{long}");
        assert!(check(&"a".repeat(80), 0).is_ok());
        assert!(check(&"a".repeat(81), 0).is_err());
    }

    #[test]
    fn the_line_is_read_back_and_reset() {
        let d = format!("t_{}", std::process::id());
        std::fs::write(line_path(&d), "  在合并 #2102\n").unwrap();
        assert_eq!(read(&d).as_deref(), Some("在合并 #2102"));
        reset(&d);
        assert_eq!(read(&d), None);
    }
}
