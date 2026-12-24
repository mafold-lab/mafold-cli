//! `mafold channels` — manage a forum's channels from the CLI, so a bot (or a
//! human with a token) can run its own group: list/create/rename/icon/close/
//! pin/archive/delete/stack. Authority is the SERVER's, account-symmetric: managers always,
//! ordinary members when the forum's member-channels toggle is on, and a
//! channel's creator may rename/close their own (Telegram parity).
//!
//! `<chat>` is a conversation id or `@username` (same resolution as `send`);
//! `<channel>` is a channel id or its name (leading `#` optional).

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};

use crate::client::Client;

#[derive(Subcommand)]
pub enum ChannelsCmd {
    /// List the forum's channels (`#all` is implicit and not listed).
    List { chat: String },
    /// Create a channel.
    Create {
        chat: String,
        name: String,
        /// Emoji icon (e.g. --icon 🐛). Omit for the default "#" tile.
        #[arg(long)]
        icon: Option<String>,
    },
    /// Rename a channel. A channel created without a name ("untitled") may be
    /// named once by anyone who posts in it — the agent answering there, say.
    Rename {
        chat: String,
        channel: String,
        /// The new name; the rest of the line, so it needs no quotes.
        #[arg(required = true, num_args = 1..)]
        name: Vec<String>,
    },
    /// Set a channel's emoji icon; omit <icon> to clear it.
    Icon {
        chat: String,
        channel: String,
        icon: Option<String>,
    },
    /// Close a channel (read-only lock; history stays, reopen anytime).
    Close { chat: String, channel: String },
    /// Reopen a closed channel.
    Reopen { chat: String, channel: String },
    /// Pin a channel to the top section (cap 5).
    Pin { chat: String, channel: String },
    /// Unpin a channel.
    Unpin { chat: String, channel: String },
    /// Archive a channel (out of the main list into the Archive drawer; it
    /// stays writable — `close` is the read-only lock).
    Archive { chat: String, channel: String },
    /// Bring an archived channel back into the main list.
    Unarchive { chat: String, channel: String },
    /// Delete a channel AND all its contents. Destructive — requires --yes.
    Delete {
        chat: String,
        channel: String,
        /// Confirm the irreversible delete.
        #[arg(long, short)]
        yes: bool,
    },
    /// Channel stacks: channels put together under one name in the picker.
    ///
    /// Everyone in the room sees the same stacks, and whoever may pin a channel
    /// there may change them (a group's owner and admins). A channel is in one
    /// stack at most, and a stack holds two channels or more: taken down to one,
    /// it goes away. The channels themselves always stay.
    Stack {
        #[command(subcommand)]
        cmd: StackCmd,
    },
}

/// `<stack>` is a stack's name or its id (`stack list` prints both).
#[derive(Subcommand)]
pub enum StackCmd {
    /// List the room's stacks and what is in each.
    List { chat: String },
    /// Put two or more channels in a new stack.
    Create {
        chat: String,
        #[arg(required = true, num_args = 2..)]
        channels: Vec<String>,
        /// What the stack is called.
        #[arg(long)]
        name: String,
    },
    /// Put more channels in a stack. One that is in another stack moves over.
    Add {
        chat: String,
        stack: String,
        #[arg(required = true, num_args = 1..)]
        channels: Vec<String>,
    },
    /// Take channels out of a stack; they go back to the plain list.
    Remove {
        chat: String,
        stack: String,
        #[arg(required = true, num_args = 1..)]
        channels: Vec<String>,
    },
    /// Rename a stack.
    Rename {
        chat: String,
        stack: String,
        /// The new name; the rest of the line, so it needs no quotes.
        #[arg(required = true, num_args = 1..)]
        name: Vec<String>,
    },
    /// Keep a stack at the top of the list.
    Pin { chat: String, stack: String },
    /// Unpin a stack.
    Unpin { chat: String, stack: String },
    /// Take a stack apart. Its channels stay, in the plain list.
    Delete { chat: String, stack: String },
}

