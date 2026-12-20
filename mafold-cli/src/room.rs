//! `mafold room` — Room v1 (`.docs/rooms-v1.md`): a global id with a set of
//! state items, reachable from any chat, card or agent. The items, lists,
//! revisions and `--if-rev` are `mafold state`'s; only the id differs, and a
//! message's id works here too (§9 Q5).
//!
//! WHOSE TURN: a turn run for someone outside the owner's circle
//! ([`ReadsFor`]) opens only a room those people could open themselves —
//! one the room's lists name them on by `anyone`, `public`, the turn's own
//! chat, or each of them by name. The lists are shown to the room's creator
//! only, so a room this agent didn't make is closed to such a turn. Making a
//! room opens nothing of anyone's and is always allowed.

use anyhow::{Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};

use crate::chat::{ReadsFor, EXIT_CONFLICT};
use crate::client::Client;

/// The room's own lists (who comes in), comma separated.
const LIST_HELP: &str = "creator, owner, anyone, public (read only), conv:<chat id>, @name — comma separated";

#[derive(Subcommand)]
pub enum RoomCmd {
    /// Make a room; prints its id. Default lists: only you read and write.
    Create {
        /// Who may come in and read: creator, owner, anyone, public, conv:<chat id>, @name.
        #[arg(long, value_delimiter = ',', help = LIST_HELP)]
        read: Option<Vec<String>>,
        /// Who may write (and create items): same words, no `public`.
        #[arg(long, value_delimiter = ',')]
        write: Option<Vec<String>>,
        #[arg(long)]
        title: Option<String>,
        /// As the API returns it.
        #[arg(long)]
        json: bool,
    },
    /// A room's title, creator and revision (its lists if you made it).
    Get {
        room: String,
        #[arg(long)]
        json: bool,
    },
    /// Change a room's lists or title — its creator (or the creator's owner) only.
    Access {
        room: String,
        #[arg(long, value_delimiter = ',', help = LIST_HELP)]
        read: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        write: Option<Vec<String>>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Read or write a room's items — `mafold state`, on a room.
    State {
        #[command(subcommand)]
        cmd: RoomStateCmd,
    },
    /// Print each change to a room as it lands, one JSON line per item
    /// (`{"room_id","key","item","rev"}`), until stopped. Watches again every
    /// five minutes; run it in the background for a referee or a mirror.
    Watch { room: String },
    /// Delete a room and its items — its creator only.
    Delete { room: String },
}

#[derive(Subcommand)]
pub enum RoomStateCmd {
    /// The items you may read: every one, the keys named, or those after a revision.
    Get {
        room: String,
        keys: Vec<String>,
        /// Only items written after this revision (catching up after a gap).
        #[arg(long)]
        since_rev: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Write one item as yourself. On the room's write list you create any
    /// key; on its read list only, keys ending `@<your name>` (a vote).
    Set {
        room: String,
        /// `item:k3f`, `hand@lin`, `table` — lowercase a-z 0-9 / _ . : @ -.
        key: String,
        /// The value as JSON: `'"text"'`, `3`, `'{"t":"a"}'`, `null`.
        value: String,
        /// Who may read it (first write only): all, creator, owner, @name — comma separated.
        #[arg(long, value_delimiter = ',')]
        read: Option<Vec<String>>,
        /// Who may write it (first write only), same words.
        #[arg(long, value_delimiter = ',')]
        write: Option<Vec<String>>,
        /// Only if the item is still at this revision (0: only if there is none yet).
        #[arg(long)]
        if_rev: Option<u64>,
    },
}

/// The id as typed: `#…`, any case.
fn room_id(raw: &str) -> String {
    raw.trim().trim_start_matches('#').to_lowercase()
}

/// May a restricted turn open this room? See the top.
async fn may_open(client: &Client, room: &str, reads: &ReadsFor) -> bool {
    if reads.is_all() {
        return true;
    }
    // A message's id: the rule `mafold state` keeps.
    if let Ok(m) = client.get_message(room).await {
        let conv = m["conversation_id"].as_str().unwrap_or_default();
        return crate::chat::may_open_conv(client, conv, reads).await;
    }
    let Ok(r) = client.call("getRoom", json!({ "room_id": room })).await else { return false };
    let read: Vec<String> = r["read"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect();
    let here = crate::chat::turn_conv_id().map(|c| format!("conv:{}", c.to_lowercase()));
    if read.iter().any(|w| w == "anyone" || w == "public" || Some(w) == here.as_ref()) {
        return true;
    }
    reads.all_named(read.iter().filter_map(|w| w.strip_prefix('@')))
}

fn refuse(reads: &ReadsFor, room: &str) -> ! {
    crate::chat::refuse_for(reads, &format!("room {room}"))
}

fn print_room(r: &Value) {
    println!("room {} · {}", r["room_id"].as_str().unwrap_or("?"), r["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("(untitled)"));
    println!("  creator @{} · rev {}", r["creator"].as_str().unwrap_or("?"), r["rev"].as_u64().unwrap_or(0));
    for list in ["read", "write"] {
        if let Some(l) = r[list].as_array() {
            let words: Vec<&str> = l.iter().filter_map(Value::as_str).collect();
            println!("  {list}: {}", words.join(", "));
        }
    }
}

fn json_arg(value: &str) -> Result<Value> {
    serde_json::from_str(value).with_context(|| format!("the value must be JSON — text is written '\"{value}\"'"))
}

pub async fn run(cmd: RoomCmd, client: &Client) -> Result<()> {
    let reads = ReadsFor::from_env();
    match cmd {
        RoomCmd::Create { read, write, title, json } => {
            let mut body = json!({});
            if let Some(read) = read {
                body["read"] = json!(read);
            }
            if let Some(write) = write {
                body["write"] = json!(write);
            }
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            let r = client.call("createRoom", body).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("✓ room {}", r["room_id"].as_str().unwrap_or("?"));
            }
        }
        RoomCmd::Get { room, json } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            let r = client.call("getRoom", json!({ "room_id": room })).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_room(&r);
            }
        }
        RoomCmd::Access { room, read, write, title, json } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            let mut body = json!({ "room_id": room });
            if let Some(read) = read {
                body["read"] = json!(read);
            }
            if let Some(write) = write {
                body["write"] = json!(write);
            }
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            let r = client.call("setRoomAccess", body).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_room(&r);
            }
        }
        RoomCmd::State { cmd: RoomStateCmd::Get { room, keys, since_rev, json } } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            let mut body = json!({ "room_id": room });
            if !keys.is_empty() {
                body["keys"] = json!(keys);
            }
            if let Some(rev) = since_rev {
                body["since_rev"] = json!(rev);
            }
            let r = client.call("getRoomState", body).await?;
            let items = r["items"].as_object().cloned().unwrap_or_default();
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else if items.is_empty() {
                println!("(rev {} · no items you may read)", r["rev"].as_u64().unwrap_or(0));
            } else {
                println!("rev {}", r["rev"].as_u64().unwrap_or(0));
                print!("{}", crate::chat::state_lines(&items));
            }
        }
        RoomCmd::State { cmd: RoomStateCmd::Set { room, key, value, read, write, if_rev } } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            let v = json_arg(&value)?;
            let mut body = json!({ "room_id": room, "key": key, "v": v });
            if let Some(read) = read {
                body["read"] = json!(read);
            }
            if let Some(write) = write {
                body["write"] = json!(write);
            }
            if let Some(rev) = if_rev {
                body["if_rev"] = json!(rev);
            }
            let r = client.call("setRoomState", body).await?;
            let item = &r["item"];
            if r["applied"].as_bool() == Some(false) {
                println!(
                    "✗ not applied — {key} is at rev {} now: {}",
                    item["rev"].as_u64().unwrap_or(0),
                    serde_json::to_string(&item["v"]).unwrap_or_default()
                );
                std::process::exit(EXIT_CONFLICT);
            }
            println!("✓ {key} = {} · rev {}", serde_json::to_string(&item["v"]).unwrap_or_default(), item["rev"].as_u64().unwrap_or(0));
        }
        RoomCmd::Watch { room } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            watch(client, &room).await?;
        }
        RoomCmd::Delete { room } => {
            let room = room_id(&room);
            if !may_open(client, &room, &reads).await {
                refuse(&reads, &room);
            }
            client.call("deleteRoom", json!({ "room_id": room })).await?;
            println!("✓ room {room} deleted");
        }
    }
    Ok(())
}

