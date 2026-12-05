//! The agent team (ops 12-04 in #agent team 协作; `.docs/agent-team-v1.md`).
//!
//! 「我在群内 比如@了几个agents 然后他们如何协调内容」: one message @-s several
//! agents. The floor (`.docs/a2a-v2.md`) already lets only one of them speak
//! first; this decides WHICH one, from what the team wrote down about itself:
//! the group's Space holds `memory/team.md`, plain words anyone in the group
//! may change, people and agents (「model pick的顺序能通过workspace memory来调整」).
//! Each agent reads it and judges whether it leads (「阅读space内容
//! 然后判断是否自己要牵头 默认为第一个@」):
//!
//! * nothing there that names any of the agents called ⇒ the first one @-ed
//!   leads, decided here without asking the model (ops «Skip when obvious»):
//!   the floor as it was, the lead told how the team works;
//! * otherwise every agent called asks its model, in a turn nobody sees
//!   (`[[lead]]` / `[[silent]]`). The one that says lead — and finds nobody
//!   speaking yet — takes the floor; the others stay quiet until its @ wakes
//!   them. Nobody took it ⇒ the first one @-ed does, after waiting out the
//!   others' turns.
//!
//! To read and change the file, an agent in a group whose Space is open to it
//! gets the whole Space on its computer — `~/.mafold/drives/groups/<id>/` — kept
//! both ways around each of its turns there (`drive::memory`, group scope).

use crate::client::Client;
use crate::drive::memory::MemorySync;
use crate::drive::GroupRemote;
use mafold_core::mafold_types::drive as wire;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What an agent says, alone, in its deciding turn when it leads this round.
pub const LEAD: &str = "[[lead]]";

/// The second version of a round (ops 12-05, #agent team 协作, flag `teamRound`):
/// every agent a PERSON @-s decides, team file or not, whether it leads, waits
/// for the lead's @, or was only mentioned (「有时候 我@他们 并不是要他们工作 …
/// 他们完全不应该参与」, 「所有@ 都应该wake … 你不能立如此如此多的规矩教育用户」).
/// The round is handed on in the main chat, three lines a turn with the rest
/// in `mafold/fold`, and the lead closes it with a conclusion and folds what
/// came between into a capsule (「在mainchat进行交接 … 最后需要一个最终结语 …
/// create capsule 把中间过程折叠起来」, «Only the lead»).
pub const FLAG: &str = "teamRound";

/// A deciding turn's answer: part of the work, waiting for the lead's @.
pub const WAIT: &str = "[[wait]]";

/// A deciding turn's answer: only mentioned, nothing asked of it.
pub const OUT: &str = "[[out]]";

/// What a deciding turn said (`FLAG`).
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
    let wait = answer.contains(WAIT) || answer.contains("[[silent]]");
    match (lead, wait, out) {
        (true, false, false) => Verdict::Lead,
        (false, false, true) => Verdict::Out,
        _ => Verdict::Wait,
    }
}

/// A round of the second version, as this daemon saw it start: who a
/// person's message called, so the hand-offs inside it stay in the main chat
/// and each turn is told it is in one. In memory: a restarted daemon forgets
/// a round, and its turns in it go back to the ordinary rules.
#[derive(Debug, Clone)]
pub struct Live {
    /// Everyone it called, in @ order, lowercased.
    pub seats: Vec<String>,
    /// This agent leads it.
    pub leading: bool,
    at: Instant,
}

/// How long a round counts as going on after it started.
const ROUND_LIFE: Duration = Duration::from_secs(2 * 3600);

fn rounds() -> &'static Mutex<HashMap<String, Live>> {
    static R: OnceLock<Mutex<HashMap<String, Live>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn surface(conv: &str, channel: Option<&str>) -> String {
    format!("{conv}#{}", channel.unwrap_or(""))
}

