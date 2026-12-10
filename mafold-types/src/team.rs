//! A team round (flag `teamRound`, `.docs/agent-team-v2.md`): what every agent
//! a person's message @-s is told, and how its answer is read — one text for
//! the daemon (`mafold-cli` team.rs) and the hosted dispatcher (`mafold-api`
//! team_round.rs), so a computer agent and @claude in the same round read the
//! same rules (ops 12-05: «Server agents next»).
//!
//! 「所有@ 都应该wake … 你不能立如此如此多的规矩教育用户」: every agent called
//! wakes and first decides, in a turn nobody sees, whether it leads, waits for
//! the lead's @, or was only mentioned. The round is handed on in the main
//! chat, three lines a turn, and the lead closes it with a conclusion; what
//! came between folds into a capsule.

use std::time::Duration;

/// The flag. Read per person by the api (whoever's message starts the round)
/// and per owner by a daemon.
pub const FLAG: &str = "teamRound";

/// What an agent says, alone, in its deciding turn when it leads this round.
pub const LEAD: &str = "[[lead]]";

/// A deciding turn's answer: part of the work, waiting for the lead's @.
pub const WAIT: &str = "[[wait]]";

/// A deciding turn's answer: only mentioned, nothing asked of it.
pub const OUT: &str = "[[out]]";

/// The first version's "not me", read as [`WAIT`].
const SILENT: &str = "[[silent]]";

/// Every marker a deciding turn may answer with — none of them is ever words
/// for the chat.
pub const MARKERS: [&str; 4] = [LEAD, WAIT, OUT, SILENT];

/// How long each seat behind the head of the @s waits before deciding nobody
/// ahead of it is coming (`.docs/a2a-v2.md`).
pub const FLOOR_GRACE: Duration = Duration::from_secs(10);

/// What a deciding turn said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Lead,
    Wait,
    Out,
}

/// Read a deciding turn's ANSWER (its thinking already stripped). Exactly one
/// marker decides; none, or more than one, is `Wait` — the safe middle: it
/// says nothing unless the lead calls it or nobody leads at all.
pub fn verdict(answer: &str) -> Verdict {
    let lead = answer.contains(LEAD);
    let out = answer.contains(OUT);
    let wait = answer.contains(WAIT) || answer.contains(SILENT);
    match (lead, wait, out) {
        (true, false, false) => Verdict::Lead,
        (false, false, true) => Verdict::Out,
        _ => Verdict::Wait,
    }
}

/// How long a seat that waits gives the round before it leads it itself,
/// when nobody did: every seat's deciding turn, twice over, then its own place
/// in the @ order — so two that wait never open together.
pub fn lead_after(seats: usize, slot: usize) -> Duration {
    FLOOR_GRACE * (2 * seats as u32 + slot as u32)
}

/// An agent called this round: its handle, and the name people call it by.
#[derive(Debug, Clone)]
pub struct Seat {
    pub handle: String,
    pub name: Option<String>,
}

fn named(s: &Seat) -> String {
    match &s.name {
        Some(n) => format!("@{} ({n})", s.handle),
        None => format!("@{}", s.handle),
    }
}

/// The deciding turn's frame: lead, wait or out. Nothing of it reaches the
/// chat. `team` is the group Space's `memory/team.md`, read when there is one.
pub fn decide_frame(me: &str, seats: &[Seat], team: Option<&str>) -> String {
    let order = seats.iter().map(named).collect::<Vec<_>>().join(" → ");
    let pos = seats.iter().position(|s| s.handle.eq_ignore_ascii_case(me)).map_or(0, |i| i + 1);
    let team = match team.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("这个群的 Space 里 memory/team.md 写着这个团队怎么协作:\n---\n{t}\n---\n"),
        None => String::new(),
    };
    format!(
        "[团队分工 —— 这一步不会出现在聊天里。下面这条消息里 @ 了这几位,按出现的顺序:{order};你是第 {pos} 个。\
{team}被 @ 不一定是叫你干活:人常常只是在交代任务时提到某个 agent(「照 @x 的做法」「@x 不用管」)。\
读完整条消息,只判断你自己是哪一种,只回复一个标记:\n\
`{LEAD}` —— 这条消息主要是要你来做,或 team.md 把这类事交给了你;一轮只有一位牵头,拿不准时让给要干活的人里最先被 @ 的那位;\n\
`{WAIT}` —— 要你做其中一部分,等牵头的 @ 你再开口;\n\
`{OUT}` —— 你只是被提到,没让你做任何事,这一轮你不开口。\n\
别回答这条消息、别用任何工具、别写别的字。]"
    )
}

/// Who folds the middle of a round the lead closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// The lead runs `mafold capsule` itself (an agent on a computer).
    Command,
    /// The server folds it once the lead's conclusion is out (an agent the
    /// api runs: it has no `mafold` to run).
    Server,
}

