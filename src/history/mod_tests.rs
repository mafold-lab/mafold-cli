use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::codex::tests::{agent, complete, meta, stamped, started, user, uuid, Dir};
use super::*;

const CHAT: &str = "72355ef4-c43f-44ba-a0d5-b2c061026cd6";

/// The server as this module meets it: the card's state, the channels it was
/// given, and everything asked of it.
#[derive(Default)]
struct Server {
    calls: Vec<(String, Value)>,
    state: serde_json::Map<String, Value>,
    channels: Vec<String>,
    /// Chats an undo leaves, because someone spoke in them.
    in_use: Vec<String>,
    /// Hang up on this many `importChat`s first.
    drops: usize,
}
type Api = Arc<Mutex<Server>>;

impl Server {
    fn answer(&mut self, method: &str, body: Value) -> Option<Value> {
        self.calls.push((method.into(), body.clone()));
        let ok = |v: Value| Some(json!({ "ok": true, "result": v }));
        match method {
            "sendMessage" => ok(json!({ "id": format!("card-{}", self.sent("sendMessage").len()) })),
            "getCardState" => ok(json!({ "state": self.state })),
            "setCardState" => {
                self.state.insert(body["key"].as_str().unwrap().into(), json!({ "v": body["v"], "by": "bot" }));
                ok(json!({ "applied": true }))
            }
            "importedChats" => ok(json!([])),
            "uploadFile" => Some(json!({ "id": format!("file-{}", self.calls.len()) })),
            "importChat" => {
                if self.drops > 0 {
                    self.drops -= 1;
                    return None;
                }
                let id = body["id"].as_str().unwrap().to_string();
                if !self.channels.contains(&id) {
                    self.channels.push(id.clone());
                }
                ok(json!({ "chat_id": CHAT, "channel_id": format!("ch-{}", &id[..1]), "added": 1 }))
            }
            "undoImport" => {
                let want = self.state[&format!("{SCOPE}.want@ada")]["v"]["drop"].clone();
                let (kept, gone): (Vec<String>, Vec<String>) =
                    serde_json::from_value::<Vec<String>>(want).unwrap().into_iter().filter(|i| self.channels.contains(i)).partition(|i| self.in_use.contains(i));
                self.channels.retain(|c| !gone.contains(c));
                ok(json!({ "gone": gone, "kept": kept }))
            }
            _ => ok(json!({})),
        }
    }
    fn pick(&mut self, ids: &[char], drop: &[char]) {
        let u = |l: &[char]| l.iter().map(|c| uuid(*c)).collect::<Vec<_>>();
        self.state.insert(format!("{SCOPE}.want@ada"), json!({ "v": { "ids": u(ids), "drop": u(drop) }, "by": "ada" }));
    }
    fn got(&self) -> Value {
        self.state[&format!("{SCOPE}.got")]["v"].clone()
    }
    fn sent(&self, method: &str) -> Vec<&Value> {
        self.calls.iter().filter(|(m, _)| m == method).map(|(_, b)| b).collect()
    }
}

async fn api() -> (Client, Api) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api: Api = Default::default();
    let server = api.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 65536];
            let (path, body) = loop {
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break (String::new(), vec![]);
                }
                bytes.extend_from_slice(&chunk[..n]);
                let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
                if bytes.len() >= end + 4 + len {
                    let path = String::from_utf8_lossy(&bytes[..end]).split_whitespace().nth(1).unwrap_or("").to_string();
                    break (path, bytes[end + 4..end + 4 + len].to_vec());
                }
            };
            let method = path.trim_start_matches("/api/").to_string();
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let Some(v) = server.lock().unwrap().answer(&method, body) else { continue };
            let v = v.to_string();
            let _ = sock
                .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{v}", v.len()).as_bytes())
                .await;
        }
    });
    (Client::new(base, "mb_test".into()), api)
}