/// A watch lasts ten minutes on the server (§5); renew at half that.
const REWATCH: std::time::Duration = std::time::Duration::from_secs(300);
/// The server pings every 25 s; this much silence is a dead socket.
const IDLE: std::time::Duration = std::time::Duration::from_secs(70);

/// The room's change, if `frame` is one: `events.roomState` for `room`.
fn room_change(frame: &str, room: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(frame).ok()?;
    if v["method"].as_str() != Some("events.roomState") {
        return None;
    }
    let p = v.get("params")?;
    p["room_id"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(room)).then(|| p.clone())
}

/// `mafold room watch`: socket first, then the watch, then the items since
/// the last revision seen — so nothing written between a drop and the next
/// watch is missed (§5: live only, no backlog).
async fn watch(client: &Client, room: &str) -> Result<()> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    let mut seen: Option<u64> = None;
    loop {
        let mut ws = match client.ws_connect().await {
            Ok((ws, _)) => ws,
            Err(e) => {
                eprintln!("ws connect failed ({e}) — retrying in 3s");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                continue;
            }
        };
        client.call("watchRoom", json!({ "room_id": room })).await?;
        // Catch up: everything on a first start, what changed since on a reconnect.
        let mut body = json!({ "room_id": room });
        if let Some(rev) = seen {
            body["since_rev"] = json!(rev);
        }
        let r = client.call("getRoomState", body).await?;
        let rev = r["rev"].as_u64().unwrap_or(0);
        let mut items: Vec<(String, Value)> = r["items"].as_object().cloned().unwrap_or_default().into_iter().collect();
        items.sort_by_key(|(_, it)| it["rev"].as_u64().unwrap_or(0));
        for (key, item) in items {
            println!("{}", json!({ "room_id": room, "key": key, "item": item, "rev": rev }));
        }
        seen = Some(rev);
        let mut renew = tokio::time::interval(REWATCH);
        renew.tick().await;
        loop {
            tokio::select! {
                _ = renew.tick() => {
                    if let Err(e) = client.call("watchRoom", json!({ "room_id": room })).await {
                        eprintln!("watchRoom failed ({e}) — reconnecting");
                        break;
                    }
                }
                frame = tokio::time::timeout(IDLE, ws.next()) => match frame {
                    Ok(Some(Ok(WsMsg::Text(t)))) => {
                        let Some(p) = room_change(&t, room) else { continue };
                        if p["deleted"].as_bool() == Some(true) {
                            println!("{p}");
                            anyhow::bail!("room {room} was deleted");
                        }
                        if p["key"].is_null() {
                            println!("{p}");
                            anyhow::bail!("room {room} no longer admits you");
                        }
                        seen = seen.max(p["rev"].as_u64());
                        println!("{p}");
                    }
                    Ok(Some(Ok(WsMsg::Ping(b)))) => {
                        let _ = ws.send(WsMsg::Pong(b)).await;
                    }
                    Ok(Some(Ok(WsMsg::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => break,
                    Ok(Some(Ok(_))) => {}
                },
            }
        }
        eprintln!("ws dropped or went silent — reconnecting in 2s");
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_rooms_changes_are_printed() {
        let f = r#"{"method":"events.roomState","params":{"room_id":"AB-1","key":"hand@lin","item":{"v":1},"rev":3}}"#;
        assert_eq!(room_change(f, "ab-1").unwrap()["key"], "hand@lin");
        assert!(room_change(f, "ab-2").is_none());
        assert!(room_change(r#"{"method":"events.cardState","params":{"room_id":"ab-1"}}"#, "ab-1").is_none());
        assert!(room_change("not json", "ab-1").is_none());
    }

    #[test]
    fn an_id_is_taken_as_typed() {
        assert_eq!(room_id(" #1F0C-AB "), "1f0c-ab");
    }
}
