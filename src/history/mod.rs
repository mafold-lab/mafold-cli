//! What a person said to their coding agent before they had this one: the chats
//! they had in Codex on this computer, brought into their direct chat with it
//! (ops 12-31, «这部分算作new agent的onboarding»). One chat there is one channel
//! here, and work goes on in it, in the folder it was about.
//!
//! The daemon does all of it, because the files are on its computer, and does
//! none of it on its own:
//!
//! 1. it posts a card (`mafold/history`) with the chats' titles, groups and
//!    dates, readable by its owner alone (`<card>.chats`);
//! 2. the owner picks, and the pick is an item only they can write
//!    (`<card>.want@<owner>`: `{ids, drop}`). The server holds every import to
//!    it (`import_chats`);
//! 3. the daemon reads each picked chat, hides the secrets in it, and sends it
//!    (`importChat`), saying where it is on the card (`<card>.got`).
//!
//! What was picked is on the server and what was done is in a file here, so a
//! computer that slept or a daemon that restarted takes up where it was.

pub mod codex;
pub mod groups;
pub mod write;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client::{AttachAs, Client, Dest};
use codex::{Listed, Picture};

pub const FLAG: &str = "importedHistory";
pub const CARD: &str = "mafold/history";
/// The card's place in its message: the only one there.
const SCOPE: &str = "mafold/history/0";
/// One `importChat` carries this much, at most.
const CALL_BYTES: usize = 700 * 1024;
const CALL_LINES: usize = 40;