fn two_chats(name: &str) -> Dir {
    let d = Dir::new(name);
    for (c, said) in [('a', "Fix the coupon"), ('b', "Slow homepage")] {
        d.chat(c, &stamped(vec![meta(json!("cli")), started(), user(said), agent("On it."), agent("Done."), complete(5), started(), user("thanks"), agent("Sure."), complete(5)]));
    }
    d
}

type Moved = Arc<Mutex<Vec<(String, String)>>>;
fn mover(m: &Moved) -> impl Fn(String, String) + Send + Sync {
    let m = m.clone();
    move |a, b| m.lock().unwrap().push((a, b))
}

#[tokio::test]
async fn nothing_but_titles_leaves_before_the_owner_picks() {
    let d = two_chats("offer");
    let (client, api) = api().await;
    assert!(offer_from(d.0.clone(), &client, "ada:offer", "Ada", CHAT, "Hi").await.unwrap());
    run(&d.0, &client, "ada:offer", "Ada", &mover(&Default::default())).await.unwrap();
    let s = api.lock().unwrap();
    assert!(s.sent("importChat").is_empty() && s.sent("uploadFile").is_empty());
    let text = s.sent("sendMessage")[0]["text"].as_str().unwrap();
    assert!(text.starts_with("Hi\n\n{% mafold/history from=\"Codex\" computer=\""), "{text}");
    for w in s.sent("setCardState") {
        assert_eq!(w["read"], json!(["@ada"]), "the owner's to read, nobody else's");
    }
    let all = s.calls.iter().map(|(_, b)| b.to_string()).collect::<String>();
    assert!(all.contains("Fix the coupon") && !all.contains("On it."));
}