pub async fn run(cmd: ChannelsCmd, client: &Client) -> Result<()> {
    match cmd {
        ChannelsCmd::List { chat } => {
            let chat_id = client.resolve_chat(&chat).await?;
            // Another of this agent's rooms is opened only for a turn whose
            // people could open it themselves (`chat::ensure_may_open`).
            crate::chat::ensure_may_open(client, &chat_id).await;
            let channels = fetch(client, &chat_id).await?;
            if channels.is_empty() {
                println!("(no channels — the forum only has its implicit #all timeline)");
                return Ok(());
            }
            for c in &channels {
                let icon = c["icon"].as_str().unwrap_or("#");
                let name = c["name"].as_str().unwrap_or("?");
                let mut marks: Vec<String> = Vec::new();
                if c["pinned"].as_bool() == Some(true) {
                    marks.push("pinned".into());
                }
                if c["closed"].as_bool() == Some(true) {
                    marks.push("closed".into());
                }
                if c["archived"].as_bool() == Some(true) {
                    marks.push("archived".into());
                }
                if is_untitled(c) {
                    marks.push("untitled — address it by id".into());
                }
                let unread = c["unread_count"].as_u64().unwrap_or(0);
                if unread > 0 {
                    marks.push(format!("{unread} unread"));
                }
                let suffix = if marks.is_empty() {
                    String::new()
                } else {
                    format!("  ({})", marks.join(", "))
                };
                println!(
                    "{icon} {name}{suffix}\n  id: {}",
                    c["id"].as_str().unwrap_or("?")
                );
            }
        }
        ChannelsCmd::Create { chat, name, icon } => {
            let chat_id = client.resolve_chat(&chat).await?;
            crate::chat::ensure_may_open(client, &chat_id).await;
            let ch = client
                .create_channel(&chat_id, &name, icon.as_deref())
                .await?;
            println!(
                "✓ created #{} (id {})",
                ch["name"].as_str().unwrap_or(&name),
                ch["id"].as_str().unwrap_or("?")
            );
        }
        ChannelsCmd::Rename {
            chat,
            channel,
            name,
        } => {
            // A model writes the name the way it reads in the list: `#Q4 plan`.
            let name = name.join(" ");
            let name = name.trim().trim_start_matches('#').trim();
            if name.is_empty() {
                bail!("give the channel a name");
            }
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client
                .edit_channel(&chat_id, &id(&ch)?, Some(name), None)
                .await?;
            println!(
                "✓ renamed #{} → #{}",
                ch["name"].as_str().unwrap_or("?"),
                name
            );
        }
        ChannelsCmd::Icon {
            chat,
            channel,
            icon,
        } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            // The API contract: Some("") clears, absent = unchanged.
            let icon = icon.unwrap_or_default();
            client
                .edit_channel(&chat_id, &id(&ch)?, None, Some(&icon))
                .await?;
            if icon.is_empty() {
                println!("✓ cleared icon on #{}", ch["name"].as_str().unwrap_or("?"));
            } else {
                println!(
                    "✓ set icon {icon} on #{}",
                    ch["name"].as_str().unwrap_or("?")
                );
            }
        }
        ChannelsCmd::Close { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client.set_channel_closed(&chat_id, &id(&ch)?, true).await?;
            println!(
                "✓ closed #{} (read-only; `reopen` to unlock)",
                ch["name"].as_str().unwrap_or("?")
            );
        }
        ChannelsCmd::Reopen { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client
                .set_channel_closed(&chat_id, &id(&ch)?, false)
                .await?;
            println!("✓ reopened #{}", ch["name"].as_str().unwrap_or("?"));
        }
        ChannelsCmd::Pin { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client.set_channel_pinned(&chat_id, &id(&ch)?, true).await?;
            println!("✓ pinned #{}", ch["name"].as_str().unwrap_or("?"));
        }
        ChannelsCmd::Unpin { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client
                .set_channel_pinned(&chat_id, &id(&ch)?, false)
                .await?;
            println!("✓ unpinned #{}", ch["name"].as_str().unwrap_or("?"));
        }
        ChannelsCmd::Archive { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client
                .set_channel_archived(&chat_id, &id(&ch)?, true)
                .await?;
            println!(
                "✓ archived #{} (still writable; `unarchive` to bring it back)",
                ch["name"].as_str().unwrap_or("?")
            );
        }
        ChannelsCmd::Unarchive { chat, channel } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            client
                .set_channel_archived(&chat_id, &id(&ch)?, false)
                .await?;
            println!("✓ unarchived #{}", ch["name"].as_str().unwrap_or("?"));
        }
        ChannelsCmd::Delete { chat, channel, yes } => {
            let (chat_id, ch) = resolve(client, &chat, &channel).await?;
            let name = ch["name"].as_str().unwrap_or("?").to_string();
            if !yes {
                bail!("deleting #{name} removes the channel AND all its messages — re-run with --yes to confirm");
            }
            client.delete_channel(&chat_id, &id(&ch)?).await?;
            println!("✓ deleted #{name} and its contents");
        }
        ChannelsCmd::Stack { cmd } => run_stack(cmd, client).await?,
    }
    Ok(())
}

