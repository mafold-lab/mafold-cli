//! `mafold apps grant-request` end to end — the real binary against a stub
//! api — for where the card it asks for goes. 12-08: camellia had a turn going
//! in each of two channels of linsky's DM; the request named no place, the
//! server took its newest open reply, and the card landed in the other
//! channel. The request now names the turn's own reply (`draft`), and the
//! server puts the card beside it: its channel, its thread, or `#all`. The
//! turn's channel rides along for a server that doesn't know `draft` yet.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

const CONV: &str = "conv-dm";

/// A stub api on a free port that answers every request as an asked-for card,
/// and keeps the body of each `requestBuilderGrant` it got.
fn stub() -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { continue };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Headers, then exactly Content-Length bytes of body.
            let request = loop {
                match sock.read(&mut chunk) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                let Some(end) = text.find("\r\n\r\n") else { continue };
                let want: usize = text[..end]
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                    .unwrap_or(0);
                if buf.len() < end + 4 + want {
                    continue;
                }
                let path = text.lines().next().and_then(|l| l.split(' ').nth(1)).unwrap_or_default().to_string();
                break Some((path, String::from_utf8_lossy(&buf[end + 4..end + 4 + want]).into_owned()));
            };
            let Some((path, body)) = request else { continue };
            if path.ends_with("/requestBuilderGrant") {
                log.lock().unwrap().push(serde_json::from_str(&body).unwrap_or(Value::Null));
            }
            let reply = r#"{"ok":true,"result":{"granted":false,"requested":true,"message_id":"card"}}"#;
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    (base, seen)
}

/// `mafold apps grant-request linsky` with `env` set (a turn's), and `args`;
/// `moved_to`: a steer moved the turn's reply into that draft.
fn ask(base: &str, env: &[(&str, &str)], args: &[&str], moved_to: Option<&str>) -> Output {
    static N: AtomicUsize = AtomicUsize::new(0);
    let home = std::env::temp_dir().join(format!(
        "mafold-grant-request-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&home).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mafold"));
    cmd.env("HOME", &home)
        .env("USERPROFILE", &home)
        // Where a steer's pointer to the reply's new draft is looked for
        // (`std::env::temp_dir`, on every OS).
        .env("TMPDIR", &home)
        .env("TMP", &home)
        .env("TEMP", &home)
        .env("MAFOLD_BASE", base)
        .env("MAFOLD_BOT_TOKEN", "t")
        .env_remove("MAFOLD_ACCOUNT")
        .env_remove("MAFOLD_CONV")
        .env_remove("MAFOLD_TURN")
        .env_remove("MAFOLD_DRAFT")
        .env_remove("MAFOLD_FORUM_CHANNEL")
        .args(["apps", "grant-request", "linsky"])
        .args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    if let Some(to) = moved_to {
        let draft = env.iter().find(|(k, _)| *k == "MAFOLD_DRAFT").map(|(_, v)| *v).unwrap();
        std::fs::write(home.join(format!("mafold-draft-{draft}.txt")), to).unwrap();
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_dir_all(&home);
    out
}

/// The one body the stub got, after a run that must have succeeded.
fn body(out: &Output, seen: &Arc<Mutex<Vec<Value>>>) -> Value {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    seen.pop().unwrap()
}

/// In a turn, the request names the turn's own reply — in a channel or on
/// `#all` alike — and the turn's channel when it has one.
#[test]
fn a_turn_names_its_own_reply() {
    let (base, seen) = stub();
    let out = ask(&base, &[("MAFOLD_CONV", CONV), ("MAFOLD_DRAFT", "d1"), ("MAFOLD_FORUM_CHANNEL", "ch-remember")], &[], None);
    let b = body(&out, &seen);
    assert_eq!(b["conversation_id"], CONV);
    assert_eq!(b["draft"], "d1", "{b}");
    assert_eq!(b["channel_id"], "ch-remember", "{b}");

    let out = ask(&base, &[("MAFOLD_CONV", CONV), ("MAFOLD_DRAFT", "d2")], &[], None);
    let b = body(&out, &seen);
    assert_eq!(b["draft"], "d2", "#all is named the same way");
    assert!(b.get("channel_id").is_none(), "{b}");
}

/// A steer moved the reply into a fresh draft: the request names that one.
#[test]
fn a_steered_turn_names_where_its_reply_is_now() {
    let (base, seen) = stub();
    let out = ask(&base, &[("MAFOLD_CONV", CONV), ("MAFOLD_DRAFT", "d1")], &[], Some("d9"));
    assert_eq!(body(&out, &seen)["draft"], "d9");
}

/// An update turn whose bubble is still held has no reply to name yet: the
/// turn's channel, as before.
#[test]
fn a_held_reply_falls_back_to_the_turns_channel() {
    let (base, seen) = stub();
    let out = ask(&base, &[("MAFOLD_CONV", CONV), ("MAFOLD_DRAFT", "held-1"), ("MAFOLD_FORUM_CHANNEL", "ch-remember")], &[], None);
    let b = body(&out, &seen);
    assert_eq!(b["channel_id"], "ch-remember", "{b}");
    assert!(b.get("draft").is_none(), "{b}");
}

/// Asked in another chat (`--conv`), the turn's reply and channel are no
/// place for the card: nothing is named, and the server decides there.
#[test]
fn another_chat_gets_no_place_from_this_turn() {
    let (base, seen) = stub();
    let out = ask(
        &base,
        &[("MAFOLD_CONV", CONV), ("MAFOLD_DRAFT", "d1"), ("MAFOLD_FORUM_CHANNEL", "ch-remember")],
        &["--conv", "conv-group"],
        None,
    );
    let b = body(&out, &seen);
    assert_eq!(b["conversation_id"], "conv-group");
    assert!(b.get("draft").is_none() && b.get("channel_id").is_none(), "{b}");
}
