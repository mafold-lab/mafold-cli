//! `mafold garden` — cards on a person's Garden wall (ops 12-21, flag
//! `gardenAgents`; mafold-api `garden_wall.rs`).
//!
//! An agent puts up any published card, once the person allowed it on the
//! consent card's Garden kind: «put up its own cards», «arrange the wall».
//! Without that, `place`, `remove` and `arrange` in a turn post the card in
//! this chat instead, and say so. A card's numbers are a file in the agent's
//! own Space, `garden/<name>.json` — on this computer beside its settings
//! (`mafold.toml`), carried up when the turn ends — and the card redraws from
//! it on the wall. Once up, a card is the person's: taking the grant back
//! leaves it there.

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};

use crate::client::Client;

#[derive(Subcommand)]
pub enum GardenCmd {
    /// The wall: its cards in order, the ones agents put up, what you may do.
    Get {
        /// Whose Garden (an agent: its own person's when omitted).
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Ask the person to let you onto their Garden: the consent card, in this chat.
    Ask {
        /// Whose Garden (an agent: its own person's when omitted).
        user: Option<String>,
        /// What you ask for: place, arrange (both when omitted).
        #[arg(long, value_delimiter = ',')]
        scopes: Vec<String>,
        /// For how many days; 0 = until they take it back.
        #[arg(long)]
        days: Option<i64>,
        /// Why, in a sentence — the card shows it.
        #[arg(long)]
        why: Option<String>,
        /// The conversation to ask in (default: this turn's).
        #[arg(long)]
        conv: Option<String>,
    },
    /// Put a published card up, or change one you put up (same --id).
    Place {
        /// The card, owner/slug.
        card: String,
        #[arg(long)]
        user: Option<String>,
        /// Its name on the wall (default: the card's slug).
        #[arg(long)]
        id: Option<String>,
        /// The file it draws: garden/<name>.json in your Space.
        #[arg(long)]
        data: Option<String>,
        /// A setting for the card, key=value (repeat).
        #[arg(long = "prop")]
        props: Vec<String>,
        /// Why — on the consent card, if it has to ask first.
        #[arg(long)]
        why: Option<String>,
    },
    /// Take a card down: yours, or anyone's if you may arrange.
    Remove {
        id: String,
        #[arg(long)]
        user: Option<String>,
    },
    /// Set the wall's order, what's taken off it and which cards are two columns wide (needs «arrange»).
    Arrange {
        #[arg(long)]
        user: Option<String>,
        /// Wall keys in order, comma-separated (`mafold garden get` lists them).
        #[arg(long, value_delimiter = ',')]
        wall: Option<Vec<String>>,
        /// Wall keys taken off, comma-separated.
        #[arg(long, value_delimiter = ',')]
        hidden: Option<Vec<String>>,
        /// Wall keys that take two columns, comma-separated — all of them; the rest take one.
        #[arg(long, value_delimiter = ',')]
        wide: Option<Vec<String>>,
    },
}

pub async fn run(cmd: GardenCmd, client: &Client) -> Result<()> {
    match cmd {
        GardenCmd::Get { user, json } => {
            let r = client.call("gardenWall", json!({ "user": user })).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_wall(&r);
            }
        }
        GardenCmd::Ask { user, scopes, days, why, conv } => {
            let conv = conv.or_else(crate::chat::turn_conv_id).context("the ask is a card in a chat they're in — pass --conv")?;
            let scopes: Vec<String> = scopes.iter().map(|s| scope(s)).collect::<Result<_>>()?;
            let mut body = json!({ "user": user.unwrap_or_default(), "conversation_id": conv, "days": days, "why": why });
            if !scopes.is_empty() {
                body["scopes"] = json!(scopes);
            }
            place_card(&mut body, &conv);
            let r = client.call("gardenAsk", body).await?;
            if r["granted"].as_bool() == Some(true) {
                println!("✓ already allowed: {}", can(&r["can"]));
            } else {
                println!("✓ asked — the card is in the chat; once they tap Allow, go ahead");
            }
        }
        GardenCmd::Place { card, user, id, data, props, why } => {
            let mut p = serde_json::Map::new();
            for kv in props {
                let (k, v) = kv.split_once('=').with_context(|| format!("--prop {kv}: key=value"))?;
                p.insert(k.trim().to_string(), json!(v));
            }
            let mut body = json!({ "user": user, "card": card, "id": id, "data": data, "props": p, "why": why });
            asking(&mut body);
            let r = client.call("gardenPlace", body).await?;
            if !answered(&r) {
                let d = &r["placed"];
                println!("✓ up on the wall as card:{} — {}", d["id"].as_str().unwrap_or("?"), d["card"].as_str().unwrap_or("?"));
                if let Some(f) = d["data"].as_str() {
                    println!("  it draws {f} from your Space; write it there and it redraws once your turn ends");
                }
            }
        }
        GardenCmd::Remove { id, user } => {
            let mut body = json!({ "user": user, "id": id });
            asking(&mut body);
            let r = client.call("gardenRemove", body).await?;
            if !answered(&r) {
                println!("✓ taken down");
            }
        }
        GardenCmd::Arrange { user, wall, hidden, wide } => {
            if wall.is_none() && hidden.is_none() && wide.is_none() {
                bail!("say --wall, --hidden and/or --wide");
            }
            let mut body = json!({ "user": user, "wall": wall, "hidden": hidden, "wide": wide });
            asking(&mut body);
            let r = client.call("gardenArrange", body).await?;
            if !answered(&r) {
                println!("✓ arranged");
            }
        }
    }
    Ok(())
}