async fn run_stack(cmd: StackCmd, client: &Client) -> Result<()> {
    let (StackCmd::List { chat }
    | StackCmd::Create { chat, .. }
    | StackCmd::Add { chat, .. }
    | StackCmd::Remove { chat, .. }
    | StackCmd::Rename { chat, .. }
    | StackCmd::Pin { chat, .. }
    | StackCmd::Unpin { chat, .. }
    | StackCmd::Delete { chat, .. }) = &cmd;
    let chat_id = client.resolve_chat(chat).await?;
    // Before its channels are listed back — see `ChannelsCmd::List`.
    crate::chat::ensure_may_open(client, &chat_id).await;
    let channels = fetch(client, &chat_id).await?;
    let before = stacks_of(client.channel_stacks(&chat_id).await?);
    let save = |id: Option<String>, change: Value| {
        let mut body = change;
        body["chat_id"] = json!(chat_id);
        if let Some(id) = id {
            body["id"] = json!(id);
        }
        client.save_channel_stack(body)
    };
    match cmd {
        StackCmd::List { .. } => {
            if before.is_empty() {
                println!("(no channel stacks here)");
            }
            for s in &before {
                let pinned = if s["pinned"].as_bool() == Some(true) { "  (pinned)" } else { "" };
                println!(
                    "{}{pinned}\n  id: {}\n  channels: {}",
                    title(s),
                    s["id"].as_str().unwrap_or("?"),
                    names(&channels, &ids_in(s))
                );
            }
        }
        StackCmd::Create { channels: want, name, .. } => {
            let name = name.trim();
            if name.is_empty() {
                bail!("give the stack a name");
            }
            let ids = pick_all(&channels, &want)?;
            if ids.len() < 2 {
                bail!("a stack holds two channels or more");
            }
            let r = save(None, json!({ "title": name, "conv_ids": ids })).await?;
            println!(
                "✓ made the stack {}: {}\n  id: {}",
                title(&r["stack"]),
                names(&channels, &ids_in(&r["stack"])),
                r["stack"]["id"].as_str().unwrap_or("?")
            );
            print_moved(&channels, &before, None, &ids);
        }
        StackCmd::Add { stack, channels: want, .. } => {
            let s = pick_stack(&before, &stack)?;
            let had = ids_in(s);
            let new: Vec<String> = pick_all(&channels, &want)?.into_iter().filter(|c| !had.contains(c)).collect();
            if new.is_empty() {
                println!("already in {}: {}", title(s), names(&channels, &had));
                return Ok(());
            }
            let ids: Vec<String> = had.into_iter().chain(new.iter().cloned()).collect();
            let r = save(Some(id(s)?), json!({ "conv_ids": ids })).await?;
            println!("✓ {}: {}", title(&r["stack"]), names(&channels, &ids_in(&r["stack"])));
            print_moved(&channels, &before, s["id"].as_str(), &new);
        }
        StackCmd::Remove { stack, channels: want, .. } => {
            let s = pick_stack(&before, &stack)?;
            let had = ids_in(s);
            let out = pick_all(&channels, &want)?;
            let strangers: Vec<String> = out.iter().filter(|c| !had.contains(c)).cloned().collect();
            if !strangers.is_empty() {
                bail!("not in {}: {} — it holds {}", title(s), names(&channels, &strangers), names(&channels, &had));
            }
            let left: Vec<String> = had.into_iter().filter(|c| !out.contains(c)).collect();
            let r = save(Some(id(s)?), json!({ "conv_ids": left })).await?;
            match r["stack"].is_object() {
                true => println!("✓ {}: {}", title(&r["stack"]), names(&channels, &ids_in(&r["stack"]))),
                false => println!("✓ {} is gone: a stack holds two channels or more. Its channels are in the plain list", title(s)),
            }
        }
        StackCmd::Rename { stack, name, .. } => {
            let name = name.join(" ");
            let name = name.trim();
            if name.is_empty() {
                bail!("give the stack a name");
            }
            let s = pick_stack(&before, &stack)?;
            let r = save(Some(id(s)?), json!({ "title": name })).await?;
            println!("✓ renamed {} → {}", title(s), title(&r["stack"]));
        }
        StackCmd::Pin { stack, .. } => {
            let s = pick_stack(&before, &stack)?;
            save(Some(id(s)?), json!({ "pinned": true })).await?;
            println!("✓ pinned {}", title(s));
        }
        StackCmd::Unpin { stack, .. } => {
            let s = pick_stack(&before, &stack)?;
            save(Some(id(s)?), json!({ "pinned": false })).await?;
            println!("✓ unpinned {}", title(s));
        }
        StackCmd::Delete { stack, .. } => {
            let s = pick_stack(&before, &stack)?;
            client.delete_channel_stack(&chat_id, &id(s)?).await?;
            println!("✓ took {} apart; its channels are in the plain list: {}", title(s), names(&channels, &ids_in(s)));
        }
    }
    Ok(())
}