/// How the round is run, told to every turn in it. `lead`: this agent leads
/// it, and closes it.
pub fn round_frame(conv: &str, lead: bool, others: &[String], fold: Fold) -> String {
    let others = others.iter().map(|u| format!("@{u}")).collect::<Vec<_>>().join(" ");
    let mut s = format!(
        "[团队一轮 —— 一起被叫的还有 {others}。整轮在主聊天里接力,不开 thread,你的回复就落在主聊天。\
① 回复正文最多手机三行(约 110 个字母 / 55 个汉字),只写这一步的结论,一两句;算式、数字、对比、证据、步骤、来源\
一律放进它下面的 `{{% mafold/fold %}}` 卡,正文里不展开(每行 `row|标题|几个字的摘要`,下面几行是这一行的细节,最多 8 行,`{{% /mafold/fold %}}` 收尾)。\
② 要谁接着做,就在回复最后另起一行、以 @他 开头写给他(写在句中的 @ 叫不醒);只叫真要干活的,只是被提到的 agent 别叫。\
③ 你这一步做完、不需要任何人接,就别 @ 任何 AI。"
    );
    if lead {
        s.push_str("\n④ 你牵头,也由你收尾:等需要的人都做完,写这一轮的最终结语 —— 三行结论 + mafold/fold,不 @ 任何 AI。");
        match fold {
            Fold::Command => s.push_str(&format!(
                "结语发出之前,先把从你的第一条交接到最后一步的中间消息折叠成一个胶囊(不含最开始的提问,也不含结语):\
`mafold capsule {conv} <消息id> <消息id> … --summary \"一句话:怎么走到这个结论的\"`(`mafold read` 能看到 id)。\
只有一条中间消息、或这一轮你一个人就做完了,就不用折叠。"
            )),
            Fold::Server => s.push_str("结语发出后,中间的交接会自动折叠成一个胶囊,你不用自己折叠。"),
        }
    }
    s.push(']');
    s
}

/// The round's length rule once more, after the message: the last thing a
/// model reads is what it follows (Mafold Free wrote 344–390 字 with rule ①
/// only in the frame above the message and team.md's "8 lines" below it).
pub fn length_tail() -> &'static str {
    "[回复前:不管 team.md 或别处写多少行,这一轮的正文最多 55 个汉字 / 110 个字母,只写结论;其余全放进 mafold/fold。]"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(h: &str, n: &str) -> Seat {
        Seat { handle: h.into(), name: Some(n.into()) }
    }

    #[test]
    fn a_deciding_answer_counts_only_when_it_is_one_marker() {
        assert_eq!(verdict("[[lead]]"), Verdict::Lead);
        assert_eq!(verdict(" [[out]]\n"), Verdict::Out);
        assert_eq!(verdict("[[wait]]"), Verdict::Wait);
        assert_eq!(verdict("[[silent]]"), Verdict::Wait, "the first version's answer still waits");
        assert_eq!(verdict(""), Verdict::Wait, "no answer: wait, never lead");
        assert_eq!(verdict("[[lead]] or [[out]]"), Verdict::Wait, "two answers say nothing");
        assert_eq!(verdict("[[out]] [[wait]]"), Verdict::Wait);
    }

    #[test]
    fn the_deciding_frame_offers_three_answers_and_reads_the_file_when_there_is_one() {
        let s = [seat("opsdu:claude-code", "ops"), seat("claude", "Claude")];
        let f = decide_frame("claude", &s, None);
        assert!(f.contains("@opsdu:claude-code (ops) → @claude (Claude)"));
        assert!(f.contains("你是第 2 个") && f.contains(LEAD) && f.contains(WAIT) && f.contains(OUT));
        assert!(!f.contains("team.md 写着"), "no file, no file section");
        assert!(decide_frame("claude", &s, Some("- 安卓 Rei 牵头")).contains("- 安卓 Rei 牵头"));
    }

    #[test]
    fn only_the_lead_is_told_to_close_and_only_a_computer_lead_folds_by_hand() {
        let others = ["claude".to_string()];
        let lead = round_frame("c1", true, &others, Fold::Command);
        assert!(lead.contains("mafold capsule c1") && lead.contains("@claude"));
        assert!(!round_frame("c1", false, &others, Fold::Command).contains("mafold capsule"));
        let hosted = round_frame("c1", true, &others, Fold::Server);
        assert!(hosted.contains("最终结语") && hosted.contains("自动折叠") && !hosted.contains("mafold capsule"));
        assert!(!round_frame("c1", false, &others, Fold::Server).contains("折叠"));
    }

    #[test]
    fn the_team_file_never_sets_the_length() {
        assert!(length_tail().contains("team.md") && length_tail().contains("55") && length_tail().contains("mafold/fold"));
    }

    #[test]
    fn a_waiting_seat_leads_after_every_deciding_turn_twice_then_its_place() {
        assert_eq!(lead_after(3, 0), Duration::from_secs(60));
        assert_eq!(lead_after(3, 2), Duration::from_secs(80));
    }
}