/// A person's message called several agents, this one among them: a round
/// starts on this surface (the last one there ends).
pub fn begin(conv: &str, channel: Option<&str>, seats: &[String]) {
    let live = Live {
        seats: seats.iter().map(|s| s.to_lowercase()).collect(),
        leading: false,
        at: Instant::now(),
    };
    let mut r = rounds().lock().unwrap_or_else(|e| e.into_inner());
    r.retain(|_, l| l.at.elapsed() < ROUND_LIFE);
    r.insert(surface(conv, channel), live);
}

/// This agent took the lead of the round on this surface.
pub fn lead(conv: &str, channel: Option<&str>) {
    if let Some(l) = rounds().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&surface(conv, channel)) {
        l.leading = true;
    }
}

/// The round going on on this surface, when `sender` (lowercased) sits in it:
/// its message is a hand-off inside the round.
pub fn handed_in(conv: &str, channel: Option<&str>, sender: &str) -> Option<Live> {
    let r = rounds().lock().unwrap_or_else(|e| e.into_inner());
    r.get(&surface(conv, channel))
        .filter(|l| l.at.elapsed() < ROUND_LIFE && l.seats.iter().any(|s| s.eq_ignore_ascii_case(sender)))
        .cloned()
}

/// How long a group whose Space this agent may not reach is left alone before
/// asking again (the flag may open, the agent may be let in).
const RECHECK: Duration = Duration::from_secs(600);

/// A group's Space on this computer, after a sync.
pub struct Space {
    pub dir: PathBuf,
    /// `memory/team.md`, when there is one.
    pub team: Option<String>,
}

/// How this round of several agents goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    /// One agent called, or no team file: the floor as it always was.
    Plain,
    /// The team file names none of the agents called: the first @ leads,
    /// told how the team works.
    FirstLeads,
    /// The team file may give the lead to someone else: each agent decides.
    Decide,
}

struct Syncs {
    open: HashMap<String, Arc<MemorySync>>,
    closed: HashMap<String, Instant>,
}

fn syncs() -> &'static Mutex<Syncs> {
    static S: OnceLock<Mutex<Syncs>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Syncs { open: HashMap::new(), closed: HashMap::new() }))
}

/// Where a group's Space is kept on this computer.
pub fn dir(conv: &str) -> PathBuf {
    crate::drive::drives_dir().join("groups").join(conv)
}

/// Bring this group's Space on this computer up to date, both ways. `None`
/// when it isn't open to this agent (not a group, the flag off, not a member)
/// — then nothing is made on disk.
pub async fn sync(client: &Client, conv: &str) -> Option<Space> {
    // A conversation id, and only that, names a folder here.
    if conv.is_empty() || !conv.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let known = {
        let s = syncs().lock().unwrap_or_else(|e| e.into_inner());
        if s.closed.get(conv).is_some_and(|at| at.elapsed() < RECHECK) {
            return None;
        }
        s.open.get(conv).cloned()
    };
    let dir = dir(conv);
    let sync = match known {
        Some(s) => s,
        None => {
            let api = Arc::new(GroupRemote { client: client.clone(), account: format!("group:{conv}") });
            if let Err(e) = crate::drive::DriveApi::list(&*api, None).await {
                println!("  (group Space: not open to me here — {})", crate::logfile::one_line(&format!("{e:#}")));
                syncs().lock().unwrap_or_else(|e| e.into_inner()).closed.insert(conv.to_string(), Instant::now());
                return None;
            }
            if std::fs::create_dir_all(&dir).is_err() {
                return None;
            }
            let s = Arc::new(MemorySync::open_group(api, &dir));
            syncs().lock().unwrap_or_else(|e| e.into_inner()).open.insert(conv.to_string(), s.clone());
            s
        }
    };
    if let Err(e) = sync.sync_group(&dir).await {
        // Shut since (the flag, the membership): forget it until RECHECK.
        eprintln!("group Space: sync failed ({})", crate::logfile::one_line(&format!("{e:#}")));
        let mut s = syncs().lock().unwrap_or_else(|e| e.into_inner());
        s.open.remove(conv);
        s.closed.insert(conv.to_string(), Instant::now());
        return None;
    }
    let team = std::fs::read_to_string(local(&dir, wire::TEAM_FILE)).ok();
    Some(Space { dir, team })
}