/// What this agent has done, kept here: the card it posted and what came over.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// The card's message, the newest one.
    card: String,
    chat: String,
    done: HashMap<String, Done>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Done {
    channel: String,
    title: String,
    cwd: String,
    path: PathBuf,
    /// Turns sent. All of them, once `whole`.
    turns: usize,
    whole: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Want {
    ids: Vec<String>,
    drop: Vec<String>,
}

fn record_path(bot: &str) -> PathBuf {
    // Never a test's record in the home of whoever runs the tests.
    let home = match cfg!(test) {
        true => std::env::temp_dir().join(format!("mafold-history-records-{}", std::process::id())),
        false => crate::platform::home_dir().unwrap_or_else(|| PathBuf::from(".")),
    };
    let tag: String = bot.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    home.join(".mafold").join("history").join(format!("{tag}.json"))
}

fn load(bot: &str) -> Record {
    std::fs::read_to_string(record_path(bot)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save(bot: &str, r: &Record) {
    let path = record_path(bot);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec(r).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// One at a time: an import, or a new card taking over from the last one.
static RUN: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Is there anything to offer? Off the async runtime's threads: it reads files.
pub async fn any() -> bool {
    crate::flags::enabled(FLAG) && tokio::task::spawn_blocking(|| codex::any(&codex::home())).await.unwrap_or(false)
}

/// Post the card. `hello`: the line over it, in the owner's language. False
/// when there is nothing to list.
pub async fn offer(client: &Client, bot: &str, owner: &str, chat_id: &str, hello: &str) -> Result<bool> {
    let _one = RUN.lock().await;
    offer_from(codex::home(), client, bot, owner, chat_id, hello).await
}

async fn offer_from(home: PathBuf, client: &Client, bot: &str, owner: &str, chat_id: &str, hello: &str) -> Result<bool> {
    let chats = tokio::task::spawn_blocking(move || codex::list(&home)).await?;
    if chats.is_empty() {
        return Ok(false);
    }
    let mut rec = load(bot);
    let there = elsewhere(client, &chats).await?;
    let text = format!(
        "{hello}\n\n{{% {CARD} from=\"{}\" computer=\"{}\" /%}}",
        codex::SOURCE,
        crate::session::device_name().replace(['"', '%', '{', '}', '\n'], " ")
    );
    let sent = client.send_to(Dest::chat(chat_id), &text).await?;
    let card = sent["id"].as_str().context("sendMessage returned no id")?.to_string();
    let secrets = crate::conceal::local_credentials();
    let rows: Vec<Value> = chats
        .iter()
        .map(|c| json!({ "id": c.id, "t": clean_title(&c.title, &secrets), "p": name_of(c, &secrets), "g": key_of(c), "at": c.updated }))
        .collect();
    let list = fit(rows, there);
    let mine = [format!("@{}", owner.to_lowercase())];
    let write = ["sender".to_string()];
    let before = std::mem::replace(&mut rec.card, card.clone());
    rec.chat = chat_id.to_string();
    save(bot, &rec);
    client.set_card_state(&card, &format!("{SCOPE}.got"), &got(&rec, &Trouble::default(), None), &mine, &write).await?;
    client.set_card_state(&card, &format!("{SCOPE}.chats"), &list, &mine, &write).await?;
    if !before.is_empty() {
        // Only the newest card is listened to. The one before says so.
        let mut over = got(&rec, &Trouble::default(), None);
        over["moved"] = json!(true);
        if let Err(e) = client.set_card_state(&before, &format!("{SCOPE}.got"), &over, &mine, &write).await {
            eprintln!("history: the card before stays as it was: {e:#}");
        }
    }
    Ok(true)
}

/// The list as one item of the card's state, which holds 64 KB: the oldest
/// chats give way.
fn fit(mut rows: Vec<Value>, mut there: Value) -> Value {
    loop {
        let list = json!({ "chats": rows, "there": there });
        if list.to_string().len() <= 60_000 {
            return list;
        }
        for r in rows.drain(rows.len() - rows.len().div_ceil(10)..) {
            if let (Some(t), Some(id)) = (there.as_object_mut(), r["id"].as_str()) {
                t.remove(id);
            }
        }
    }
}

/// The name of a chat's group in Codex: its stack's here. Empty: none.
fn name_of(c: &Listed, secrets: &[String]) -> String {
    c.group.as_ref().map(|g| clean_title(&g.name, secrets)).unwrap_or_default()
}

fn key_of(c: &Listed) -> &str {
    c.group.as_ref().map_or("", |g| &g.key)
}

fn clean_title(t: &str, secrets: &[String]) -> String {
    crate::diagnose::mask_secrets(&crate::conceal::Concealer::mask_text(t, secrets))
}

/// Which of these chats the owner already has here, and with which agent.
async fn elsewhere(client: &Client, chats: &[Listed]) -> Result<Value> {
    let ids: Vec<&str> = chats.iter().map(|c| c.id.as_str()).collect();
    let v = client.imported_chats(codex::SOURCE, &ids).await?;
    let mut out = serde_json::Map::new();
    for c in v.as_array().into_iter().flatten() {
        if let Some(id) = c["id"].as_str() {
            out.insert(id.to_string(), json!({ "agent": c["agent"], "name": c["name"], "chat": c["chat_id"], "channel": c["channel_id"] }));
        }
    }
    Ok(Value::Object(out))
}

/// What went wrong this run: said on the card, tried again on the next one.
#[derive(Default)]
struct Trouble {
    failed: HashMap<String, String>,
    kept: Vec<String>,
}

/// `<card>.got`: where every chat is that came over, the one on its way, the
/// ones that couldn't come, and the ones an undo left because they are in use.
fn got(rec: &Record, t: &Trouble, now: Option<&str>) -> Value {
    let done: serde_json::Map<String, Value> = rec.done.iter().filter(|(_, d)| d.whole).map(|(id, d)| (id.clone(), json!(d.channel))).collect();
    json!({ "chat": rec.chat, "done": done, "now": now, "failed": t.failed, "kept": t.kept })
}

/// Called when the card's state changed, and on every connect. `moved`: a
/// channel that came over, and the folder work goes on in there.
pub fn wake(client: Client, bot: String, owner: String, moved: impl Fn(String, String) + Send + Sync + 'static) {
    if !crate::flags::enabled(FLAG) || load(&bot).card.is_empty() {
        return;
    }
    tokio::spawn(async move {
        for wait in [30, 120, 600, 0] {
            // The one that waited reads the pick afresh.
            let ran = {
                let _one = RUN.lock().await;
                run(&codex::home(), &client, &bot, &owner, &moved).await
            };
            let Err(e) = ran else { return };
            eprintln!("history: stopped ({e:#})");
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    });
}

/// Is this event the owner's pick on this agent's card?
pub fn is_pick(bot: &str, params: &Value) -> bool {
    params["key"].as_str().is_some_and(|k| k.starts_with(&format!("{SCOPE}.want@")))
        && params["message_id"].as_str().is_some_and(|m| m == load(bot).card)
}

async fn want(client: &Client, card: &str, owner: &str) -> Result<Want> {
    let s = client.get_card_state(card).await?;
    let item = &s["state"][format!("{SCOPE}.want@{}", owner.to_lowercase())]["v"];
    Ok(serde_json::from_value(item.clone()).unwrap_or_default())
}

async fn run(home: &std::path::Path, client: &Client, bot: &str, owner: &str, moved: &(impl Fn(String, String) + Send + Sync)) -> Result<()> {
    let mut rec = load(bot);
    let key = format!("{SCOPE}.got");
    let (mine, write) = ([format!("@{}", owner.to_lowercase())], ["sender".to_string()]);
    let mut trouble = Trouble::default();
    let mut said = Value::Null;
    let mut listed: Option<HashMap<String, Listed>> = None;
    loop {
        // Read again before each chat: an undo in the middle stops the rest.
        let want = want(client, &rec.card, owner).await?;
        if want.drop.iter().any(|id| rec.done.contains_key(id) && !trouble.kept.contains(id)) {
            let r = client.undo_import(&rec.card, codex::SOURCE).await?;
            for id in r["gone"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                rec.done.remove(id);
            }
            trouble.kept = r["kept"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            // One the server no longer has (its channel was deleted) is gone too.
            rec.done.retain(|id, _| !want.drop.contains(id) || trouble.kept.contains(id));
            save(bot, &rec);
        }
        let next = want.ids.iter().find(|id| {
            !want.drop.contains(id) && !trouble.failed.contains_key(*id) && !rec.done.get(*id).is_some_and(|d| d.whole)
        });
        let state = got(&rec, &trouble, next.map(String::as_str));
        if state != said {
            client.set_card_state(&rec.card, &key, &state, &mine, &write).await?;
            said = state;
        }
        let Some(id) = next.cloned() else { return Ok(()) };
        if listed.is_none() {
            let home = home.to_path_buf();
            let all = tokio::task::spawn_blocking(move || codex::list(&home)).await?;
            listed = Some(all.into_iter().map(|c| (c.id.clone(), c)).collect());
        }
        let Some(chat) = listed.as_ref().and_then(|l| l.get(&id)).cloned() else {
            trouble.failed.insert(id, "gone".into());
            continue;
        };
        let (path, now) = (chat.path.clone(), now().timestamp().max(0) as u64);
        let turns = match tokio::task::spawn_blocking(move || codex::read(&path, now)).await? {
            Ok(t) if !t.is_empty() => t,
            Ok(_) => {
                trouble.failed.insert(id, "empty".into());
                continue;
            }
            Err(e) => {
                eprintln!("history: can't read “{}”: {e:#}", chat.title);
                trouble.failed.insert(id, "error".into());
                continue;
            }
        };
        match bring(client, bot, &mut rec, &chat, turns).await {
            // The link, not the chat: the rest would fail the same way.
            Err(e) if !Client::is_api_error(&e) => return Err(e),
            Ok(channel) => {
                if std::path::Path::new(&chat.cwd).is_dir() {
                    moved(format!("{}#{channel}", rec.chat), chat.cwd.clone());
                }
                println!("✓ history: “{}” from {} is here", chat.title, codex::SOURCE);
            }
            Err(e) => {
                eprintln!("history: “{}” didn't come over: {e:#}", chat.title);
                trouble.failed.insert(id, "error".into());
            }
        }
    }
}

/// One chat, from its file to its channel.
async fn bring(client: &Client, bot: &str, rec: &mut Record, chat: &Listed, turns: Vec<codex::Turn>) -> Result<String> {
    let secrets = std::sync::Arc::new(crate::conceal::local_credentials());
    let title = clean_title(&chat.title, &secrets);
    let mut done = rec.done.get(&chat.id).cloned().unwrap_or_default();
    done.title = title.clone();
    done.cwd = chat.cwd.clone();
    done.path = chat.path.clone();
    let names = (title, name_of(chat, &secrets));
    let mut batch: Vec<Value> = Vec::new();
    let (mut bytes, mut upto) = (0, done.turns.min(turns.len()));
    let mut last = String::new();
    let total = turns.len();
    let from = upto;
    for turn in turns.into_iter().skip(from) {
        let (cwd, hide) = (chat.cwd.clone(), secrets.clone());
        let (n, asked_at) = (turn.n, in_order(&turn.asked_at, &last));
        let ended_at = in_order(&turn.ended_at, &asked_at);
        last = ended_at.clone();
        let replies = tokio::task::spawn_blocking(move || write::pieces(turn).iter().map(|t| write::write(t, &cwd, &hide)).collect::<Vec<_>>()).await?;
        for (i, w) in replies.into_iter().enumerate() {
            let mut lines = Vec::new();
            let said_with = pictures(client, w.said_pictures.clone()).await;
            if !w.said.trim().is_empty() || !said_with.is_empty() {
                lines.push(json!({ "id": format!("{n}:u"), "by": "me", "text": w.said, "at": asked_at, "attachments": said_with }));
            }
            let with = pictures(client, w.reply_pictures.clone()).await;
            let file = match w.outputs.is_empty() {
                true => None,
                false => Some(upload(client, serde_json::to_vec(&w.outputs)?, "output.json", "application/json").await?),
            };
            let reply = w.reply_with(file.as_deref());
            if !reply.is_empty() || !with.is_empty() {
                let id = if i == 0 { format!("{n}:a") } else { format!("{n}:a{}", i + 1) };
                lines.push(json!({ "id": id, "by": "agent", "text": reply, "at": ended_at, "attachments": with }));
            }
            let size: usize = lines.iter().map(|l| l.to_string().len()).sum();
            // Sent in the middle of a turn, that turn is read again after a
            // stop: a line already there is not added twice.
            if !batch.is_empty() && (bytes + size > CALL_BYTES || batch.len() + lines.len() > CALL_LINES) {
                send(client, rec, chat, &names, &mut done, &mut batch, upto).await?;
                rec.done.insert(chat.id.clone(), done.clone());
                save(bot, rec);
                bytes = 0;
            }
            bytes += size;
            batch.extend(lines);
        }
        upto = n + 1;
    }
    if !batch.is_empty() {
        send(client, rec, chat, &names, &mut done, &mut batch, upto).await?;
    }
    done.turns = total;
    done.whole = true;
    let channel = done.channel.clone();
    rec.done.insert(chat.id.clone(), done);
    save(bot, rec);
    Ok(channel)
}

async fn send(client: &Client, rec: &Record, chat: &Listed, (title, project): &(String, String), done: &mut Done, batch: &mut Vec<Value>, upto: usize) -> Result<()> {
    let body = json!({
        "card": rec.card, "source": codex::SOURCE, "id": chat.id, "title": title, "messages": batch,
        "project": project, "group": key_of(chat),
    });
    let r = client.import_chat(body).await?;
    done.channel = r["channel_id"].as_str().context("importChat returned no channel")?.to_string();
    done.turns = upto;
    batch.clear();
    Ok(())
}

/// Three tries, further apart: a link that dropped is usually back.
async fn again<T, F: std::future::Future<Output = Result<T>>>(f: impl Fn() -> F) -> Result<T> {
    for wait in [2, 10] {
        match f().await {
            Err(e) => {
                eprintln!("history: {e:#} — trying again in {wait}s");
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
            ok => return ok,
        }
    }
    f().await
}

async fn upload(client: &Client, bytes: Vec<u8>, name: &str, mime: &str) -> Result<String> {
    let up = again(|| client.upload_media(bytes.clone(), name, mime)).await?;
    up["id"].as_str().map(str::to_string).context("uploadFile returned no id")
}

/// The pictures that are still there. One that isn't is left out: the words
/// around it are the chat.
async fn pictures(client: &Client, all: Vec<Picture>) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, p) in all.into_iter().enumerate() {
        let (path, ours) = match p {
            Picture::Path(p) if write::is_picture(&p) => (p, false),
            Picture::Path(_) => continue,
            Picture::Bytes(b) => {
                let p = std::env::temp_dir().join(format!("mafold-history-{}-{i}.png", std::process::id()));
                if std::fs::write(&p, &b).is_err() {
                    continue;
                }
                (p, true)
            }
        };
        match client.upload_attachment(&path, AttachAs::Detected { original: false }).await {
            Ok(a) => out.push(a),
            Err(e) => eprintln!("history: a picture stayed behind: {e:#}"),
        }
        if ours {
            let _ = std::fs::remove_file(&path);
        }
    }
    out
}

fn now() -> chrono::DateTime<chrono::Utc> {
    std::time::SystemTime::now().into()
}

/// A time the server takes: never before the line above it, never in the future.
fn in_order(at: &str, after: &str) -> String {
    let t = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&chrono::Utc));
    let now = now() - chrono::Duration::seconds(60);
    let at = t(at).or_else(|| t(after)).unwrap_or(now).min(now);
    let at = t(after).map_or(at, |a| at.max(a));
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// For the agent's first turn in a channel that came over: where the rest is.
pub fn note(bot: &str, channel_id: Option<&str>) -> Option<String> {
    let channel = channel_id?;
    let rec = load(bot);
    let d = rec.done.values().find(|d| d.channel == channel)?;
    let zst = if d.path.extension().is_some_and(|e| e == "zst") { " (zstd-compressed)" } else { "" };
    Some(format!(
        "[This channel is a chat the user had in {}, brought over; the replies marked as yours in it were {}'s. \
         You are carrying it on. The original, with everything its commands printed, is {}{zst}, one JSON event a line. \
         Open it when the history here isn't enough.]",
        codex::SOURCE,
        codex::SOURCE,
        d.path.display()
    ))
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