fn stacks_of(r: Value) -> Vec<Value> {
    r["stacks"].as_array().cloned().unwrap_or_default()
}

/// A stack's name as printed. One made by a drop may have none.
fn title(s: &Value) -> String {
    match s["title"].as_str().unwrap_or_default() {
        "" => "“Stack” (unnamed)".into(),
        t => format!("“{t}”"),
    }
}

fn ids_in(s: &Value) -> Vec<String> {
    let ids = s["conv_ids"].as_array();
    ids.into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect()
}

fn names(channels: &[Value], ids: &[String]) -> String {
    let name = |id: &String| match channels.iter().find(|c| c["id"].as_str() == Some(id)) {
        Some(c) if !is_untitled(c) => format!("#{}", c["name"].as_str().unwrap_or("?")),
        _ => format!("(untitled, id {id})"),
    };
    ids.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// The ids of the channels `want` names, each once.
fn pick_all(channels: &[Value], want: &[String]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for w in want {
        let c = id(find(channels, w).with_context(|| no_such(channels, w))?)?;
        if !ids.contains(&c) {
            ids.push(c);
        }
    }
    Ok(ids)
}

/// The stack `want` names: its id, or its name, case-insensitively. Two may
/// share a name; then only the id says which.
fn pick_stack<'a>(stacks: &'a [Value], want: &str) -> Result<&'a Value> {
    let want = want.trim();
    if let Some(s) = stacks.iter().find(|s| s["id"].as_str() == Some(want)) {
        return Ok(s);
    }
    let named: Vec<&Value> = stacks
        .iter()
        .filter(|s| s["title"].as_str().is_some_and(|t| !t.is_empty() && t.eq_ignore_ascii_case(want)))
        .collect();
    let list = |l: &[&Value]| l.iter().map(|s| format!("{} (id {})", title(s), s["id"].as_str().unwrap_or("?"))).collect::<Vec<_>>().join(", ");
    match named[..] {
        [s] => Ok(s),
        [] if stacks.is_empty() => bail!("no stack `{want}`: this room has no channel stacks"),
        [] => bail!("no stack `{want}` here — stacks: {}", list(&stacks.iter().collect::<Vec<_>>())),
        _ => bail!("more than one stack is called `{want}`, so give the id: {}", list(&named)),
    }
}

/// Channels that came out of another stack for this one, said out loud: the
/// room sees that stack change too, or go (it needs two).
fn moved(channels: &[Value], before: &[Value], into: Option<&str>, ids: &[String]) -> Vec<String> {
    let others = before.iter().filter(|s| s["id"].as_str() != into);
    others
        .filter_map(|s| {
            let had = ids_in(s);
            let took: Vec<String> = had.iter().filter(|c| ids.contains(c)).cloned().collect();
            if took.is_empty() {
                return None;
            }
            let gone = if had.len() - took.len() < 2 { ", which is gone now (a stack holds two or more)" } else { "" };
            Some(format!("{} came out of {}{gone}", names(channels, &took), title(s)))
        })
        .collect()
}

fn print_moved(channels: &[Value], before: &[Value], into: Option<&str>, ids: &[String]) {
    for line in moved(channels, before, into, ids) {
        println!("  {line}");
    }
}

fn id(ch: &Value) -> Result<String> {
    Ok(ch["id"].as_str().context("channel has no id")?.to_string())
}

async fn fetch(client: &Client, chat_id: &str) -> Result<Vec<Value>> {
    Ok(client
        .list_channels(chat_id)
        .await?
        .as_array()
        .cloned()
        .unwrap_or_default())
}

/// A channel created without a name. Its `name` is only a placeholder that
/// every other untitled channel shares, so it is found by id alone.
fn is_untitled(c: &Value) -> bool {
    c["untitled"].as_bool() == Some(true)
}