fn local(dir: &Path, path: &str) -> PathBuf {
    path.split('/').fold(dir.to_path_buf(), |p, seg| p.join(seg))
}

/// An agent called this round: its handle, and the name people call it by.
#[derive(Debug, Clone)]
pub struct Seat {
    pub handle: String,
    pub name: Option<String>,
}

/// The agents of `roster` (handles, in the order they were @-ed), with their
/// display names from the room.
pub async fn seats(client: &Client, conv: &str, roster: &[String]) -> Vec<Seat> {
    let names: HashMap<String, String> = client
        .group_bots(conv)
        .await
        .ok()
        .and_then(|r| r.get("items").and_then(|i| i.as_array()).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let b = e.get("bot")?;
            Some((b.get("username")?.as_str()?.to_lowercase(), b.get("display_name")?.as_str()?.to_string()))
        })
        .collect();
    roster.iter().map(|h| Seat { handle: h.clone(), name: names.get(&h.to_lowercase()).cloned() }).collect()
}

/// How this round goes (`Round`). `team` is `memory/team.md`; `roster` has
/// two or more agents (the floor), or the round is plain.
pub fn round(team: Option<&str>, seats: &[Seat]) -> Round {
    let Some(team) = team.filter(|t| !t.trim().is_empty()) else { return Round::Plain };
    if seats.len() < 2 {
        return Round::Plain;
    }
    if seats.iter().any(|s| names_seat(team, s)) {
        Round::Decide
    } else {
        Round::FirstLeads
    }
}

/// Does the team file name this agent — its handle, the part after its
/// owner's, or its display name? A name made of letters and digits counts
/// only as a whole word (`ops` is not in `devops`); one in another script
/// counts wherever it is.
fn names_seat(team: &str, seat: &Seat) -> bool {
    let local = seat.handle.rsplit(':').next().unwrap_or(&seat.handle).to_string();
    let mut needles = vec![seat.handle.clone(), local];
    needles.extend(seat.name.clone());
    let hay = team.to_lowercase();
    needles.iter().map(|n| n.trim().to_lowercase()).filter(|n| n.chars().count() >= 2).any(|n| word_in(&hay, &n))
}

