//! `mafold steer-hook` — Claude Code PostToolUse hook that delivers what the
//! user said WHILE the turn was running.
//!
//! The daemon's turns are long. A user who spots the agent going the wrong way
//! has, until now, had two options: `/stop` (kill it, lose the work) or send
//! another message (which starts a SECOND turn racing the first in the same
//! workdir). Neither is what anyone means by "no, the other file".
//!
//! So a mid-turn message becomes a CORRECTION to the turn in flight. The daemon
//! appends it to `$MAFOLD_STEER_FILE`; this hook runs after every tool call and,
//! when there is something waiting, hands it to the model as `additionalContext`
//! — which claude feeds in as part of that tool's result. The effect:
//!
//!   * the reasoning and partial text already on screen stay exactly as they are
//!     (nothing is killed, nothing is re-said),
//!   * tool calls that already finished stay in the turn with their results,
//!   * the tool that was RUNNING when they spoke finishes normally — this is a
//!     PostToolUse hook, so it cannot interrupt one,
//!   * and the correction takes effect at the next tool-result boundary.
//!
//! **Consuming is a race and is settled by rename.** The daemon also drains this
//! file when the turn ends (a correction that arrives after the model's last
//! tool call would otherwise be silently lost, and it must become the next turn
//! instead). `fs::rename` to a unique name is atomic on every platform we ship,
//! so exactly one of the two readers gets any given message.
//!
//! Empty is the overwhelmingly common case, and it costs one failed rename.
//!
//! **What the mailbox holds, and how it is worded, is not decided here.** Two
//! kinds of entry — said TO the agent (owed an answer) and the room around it
//! (background, never a follow-up of its own) — are encoded, parsed and framed
//! by `mafold_types::steer`, the rule the hosted brains read too. This file
//! only claims the mailbox and answers the hook.

use anyhow::Result;
use mafold_core::mafold_types::steer::{mailbox, Part};
use std::io::Read;

pub fn run() -> Result<()> {
    // Drain the PostToolUse JSON so claude's pipe never blocks. Nothing in it is
    // needed: what to say is in the steer file, and WHEN to say it is "now".
    let mut _input = String::new();
    let _ = std::io::stdin().read_to_string(&mut _input);

    // Via `turnenv` (see `ask_hook`): the steer file is per-TURN, the child's
    // environment is per-PROCESS, and a pooled process outlives its first turn.
    let Some(out) = crate::turnenv::steer_file().and_then(|p| response(&p)) else {
        // No output at all: claude treats an empty hook result as "nothing to
        // add", which is precisely true and adds no tokens to the turn.
        return Ok(());
    };
    println!("{out}");
    Ok(())
}

/// What a PostToolUse hook should answer when something arrived mid-turn, or
/// None when nothing did.
///
/// Shared by both deliveries: this command (a process claude spawns per tool
/// call, for a CLI without the control channel) and the in-process
/// `hook_callback` the connection answers directly. One body, so the two can
/// never drift into saying different things to the model.
pub fn response(path: &str) -> Option<serde_json::Value> {
    let text = Part::for_model(&mailbox::parse(&take(path)?))?;
    Some(serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": text,
        }
    }))
}

/// Atomically claim whatever is waiting in `path`, or None.
///
/// Rename-then-read, never read-then-delete: the daemon's end-of-turn drain runs
/// concurrently with this, and a read-then-delete would let both deliver the same
/// message — the model steered AND a duplicate follow-up turn asking the same
/// thing. The temp name carries this process's pid so two hooks (parallel tool
/// calls) can't collide either.
pub fn take(path: &str) -> Option<String> {
    let claim = format!("{path}.taken.{}", std::process::id());
    if std::fs::rename(path, &claim).is_err() {
        return None; // nothing waiting, or another reader got there first
    }
    let text = std::fs::read_to_string(&claim).ok();
    let _ = std::fs::remove_file(&claim);
    text.filter(|s| !s.trim().is_empty())
}

/// Is something said TO the agent waiting in `path`, unread — without taking
/// it? The room's background and background-task updates alone are not: they
/// never buy a reply (`mailbox::followup`, `bgtasks::only_updates`).
pub fn words_waiting(path: &str) -> bool {
    std::fs::read_to_string(path)
        .is_ok_and(|raw| !crate::bgtasks::only_updates(&raw) && mailbox::followup(&raw).is_some())
}