#[tokio::test]
async fn a_pick_comes_over_once_and_an_undo_takes_it_back() {
    let d = two_chats("pick");
    let (client, api) = api().await;
    let moved: Moved = Default::default();
    let bot = "ada:pick";
    offer_from(d.0.clone(), &client, bot, "ada", CHAT, "Hi").await.unwrap();
    api.lock().unwrap().pick(&['b', 'a'], &[]);
    run(&d.0, &client, bot, "ada", &mover(&moved)).await.unwrap();
    {
        let s = api.lock().unwrap();
        let sent = s.sent("importChat");
        assert_eq!(sent.iter().map(|b| b["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Slow homepage", "Fix the coupon"], "in the order picked");
        assert_eq!((sent[0]["project"].as_str(), sent[0]["card"].as_str()), (Some("bike-shop"), Some("card-1")));
        let lines: Vec<_> = sent[0]["messages"].as_array().unwrap().iter().map(|m| (m["id"].as_str().unwrap(), m["by"].as_str().unwrap())).collect();
        assert_eq!(lines, [("0:u", "me"), ("0:a", "agent"), ("1:u", "me"), ("1:a", "agent")]);
        assert_eq!(s.got()["done"], json!({ uuid('a'): "ch-a", uuid('b'): "ch-b" }));
        assert_eq!(s.got()["now"], Value::Null);
    }
    // Woken again, by a reconnect: nothing to do.
    run(&d.0, &client, bot, "ada", &mover(&moved)).await.unwrap();
    assert_eq!(api.lock().unwrap().sent("importChat").len(), 2);
    assert!(note(bot, Some("ch-a")).unwrap().contains(&uuid('a')), "the agent is told where the original is");
    assert_eq!(note(bot, Some("another")), None);
    // Taken back, one of them in use by now.
    {
        let mut s = api.lock().unwrap();
        s.in_use = vec![uuid('b')];
        s.pick(&['b', 'a'], &['b', 'a']);
    }
    run(&d.0, &client, bot, "ada", &mover(&moved)).await.unwrap();
    {
        let s = api.lock().unwrap();
        assert_eq!((s.got()["done"].clone(), s.got()["kept"].clone()), (json!({ uuid('b'): "ch-b" }), json!([uuid('b')])));
        assert_eq!(s.sent("undoImport").len(), 1);
    }
    // And picked again.
    api.lock().unwrap().pick(&['b', 'a'], &[]);
    run(&d.0, &client, bot, "ada", &mover(&moved)).await.unwrap();
    assert_eq!(api.lock().unwrap().channels.len(), 2);
}

#[tokio::test]
async fn a_new_card_takes_over_from_the_last() {
    let d = two_chats("again");
    let (client, api) = api().await;
    for _ in 0..2 {
        assert!(offer_from(d.0.clone(), &client, "ada:again", "Ada", CHAT, "Hi").await.unwrap());
    }
    assert_eq!(load("ada:again").card, "card-2");
    let s = api.lock().unwrap();
    let moved: Vec<_> = s.sent("setCardState").into_iter().filter(|w| w["v"]["moved"] == true).map(|w| w["message_id"].as_str().unwrap()).collect();
    assert_eq!(moved, ["card-1"], "the first one says the list is further down");
}

#[tokio::test]
async fn a_dropped_line_is_asked_again_and_a_missing_chat_says_so() {
    let d = two_chats("drop");
    let (client, api) = api().await;
    offer_from(d.0.clone(), &client, "ada:drop", "ada", CHAT, "Hi").await.unwrap();
    {
        let mut s = api.lock().unwrap();
        s.drops = 1;
        s.pick(&['z', 'a'], &[]);
    }
    run(&d.0, &client, "ada:drop", "ada", &mover(&Default::default())).await.unwrap();
    let s = api.lock().unwrap();
    assert_eq!(s.got()["failed"], json!({ uuid('z'): "gone" }));
    assert_eq!(s.got()["done"], json!({ uuid('a'): "ch-a" }));
}

#[tokio::test]
async fn work_goes_on_in_the_folder_when_it_is_still_there() {
    let d = Dir::new("folder");
    let cwd = d.0.to_string_lossy().into_owned();
    d.chat('a', &stamped(vec![("session_meta", json!({ "cwd": cwd, "source": "cli" })), started(), user("hi"), agent("yo"), complete(1)]));
    let (client, api) = api().await;
    offer_from(d.0.clone(), &client, "ada:folder", "ada", CHAT, "Hi").await.unwrap();
    api.lock().unwrap().pick(&['a'], &[]);
    let moved: Moved = Default::default();
    run(&d.0, &client, "ada:folder", "ada", &mover(&moved)).await.unwrap();
    assert_eq!(*moved.lock().unwrap(), [(format!("{CHAT}#ch-a"), cwd)]);
}

#[test]
fn only_the_owners_pick_on_our_card_wakes_us() {
    save("ada:mine", &Record { card: "card-1".into(), ..Default::default() });
    let ev = |m: &str, k: &str| json!({ "message_id": m, "key": k });
    assert!(is_pick("ada:mine", &ev("card-1", "mafold/history/0.want@ada")));
    assert!(!is_pick("ada:mine", &ev("card-1", "mafold/history/0.got")), "our own writes");
    assert!(!is_pick("ada:mine", &ev("card-2", "mafold/history/0.want@ada")));
}

#[test]
fn a_long_list_gives_up_its_oldest_to_fit_the_card() {
    let row = |i: usize| json!({ "id": format!("{i:036}"), "t": "修".repeat(60), "p": "自行车店", "at": i });
    let there: serde_json::Map<String, Value> =
        (0..200).map(|i| (format!("{i:036}"), json!({ "agent": "ann:emma", "name": "Emma", "chat": "c".repeat(36), "channel": "h".repeat(36) }))).collect();
    let list = fit((0..200).map(row).collect(), Value::Object(there));
    assert!(list.to_string().len() <= 60_000);
    let left = list["chats"].as_array().unwrap();
    assert!(left.len() > 100 && left[0]["at"] == 0, "the newest stay");
    assert_eq!(list["there"].as_object().unwrap().len(), left.len());
    assert_eq!(fit(vec![row(1)], json!({}))["chats"].as_array().unwrap().len(), 1);
}