fn word_in(hay: &str, needle: &str) -> bool {
    let wordy = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let at = from + i;
        let end = at + needle.len();
        let before = hay[..at].chars().next_back();
        let after = hay[end..].chars().next();
        let edge_ok = |c: Option<char>, inner: Option<char>| match (c, inner) {
            (Some(c), Some(n)) if wordy(n) => !wordy(c),
            _ => true,
        };
        if edge_ok(before, needle.chars().next()) && edge_ok(after, needle.chars().next_back()) {
            return true;
        }
        from = at + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Said at the top of every turn in a group whose Space is on this computer.
pub fn space_note(dir: &Path) -> String {
    format!(
        "[这个群的 Space 在你这台电脑上:{}。scheduled/ 是群里的定时任务,一个 .toml 就是一个(改文件就是改它);\
docs/ 放群里留的东西;memory/team.md 写着这个团队怎么协作 —— 一条消息同时 @ 了几个 agent 时,\
每个都先读它来定谁牵头。要改就直接改这些文件,你这一轮结束后会同步上去;服务器不收的文件会留在你这儿。]",
        crate::commands::strip_extended_prefix(&dir.to_string_lossy())
    )
}

fn named(s: &Seat) -> String {
    match &s.name {
        Some(n) => format!("@{} ({n})", s.handle),
        None => format!("@{}", s.handle),
    }
}

/// The deciding turn's frame: nothing of it reaches the chat.
pub fn decide_frame(me: &str, seats: &[Seat], team: &str) -> String {
    let order = seats.iter().map(named).collect::<Vec<_>>().join(" → ");
    let pos = seats.iter().position(|s| s.handle.eq_ignore_ascii_case(me)).map_or(0, |i| i + 1);
    format!(
        "[团队分工 —— 这一步不会出现在聊天里。下面这条消息同时叫了这几位,按 @ 的顺序:{order};你是第 {pos} 个。\
这个群的 Space 里 memory/team.md 写着这个团队怎么协作:\n---\n{}\n---\n\
先只判断一件事:这一轮该不该由你牵头。默认第一个被 @ 的牵头;只有 team.md 把这类事明确交给了某一位,才按它来。\
该你牵头,就只回复 `{LEAD}`;不该,就只回复 `[[silent]]`。别回答这条消息、别用任何工具、别写别的字 —— \
牵头的那位接下来会正式回复,其他人等它 @ 再开口。]",
        team.trim()
    )
}

/// The deciding turn of the second version (`FLAG`): lead, wait or out. The
/// team file is read when there is one; without it the first @ that is asked
/// to do something leads.
pub fn decide_frame_v2(me: &str, seats: &[Seat], team: Option<&str>) -> String {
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

/// How the second version's round is run (`FLAG`), told to every turn in it.
/// `lead`: this agent leads it, and closes it.
pub fn round_frame(conv: &str, lead: bool, others: &[String]) -> String {
    let others = others.iter().map(|u| format!("@{u}")).collect::<Vec<_>>().join(" ");
    let mut s = format!(
        "[团队一轮 —— 一起被叫的还有 {others}。整轮在主聊天里接力,不开 thread,你的回复就落在主聊天。\
① 回复正文最多手机三行(约 110 个字母 / 55 个汉字):这一步的结论;证据、数字、步骤、来源都放进它下面的 \
`{{% mafold/fold %}}` 卡(每行 `row|标题|几个字的摘要`,下面几行是这一行的细节,最多 8 行,`{{% /mafold/fold %}}` 收尾)。\
② 要谁接着做,就在回复最后另起一行、以 @他 开头写给他(写在句中的 @ 叫不醒);只叫真要干活的,只是被提到的 agent 别叫。\
③ 你这一步做完、不需要任何人接,就别 @ 任何 AI。"
    );
    if lead {
        s.push_str(&format!(
            "\n④ 你牵头,也由你收尾:等需要的人都做完,写这一轮的最终结语 —— 三行结论 + mafold/fold,不 @ 任何 AI。\
结语发出之前,先把从你的第一条交接到最后一步的中间消息折叠成一个胶囊(不含最开始的提问,也不含结语):\
`mafold capsule {conv} <消息id> <消息id> … --summary \"一句话:怎么走到这个结论的\"`(`mafold read` 能看到 id)。\
只有一条中间消息、或这一轮你一个人就做完了,就不用折叠。"
        ));
    }
    s.push(']');
    s
}

/// What the agent that leads is told about the team, inside the floor's frame.
pub fn lead_note(team: &str, by_default: bool) -> String {
    let why = if by_default { "没有别人接这一轮;你是第一个被 @ 的,你来牵头。" } else { "这一轮由你牵头。" };
    format!(
        "{why}这个团队怎么协作写在群 Space 的 memory/team.md 里(全文如下)。照它定这一轮怎么走 —— 接龙、\
在 thread 里讨论后由你总结、还是接龙 + 各自在 thread 里干活;它没写到的,按你判断。\n---\n{}\n---",
        team.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat(h: &str, n: &str) -> Seat {
        Seat { handle: h.into(), name: Some(n.into()) }
    }

    #[test]
    fn no_team_file_or_one_agent_is_the_plain_floor() {
        let two = [seat("opsdu:claude-code", "ops"), seat("linsky:opus48", "Rei")];
        assert_eq!(round(None, &two), Round::Plain);
        assert_eq!(round(Some("  \n"), &two), Round::Plain);
        assert_eq!(round(Some("- 安卓的问题 Rei 牵头"), &two[..1]), Round::Plain);
    }

    #[test]
    fn a_file_that_names_nobody_called_leaves_it_to_the_first() {
        let two = [seat("opsdu:claude-code", "ops"), seat("eons:deepseek", "DeepSeek")];
        let team = "- 默认:第一个被 @ 的牵头。\n- 要结论的:thread 里讨论,牵头的总结。\n- 安卓的问题 Rei 牵头。\n- devops 的事先问人。";
        assert_eq!(round(Some(team), &two), Round::FirstLeads, "`ops` inside `devops` is not the agent ops");
    }

    #[test]
    fn a_file_that_names_one_of_them_is_for_each_to_decide() {
        let two = [seat("opsdu:claude-code", "ops"), seat("linsky:opus48", "Rei")];
        assert_eq!(round(Some("- 安卓和真机的问题,Rei 牵头"), &two), Round::Decide);
        assert_eq!(round(Some("- 发版相关 @opsdu:claude-code 牵头"), &two), Round::Decide);
        assert_eq!(round(Some("- 发版找 claude-code"), &two), Round::Decide);
        assert_eq!(round(Some("- 安卓归 opus48"), &two), Round::Decide);
        let cjk = [seat("fei_pota:claude-code", "脆脆"), seat("eons:deepseek", "DeepSeek")];
        assert_eq!(round(Some("- 文案让脆脆来"), &cjk), Round::Decide);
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
    fn the_second_deciding_frame_offers_three_answers_and_reads_the_file_when_there_is_one() {
        let s = [seat("opsdu:claude-code", "ops"), seat("claude", "Claude")];
        let f = decide_frame_v2("claude", &s, None);
        assert!(f.contains("你是第 2 个") && f.contains(LEAD) && f.contains(WAIT) && f.contains(OUT));
        assert!(!f.contains("team.md 写着"), "no file, no file section");
        assert!(decide_frame_v2("claude", &s, Some("- 安卓 Rei 牵头")).contains("- 安卓 Rei 牵头"));
    }

    #[test]
    fn only_the_lead_is_told_to_close_and_fold() {
        let others = ["claude".to_string()];
        let lead = round_frame("c1", true, &others);
        assert!(lead.contains("mafold capsule c1") && lead.contains("@claude"));
        assert!(!round_frame("c1", false, &others).contains("mafold capsule"));
    }

    #[test]
    fn a_round_is_found_for_its_seats_on_its_surface_only() {
        let seats = ["Scout".to_string(), "analyst".to_string()];
        begin("conv-r", Some("ch"), &seats);
        assert!(handed_in("conv-r", Some("ch"), "scout").is_some());
        assert!(handed_in("conv-r", Some("ch"), "eons:x").is_none(), "not a seat");
        assert!(handed_in("conv-r", None, "scout").is_none(), "another surface");
        assert!(!handed_in("conv-r", Some("ch"), "analyst").unwrap().leading);
        lead("conv-r", Some("ch"));
        assert!(handed_in("conv-r", Some("ch"), "analyst").unwrap().leading);
    }

    #[test]
    fn the_deciding_frame_says_the_order_and_the_answers() {
        let s = [seat("opsdu:claude-code", "ops"), seat("linsky:opus48", "Rei")];
        let f = decide_frame("linsky:opus48", &s, "- 安卓 Rei 牵头\n");
        assert!(f.contains("@opsdu:claude-code (ops) → @linsky:opus48 (Rei)"));
        assert!(f.contains("你是第 2 个"));
        assert!(f.contains(LEAD) && f.contains("[[silent]]"));
    }
}
