//! The brain card: how an agent's turn reads while it works (flag
//! `brainCard`). Its work — thinking, reads, edits, commands — goes into one
//! card that stops at a set height (`cards/brain`, drawn by
//! `mafold-transcript`), and the agent talks to the room in messages of its
//! own, the way a person texts an update. When it finishes, what it wrote last
//! is the reply, with the card's steps folded under it.
//!
//! The card is drawn by the driver; the talking is the agent's. This is the
//! paragraph of the system prompt that tells it so — one text for every kind
//! of agent, like [`crate::a2a::advice`].

/// The flag's key: read by the daemon as the bot (its owner's record covers
/// it), and by the api for an agent it runs.
pub const FLAG: &str = "brainCard";

/// The flag that trades step-by-step messages for a line on the working card
/// (ops 12-04, «3 条 40 字»): read as the bot, like [`FLAG`].
pub const QUIET_FLAG: &str = "quietTurns";

/// How many messages a turn may send to the chat it answers ([`QUIET_FLAG`]).
pub const QUIET_SENDS: usize = 3;
/// How wide one of those may be, in [`width`] — 40 Chinese characters, about
/// two lines on a phone.
pub const QUIET_SEND_WIDTH: usize = 80;
/// How wide the working card's line may be, in [`width`] — 20 Chinese
/// characters.
pub const DOING_WIDTH: usize = 40;

/// What the agent is told about working under the brain card. `shell`: it
/// sends with `mafold send` (an agent on a computer); otherwise with its
/// `send_message` tool. `quiet`: [`QUIET_FLAG`] is on.
pub fn advice(shell: bool, quiet: bool) -> String {
    let send = if shell {
        "send it as its own message with `mafold send <chat> \"…\"` (in a thread or a channel it \
         stays where your turn is)"
    } else {
        "send it as its own message with the `send_message` tool"
    };
    let talk = if quiet {
        format!(
            "{} When something worth an interruption comes up — the plan changed, you found \
             something that matters, a question that can't wait — {send}.",
            doing_advice(shell)
        )
    } else {
        format!(
            "When you have something to tell them while you work — that you've started on a longer \
             job, something you found that changes the plan, a question that can't wait — {send}: \
             short, the way a person texts an update. The card moves under each message you send, so \
             it stays last. Send one when it's worth an interruption, not one per step, and none for \
             a quick answer."
        )
    };
    format!(
        "WHILE YOU WORK: your turn shows as a working card at the bottom of the chat — your \
         thinking, the files you read, your edits and commands, with the time and tokens — and \
         it stops at a set height, so the people here watch the work without reading it. What \
         you write between steps goes into that card; it isn't a message to anyone. {talk} What \
         you write last is your reply: the card gives way to it and its steps fold under it. Make \
         it the summary — what you did, what came of it, what's next — without repeating what \
         you already sent."
    )
}

/// The [`QUIET_FLAG`] rules: the working card's line, and the cap on messages.
/// Said on its own where the brain card is off. `shell` as in [`advice`].
pub fn doing_advice(shell: bool) -> String {
    let (doing, send) = if shell {
        ("`mafold doing \"在合并 #2102\"`", "`mafold send`")
    } else {
        ("the `doing` tool, e.g. 在合并 #2102", "`send_message`")
    };
    format!(
        "Say what you are doing on the working card's line, not in messages: {doing} — at most {} Chinese characters ({} letters); each one replaces the one \
         before, and the line goes when your turn ends. Update it when the step changes, not on \
         every command. Messages in the middle of a turn to the chat you are answering: at most \
         {QUIET_SENDS}, each at most {} Chinese characters ({} letters), about two lines on a \
         phone. {send} refuses the rest; everything else goes in your reply.",
        DOING_WIDTH / 2,
        DOING_WIDTH,
        QUIET_SEND_WIDTH / 2,
        QUIET_SEND_WIDTH,
    )
}

/// Display width on a phone: a Chinese, Japanese or Korean character (or any
/// other wide one) counts 2, everything else 1 — so 40 Chinese characters and
/// 80 letters fill about the same two lines.
pub fn width(s: &str) -> usize {
    s.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

fn wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
}

/// `s` cut to `max` [`width`], ending in `…` where it was cut.
pub fn clip(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if width(&s) <= max {
        return s;
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = if wide(c) { 2 } else { 1 };
        if w + cw > max.saturating_sub(1) {
            break;
        }
        w += cw;
        out.push(c);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_way_to_send_matches_what_the_agent_has() {
        let shell = advice(true, false);
        assert!(shell.contains("`mafold send <chat>"), "{shell}");
        assert!(!shell.contains("send_message"), "{shell}");
        let hosted = advice(false, false);
        assert!(hosted.contains("`send_message` tool"), "{hosted}");
        assert!(!hosted.contains("mafold send"), "{hosted}");
        for s in [shell, hosted] {
            assert!(s.starts_with("WHILE YOU WORK:"), "{s}");
            assert!(s.contains("What you write last is your reply"), "{s}");
        }
    }

    #[test]
    fn quiet_trades_step_messages_for_the_line() {
        let q = advice(true, true);
        assert!(q.contains("mafold doing"), "{q}");
        assert!(q.contains("at most 3"), "{q}");
        assert!(!q.contains("that you've started on a longer job"), "{q}");
        assert!(q.contains("What you write last is your reply"), "{q}");
        assert!(!advice(true, false).contains("mafold doing"));
        // An agent with no shell is told of its tools, never of a command.
        let hosted = advice(false, true);
        assert!(hosted.contains("the `doing` tool") && hosted.contains("`send_message` refuses"), "{hosted}");
        assert!(!hosted.contains("mafold doing") && !hosted.contains("mafold send"), "{hosted}");
    }

    #[test]
    fn width_counts_chinese_twice_and_clip_cuts_at_it() {
        assert_eq!(width("在合并 #2102"), 6 + 6);
        assert_eq!(width("merge"), 5);
        let long = "正".repeat(30);
        let cut = clip(&long, DOING_WIDTH);
        assert!(width(&cut) <= DOING_WIDTH, "{cut}");
        assert!(cut.ends_with('…'));
        assert_eq!(clip("  在合并\n #2102 ", DOING_WIDTH), "在合并 #2102");
    }
}