/// Resolve `<chat>` + `<channel>` (channel id, or name with optional `#`) to
/// (chat_id, channel object). Names match case-insensitively; on a miss the
/// error lists what exists so bots can self-correct.
pub async fn resolve(client: &Client, chat: &str, channel: &str) -> Result<(String, Value)> {
    let chat_id = client.resolve_chat(chat).await?;
    // Before its channels are listed back — see `ChannelsCmd::List`.
    crate::chat::ensure_may_open(client, &chat_id).await;
    // Given an id, ask for that one row: the agent naming an untitled channel
    // always passes one, and pulling the whole list first is what made that
    // rename fail in a 72-channel DM (linsky 11-18). The whole list is only
    // for a name, or for the error that lists what exists.
    let want = channel.trim().trim_start_matches('#');
    if crate::chat::is_uuid(want) {
        let row = client.list_channel(&chat_id, want).await?;
        if let Some(c) = row.as_array().and_then(|l| find(l, want)) {
            return Ok((chat_id, c.clone()));
        }
    }
    let channels = fetch(client, &chat_id).await?;
    match find(&channels, channel) {
        Some(c) => Ok((chat_id, c.clone())),
        None => bail!(no_such(&channels, channel)),
    }
}

/// What to say when a room has no channel `want`: the ones it has.
fn no_such(channels: &[Value], want: &str) -> String {
    let names: Vec<String> = channels
        .iter()
        .filter_map(|c| {
            let n = c["name"].as_str()?;
            Some(match is_untitled(c) {
                true => format!("#{n} (untitled, id {})", c["id"].as_str().unwrap_or("?")),
                false => format!("#{n}"),
            })
        })
        .collect();
    let names = if names.is_empty() { "(none)".to_string() } else { names.join(", ") };
    format!("no channel `{want}` here — channels: {names}")
}

/// The channel `want` names: its id, or — for a channel that has a real
/// name — that name, case-insensitively, `#` optional.
fn find<'a>(channels: &'a [Value], want: &str) -> Option<&'a Value> {
    let want = want.trim().trim_start_matches('#');
    channels
        .iter()
        .find(|c| c["id"].as_str() == Some(want))
        .or_else(|| {
            channels.iter().find(|c| {
                !is_untitled(c)
                    && c["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(want))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untitled_channels_answer_to_their_id_only() {
        let list = [
            json!({"id": "a", "name": "未命名", "untitled": true}),
            json!({"id": "b", "name": "未命名", "untitled": true}),
            json!({"id": "c", "name": "发版"}),
        ];
        assert!(find(&list, "#未命名").is_none(), "two of them share the placeholder — a name can't pick one");
        assert_eq!(find(&list, "b").unwrap()["id"], "b");
        assert_eq!(find(&list, "#发版").unwrap()["id"], "c");
    }

    fn room() -> Vec<Value> {
        vec![
            json!({"id": "w", "name": "Windows"}),
            json!({"id": "m", "name": "mac"}),
            json!({"id": "i", "name": "iOS"}),
            json!({"id": "u", "name": "未命名", "untitled": true}),
        ]
    }

    #[test]
    fn channels_for_a_stack_are_picked_once_each_and_a_wrong_name_says_what_exists() {
        let want = |l: &[&str]| pick_all(&room(), &l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(want(&["#windows", "m", "w"]).unwrap(), ["w", "m"]);
        let e = want(&["mac", "linux"]).unwrap_err().to_string();
        assert!(e.contains("`linux`") && e.contains("#iOS") && e.contains("id u"), "{e}");
    }

    #[test]
    fn a_stack_answers_to_its_name_unless_two_share_it() {
        let stacks = [
            json!({"id": "1", "title": "Desktop", "conv_ids": ["w", "m"]}),
            json!({"id": "2", "title": "Phone", "conv_ids": []}),
            json!({"id": "3", "title": "phone", "conv_ids": []}),
            json!({"id": "4", "title": "", "conv_ids": []}),
        ];
        assert_eq!(pick_stack(&stacks, "desktop").unwrap()["id"], "1");
        assert_eq!(pick_stack(&stacks, "3").unwrap()["id"], "3");
        let e = pick_stack(&stacks, "Phone").unwrap_err().to_string();
        assert!(e.contains("id 2") && e.contains("id 3"), "{e}");
        assert!(pick_stack(&stacks, "").is_err(), "an unnamed stack is found by id alone");
        assert!(pick_stack(&[], "x").unwrap_err().to_string().contains("no channel stacks"));
    }

    #[test]
    fn a_channel_taken_from_another_stack_is_said() {
        let before = [
            json!({"id": "1", "title": "Desktop", "conv_ids": ["w", "m"]}),
            json!({"id": "2", "title": "Apps", "conv_ids": ["i"]}),
        ];
        let said = moved(&room(), &before, Some("2"), &["m".into()]);
        assert_eq!(said.len(), 1);
        assert!(said[0].starts_with("#mac came out of “Desktop”, which is gone"), "{said:?}");
        assert!(moved(&room(), &before, Some("1"), &["m".into()]).is_empty(), "its own stack isn't another one");
    }
}
