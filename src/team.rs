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
//! Its pictures, videos and sounds come down only when the agent asks for one
//! (`mafold space get`, ops 12-09).

use crate::client::Client;
use crate::drive::memory::MemorySync;
use crate::drive::GroupRemote;
use anyhow::Context;
use mafold_core::mafold_types::drive as wire;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The round's words and answers, shared with the hosted dispatcher.
pub use mafold_core::mafold_types::team::{
    decide_frame, lead_after, length_tail, round_frame, verdict, Fold, Seat, Verdict, FLAG, FLOOR_GRACE, LEAD, OUT, WAIT,
};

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

/// Saying so when a round leaves a waiting seat out (flag `teamWaitNote`,
/// linsky 12-20 «没交棒就提醒»): an agent that chose `[[wait]]` stayed quiet
/// for good when the lead closed the round without calling it, and nobody in
/// the room could tell it had been waiting.
pub const WAIT_NOTE: &str = "teamWaitNote";

/// How often a waiting seat looks at the round.
const WATCH_EVERY: Duration = Duration::from_secs(20);

/// One message after a round's trigger, as `hand_off` reads it.
#[derive(Debug, Clone)]
pub struct Said {
    pub by: String,
    /// Still being written (`finalized_at` unset).
    pub open: bool,
    /// It calls the waiting seat.
    pub calls_me: bool,
    /// It calls one of the round's seats (a hand-off on its way).
    pub calls_seat: bool,
}

/// Where a round stands for a seat that waits in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOff {
    /// Not started, still being written, or handed on to someone.
    Going,
    /// Somebody called this seat, or it spoke: nothing to say.
    Called,
    /// The round went quiet without calling it; `lead` spoke first in it.
    LeftOut { lead: String },
}

/// `said`: the messages after the trigger, oldest first. `seats`: the round's,
/// lowercased; `me` among them.
pub fn hand_off(said: &[Said], seats: &[String], me: &str) -> HandOff {
    if said.iter().any(|m| m.calls_me || m.by.eq_ignore_ascii_case(me)) {
        return HandOff::Called;
    }
    let mates: Vec<&Said> = said
        .iter()
        .filter(|m| seats.iter().any(|s| s.eq_ignore_ascii_case(&m.by)))
        .collect();
    match mates.last() {
        None => HandOff::Going,
        Some(_) if mates.iter().any(|m| m.open) => HandOff::Going,
        Some(last) if last.calls_seat => HandOff::Going,
        Some(_) => HandOff::LeftOut { lead: mates[0].by.clone() },
    }
}

/// The line a seat that was left out says, under the person's message — in
/// the language that message was written in. `lead` without its @: naming it
/// must not wake it.
pub fn wait_note(lead: &str, zh: bool) -> String {
    if zh {
        format!("这一轮我在等 {lead} 交棒给我，它收尾时没叫我，所以我还没动手。要我做就直接 @ 我。")
    } else {
        format!("I was waiting for {lead} to hand me part of this round, and it ended without calling me, so I haven't started. @ me if you want me on it.")
    }
}

/// A seat that waits, once somebody else has taken the round: looks at it
/// every `WATCH_EVERY` until somebody calls this seat, or the round goes quiet
/// without that — two looks in a row, so a hand-off between two turns isn't
/// read as the end — and then says so, once. Its own task: the turn queue
/// behind it isn't held.
pub fn watch_hand_off(client: Client, chat: String, channel: Option<String>, trigger: String, seats: Vec<String>, me: String) {
    tokio::spawn(async move {
        let started = Instant::now();
        let mut quiet = 0;
        while started.elapsed() < ROUND_LIFE {
            tokio::time::sleep(WATCH_EVERY).await;
            let Ok(page) = client.get_chat_history(&chat, 50, channel.as_deref()).await else { continue };
            let items = page.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
            let Some((said, zh)) = after_trigger(&items, &trigger, &seats, &me) else {
                return; // scrolled off the page: too late to say anything
            };
            match hand_off(&said, &seats, &me) {
                HandOff::Going => quiet = 0,
                HandOff::Called => return,
                HandOff::LeftOut { lead } => {
                    quiet += 1;
                    if quiet < 2 {
                        continue;
                    }
                    println!("  (团队: 等的 @ 没来 {trigger} — 说一声)");
                    let dest = crate::client::Dest::chat(&chat).channel(channel.as_deref()).reply_to(&trigger);
                    let key = format!("wait-note-{trigger}-{me}");
                    if let Err(e) = client.send_message(dest, &wait_note(&lead, zh), &[], Some(&key)).await {
                        eprintln!("team: wait note not sent: {}", crate::logfile::one_line(&format!("{e:#}")));
                    }
                    return;
                }
            }
        }
    });
}