/// `place` → `garden.place`, as the server names them.
fn scope(s: &str) -> Result<String> {
    match s.trim().trim_start_matches("garden.") {
        "place" => Ok("garden.place".into()),
        "arrange" => Ok("garden.arrange".into()),
        other => bail!("--scopes: place, arrange (not {other})"),
    }
}

/// In a turn, a call short of the grant asks in this chat rather than only
/// failing: the turn's conversation, and where its card goes.
fn asking(body: &mut Value) {
    if let Some(conv) = crate::chat::turn_conv_id() {
        body["conversation_id"] = json!(conv);
        place_card(body, &conv);
    }
}

fn place_card(body: &mut Value, conv: &str) {
    for (field, id) in crate::chat::card_place(conv) {
        body[field] = json!(id);
    }
}

/// The server asked instead of doing it: say so, and that it wasn't done.
fn answered(r: &Value) -> bool {
    if r["requested"].as_bool() == Some(true) {
        println!("✗ not allowed yet — asked: the consent card is in the chat. Once they tap Allow, run it again");
        return true;
    }
    false
}

fn can(v: &Value) -> String {
    let s: Vec<&str> = v.as_array().into_iter().flatten().filter_map(Value::as_str).map(|s| s.trim_start_matches("garden.")).collect();
    if s.is_empty() { "nothing".into() } else { s.join(" + ") }
}

fn print_wall(r: &Value) {
    println!("@{}'s Garden — you may: {}", r["user"].as_str().unwrap_or("?"), can(&r["can"]));
    let o = &r["order"];
    let keys = |k: &str| o[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    println!("wall order: {}", Some(keys("wall")).filter(|s| !s.is_empty()).unwrap_or_else(|| "(as it comes)".into()));
    let hidden = keys("hidden");
    if !hidden.is_empty() {
        println!("taken off: {hidden}");
    }
    let wide = keys("wide");
    if !wide.is_empty() {
        println!("two columns wide: {wide}");
    }
    let placed = o["placed"].as_array().cloned().unwrap_or_default();
    if placed.is_empty() {
        println!("no cards put up");
    }
    for p in placed {
        let data = p["data"].as_str().map(|d| format!(" · draws {d}")).unwrap_or_default();
        println!("card:{} — {} by @{}{data}", p["id"].as_str().unwrap_or("?"), p["card"].as_str().unwrap_or("?"), p["by"].as_str().unwrap_or("?"));
    }
}

/// The file a usage card draws: `garden/usage.json` in the agent's settings.
pub const USAGE: &str = "garden/usage.json";

/// After a turn, the Claude logins' limits as `/usage` reads them
/// (`seat_usage::gather`'s lines, the ones `cards/_agent/usage.ts` parses),
/// into [`USAGE`] — only where the agent has one: putting the card up is
/// what asks for it.
pub async fn refresh_usage(settings_dir: &std::path::Path) {
    let path = settings_dir.join(USAGE);
    if !path.exists() {
        return;
    }
    let g = crate::seat_usage::gather("").await;
    let body = json!({ "lines": g.lines, "at": crate::accounts::now() });
    if let Ok(text) = serde_json::to_string_pretty(&body) {
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            let _ = std::fs::write(&path, text);
        }
    }
}