/// A history page read for `hand_off`: the messages after the trigger, oldest
/// first, and whether the trigger is written in Chinese. `None` when the
/// trigger isn't on the page.
fn after_trigger(items: &[serde_json::Value], trigger: &str, seats: &[String], me: &str) -> Option<(Vec<Said>, bool)> {
    let s = |m: &serde_json::Value, p: &str| m.pointer(p).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let t = items.iter().find(|m| m.get("id").and_then(|v| v.as_str()) == Some(trigger))?;
    let since = s(t, "/created_at");
    let zh = s(t, "/content").chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    let mut after: Vec<&serde_json::Value> = items
        .iter()
        .filter(|m| m.get("id").and_then(|v| v.as_str()) != Some(trigger) && s(m, "/created_at") >= since)
        .collect();
    after.sort_by_key(|m| s(m, "/created_at"));
    let said = after
        .into_iter()
        .map(|m| {
            let by = s(m, "/sender/username");
            let text = s(m, "/content");
            // An agent calls with an @ that opens a line; a person, anywhere.
            let ai = s(m, "/sender/kind") == "bot" || seats.iter().any(|x| x.eq_ignore_ascii_case(&by));
            let called = mafold_transcript::mention::summoned(&text, ai);
            Said {
                open: m.get("finalized_at").is_none_or(|v| v.is_null()),
                calls_me: called.iter().any(|h| h.eq_ignore_ascii_case(me)),
                calls_seat: called.iter().any(|h| seats.iter().any(|x| x.eq_ignore_ascii_case(h))),
                by,
            }
        })
        .collect();
    Some((said, zh))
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

/// A conversation id, and only that, names a folder here.
fn names_a_folder(conv: &str) -> bool {
    !conv.is_empty() && conv.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// Bring this group's Space on this computer up to date, both ways. `None`
/// when it isn't open to this agent (not a group, the flag off, not a member)
/// — then nothing is made on disk.
pub async fn sync(client: &Client, conv: &str) -> Option<Space> {
    if !names_a_folder(conv) {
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

/// `mafold space …` — the group's Space on this computer.
#[derive(clap::Subcommand)]
pub enum SpaceCmd {
    /// Bring a file of the group's Space to this computer — its pictures,
    /// videos and sounds aren't copied here with the rest — and print where it
    /// landed. From then on it is kept both ways like any file there: deleted
    /// here, it is deleted in Space.
    Get {
        /// Its path in the Space (`docs/trip/_media/a.png`), or where it would
        /// be in the folder here. Several at once are fine.
        #[arg(required = true)]
        paths: Vec<String>,
        /// The group, by its conversation id. Defaults to this turn's.
        #[arg(long)]
        group: Option<String>,
    },
}

pub async fn run(cmd: SpaceCmd, client: &Client) -> anyhow::Result<()> {
    match cmd {
        SpaceCmd::Get { paths, group } => {
            let conv = group
                .or_else(|| std::env::var("MAFOLD_CONV").ok())
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .context("which group? Run it inside a turn there, or pass --group <conversation id>")?;
            anyhow::ensure!(names_a_folder(&conv), "`{conv}` isn't a conversation id");
            let dir = dir(&conv);
            let api = Arc::new(GroupRemote { client: client.clone(), account: format!("group:{conv}") });
            // As a round does (`sync`): no folder is made for a Space this
            // agent can't reach.
            if !dir.is_dir() {
                crate::drive::DriveApi::list(&*api, None).await.context("this group's Space isn't open to you")?;
            }
            let space = MemorySync::open_group(api, &dir);
            let mut fetched = false;
            for p in &paths {
                let got = space.fetch_group(&dir, &space_path(&dir, p)).await?;
                let file = crate::commands::strip_extended_prefix(&got.file.to_string_lossy()).to_string();
                println!("{}{file}", if got.already { "already here: " } else { "✓ " });
                fetched |= !got.already;
            }
            if fetched {
                println!("(kept both ways from now on, like every file there: deleting it here deletes it in Space)");
            }
        }
    }
    Ok(())
}

/// A path in the group's Space from what the agent gave: the path itself
/// (`docs/a.png`), or where the file would be in the folder here.
fn space_path(dir: &Path, given: &str) -> String {
    match Path::new(given).strip_prefix(dir) {
        Ok(rel) => rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"),
        Err(_) => given.trim_start_matches("./").to_string(),
    }
}

/// The agents of `roster` (handles, in the order they were @-ed), with their
/// display names from the room.
pub async fn seats(client: &Client, conv: &str, roster: &[String]) -> Vec<Seat> {
    let names: HashMap<String, String> = client
        .group_bots(conv, None)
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
每个都先读它来定谁牵头。要改就直接改这些文件,你这一轮结束后会同步上去;服务器不收的文件会留在你这儿。\
图片、视频、音频不会拷到你这儿,要用哪个就 `mafold space get <它在 Space 里的路径>` 取下来。]",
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
pub fn decide_frame_v1(me: &str, seats: &[Seat], team: &str) -> String {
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

    /// `mafold space get <path>… [--group <id>]`: the path in the Space, or
    /// where the file would be in the folder here; the group defaults to the
    /// turn's. The turn's note says how.
    #[test]
    fn space_get_takes_a_path_in_the_space_or_in_the_folder_here() {
        use clap::Parser;
        const CONV: &str = "72355ef4-c43f-44ba-a0d5-b2c061026cd6";
        let parsed = crate::Cli::try_parse_from(["mafold", "space", "get", "docs/a.png", "docs/b.mp4", "--group", CONV]).unwrap();
        let crate::Cmd::Space { cmd: SpaceCmd::Get { paths, group } } = parsed.cmd else { panic!("not `space get`") };
        assert_eq!((paths, group.as_deref()), (vec!["docs/a.png".to_string(), "docs/b.mp4".to_string()], Some(CONV)));
        assert!(crate::Cli::try_parse_from(["mafold", "space", "get"]).is_err(), "a path is needed");

        let d = dir(CONV);
        assert_eq!(space_path(&d, "docs/trip/_media/a.png"), "docs/trip/_media/a.png");
        assert_eq!(space_path(&d, "./docs/a.png"), "docs/a.png");
        assert_eq!(space_path(&d, &d.join("docs").join("trip").join("a.png").to_string_lossy()), "docs/trip/a.png");
        assert_eq!(space_path(&d, "/elsewhere/docs/a.png"), "/elsewhere/docs/a.png", "outside the folder: the path rule refuses it");
        assert!(names_a_folder(CONV) && !names_a_folder("") && !names_a_folder("../x") && !names_a_folder("@ops"));

        assert!(space_note(&d).contains("`mafold space get <它在 Space 里的路径>`"));
    }

    #[test]
    fn the_deciding_frame_says_the_order_and_the_answers() {
        let s = [seat("opsdu:claude-code", "ops"), seat("linsky:opus48", "Rei")];
        let f = decide_frame_v1("linsky:opus48", &s, "- 安卓 Rei 牵头\n");
        assert!(f.contains("@opsdu:claude-code (ops) → @linsky:opus48 (Rei)"));
        assert!(f.contains("你是第 2 个"));
        assert!(f.contains(LEAD) && f.contains("[[silent]]"));
    }

    fn said(by: &str, open: bool, calls_me: bool, calls_seat: bool) -> Said {
        Said { by: by.into(), open, calls_me, calls_seat }
    }

    #[test]
    fn a_waiting_seat_hears_how_the_round_went() {
        let seats = vec!["linsky:muse".to_string(), "linsky:camellia".to_string()];
        let me = "linsky:camellia";
        // Nobody yet, and the lead still writing: going.
        assert_eq!(hand_off(&[], &seats, me), HandOff::Going);
        assert_eq!(hand_off(&[said("linsky:muse", true, false, false)], &seats, me), HandOff::Going);
        // The lead done, nobody called: left out, the lead named.
        assert_eq!(
            hand_off(&[said("linsky:muse", false, false, false)], &seats, me),
            HandOff::LeftOut { lead: "linsky:muse".into() }
        );
        // A hand-off to me, from the lead or the person: called.
        assert_eq!(hand_off(&[said("linsky:muse", false, true, true)], &seats, me), HandOff::Called);
        assert_eq!(hand_off(&[said("linsky:muse", false, false, false), said("linsky", false, true, false)], &seats, me), HandOff::Called);
        // Somebody else's words in between don't end it; a hand-off on its way doesn't either.
        assert_eq!(hand_off(&[said("linsky:muse", false, false, true)], &seats, me), HandOff::Going);
        assert_eq!(
            hand_off(&[said("linsky:muse", false, false, false), said("someone", false, false, false)], &seats, me),
            HandOff::LeftOut { lead: "linsky:muse".into() }
        );
    }

    #[test]
    fn the_page_is_read_after_the_trigger_only() {
        let seats = vec!["linsky:muse".to_string(), "linsky:camellia".to_string()];
        let items = vec![
            serde_json::json!({"id": "a", "created_at": "2026-12-20T03:18:00Z", "finalized_at": "2026-12-20T03:18:00Z",
                "sender": {"username": "linsky:muse", "kind": "bot"}, "content": "@linsky:camellia earlier"}),
            serde_json::json!({"id": "t", "created_at": "2026-12-20T03:19:00Z", "finalized_at": "2026-12-20T03:19:00Z",
                "sender": {"username": "linsky", "kind": "human"}, "content": "@linsky:muse @linsky:camellia 看上面"}),
            serde_json::json!({"id": "r", "created_at": "2026-12-20T03:20:00Z", "finalized_at": "2026-12-20T03:24:00Z",
                "sender": {"username": "linsky:muse", "kind": "bot"}, "content": "看完了，结论如下。顺便 @linsky:camellia 也看过"}),
        ];
        let (said, zh) = after_trigger(&items, "t", &seats, "linsky:camellia").unwrap();
        assert!(zh);
        assert_eq!(said.len(), 1, "the trigger and what came before it aren't read");
        assert!(!said[0].calls_me, "an agent's @ mid-sentence only names");
        assert_eq!(hand_off(&said, &seats, "linsky:camellia"), HandOff::LeftOut { lead: "linsky:muse".into() });
        assert!(after_trigger(&items, "gone", &seats, "linsky:camellia").is_none());
        assert!(!wait_note("linsky:muse", true).contains("@linsky") && !wait_note("linsky:muse", false).contains("@linsky"), "naming the lead doesn't wake it");
    }
}
