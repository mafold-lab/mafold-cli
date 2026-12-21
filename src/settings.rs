//! An agent's settings as files on its computer (ops 12-09 「customize 要彻底删掉
//! 然后用space里面的 比如mafold.toml这样的配置文件 作为truth of source」, then
//! «Agent decides»; flag `spaceConfig`).
//!
//! The settings live in the agent's own Space (mafold-api `space_config.rs`):
//! `mafold.toml` — its model, effort, working directory, who may use it and
//! what holds in one chat —, `prompt.md`, its system prompt, and
//! `people/<person id>/mafold.toml`, what one person picked for themselves.
//! The server reads a file as it lands: one it takes is the agent's settings
//! from then on, whoever asked for the change; one it can't take is refused
//! with the reason.
//!
//! With the flag on, the daemon keeps them at `~/.mafold/drives/settings/<agent>/`,
//! both ways around each turn, the way a group's Space is kept (`crate::team`;
//! `drive::memory`, settings scope): what the agent changed goes up when its
//! turn ends. A save the server refuses stays here as the agent left it, and
//! the reason is said at the top of its next turn, once.

use crate::client::Client;
use crate::drive::memory::MemorySync;
use crate::drive::{DriveApi, SettingsRemote};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The flag (mafold-types `flags.rs`), evaluated for this bot — its owner's
/// allowlist entry covers it.
pub const FLAG: &str = "spaceConfig";

/// The agent's own settings, at the root of its Space.
pub const TOML: &str = "mafold.toml";
/// Its system prompt, beside it.
pub const PROMPT: &str = "prompt.md";

/// How long an agent whose settings the server doesn't hand out (the flag
/// off for its owner, a server from before) is left alone before asking again.
const RECHECK: Duration = Duration::from_secs(600);

pub fn on() -> bool {
    crate::flags::enabled(FLAG)
}

/// `mafold.toml`, `prompt.md`, `people/<person id>/mafold.toml`, or
/// `garden/<name>.json` (what a card it put on someone's Garden draws,
/// `crate::garden`) — the server's rule (mafold-api `drive/config.rs`), so
/// nothing else is offered.
pub fn is_settings_path(path: &str) -> bool {
    if path == TOML || path == PROMPT {
        return true;
    }
    if let Some(name) = path.strip_prefix("garden/").and_then(|r| r.strip_suffix(".json")) {
        return !name.is_empty()
            && name.len() <= 64
            && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    }
    let Some((id, file)) = path.strip_prefix("people/").and_then(|r| r.split_once('/')) else { return false };
    file == TOML && uuid::Uuid::parse_str(id).is_ok()
}

/// Where an agent's settings are kept on this computer: a folder named by its
/// handle, made a name every computer can hold (`:` isn't one on Windows).
pub fn dir(agent: &str) -> PathBuf {
    let name: String = agent
        .to_lowercase()
        .chars()
        .map(|c| if matches!(c, ':' | '/' | '\\' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect();
    crate::drive::drives_dir().join("settings").join(name.trim())
}

struct Syncs {
    open: HashMap<String, Arc<MemorySync>>,
    closed: HashMap<String, Instant>,
    /// What the server last said no to, per agent, for its next turn.
    refused: HashMap<String, Vec<String>>,
}

fn syncs() -> &'static Mutex<Syncs> {
    static S: OnceLock<Mutex<Syncs>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Syncs { open: HashMap::new(), closed: HashMap::new(), refused: HashMap::new() }))
}

/// Bring `agent`'s settings on this computer up to date, both ways: where
/// they are, or `None` when the flag is off for it or the server doesn't
/// hand them out — then nothing is made on disk.
pub async fn sync(client: &Client, agent: &str) -> Option<PathBuf> {
    if !on() {
        return None;
    }
    let client = client.clone();
    sync_in(move || Arc::new(SettingsRemote(client)) as Arc<dyn DriveApi>, agent, &dir(agent)).await
}

/// [`sync`] with the server and the folder given — what the tests drive.
pub(crate) async fn sync_in(api: impl FnOnce() -> Arc<dyn DriveApi>, agent: &str, dir: &Path) -> Option<PathBuf> {
    let key = agent.to_lowercase();
    let known = {
        let s = syncs().lock().unwrap_or_else(|e| e.into_inner());
        if s.closed.get(&key).is_some_and(|at| at.elapsed() < RECHECK) {
            return None;
        }
        s.open.get(&key).cloned()
    };
    let sync = match known {
        Some(s) => s,
        None => {
            let api = api();
            if let Err(e) = api.list(None).await {
                println!("  (settings: not kept on this computer — {})", crate::logfile::one_line(&format!("{e:#}")));
                syncs().lock().unwrap_or_else(|e| e.into_inner()).closed.insert(key, Instant::now());
                return None;
            }
            if std::fs::create_dir_all(dir).is_err() {
                return None;
            }
            let s = Arc::new(MemorySync::open_settings(api, dir));
            syncs().lock().unwrap_or_else(|e| e.into_inner()).open.insert(key.clone(), s.clone());
            s
        }
    };
    match sync.sync_settings(dir).await {
        Ok(r) => {
            if !r.refused.is_empty() {
                let mut s = syncs().lock().unwrap_or_else(|e| e.into_inner());
                let pending = s.refused.entry(key).or_default();
                for why in r.refused {
                    if !pending.contains(&why) {
                        pending.push(why);
                    }
                }
            }
            Some(dir.to_path_buf())
        }
        Err(e) => {
            // Shut since (the flag), or the network: forget it until RECHECK.
            eprintln!("settings: sync failed ({})", crate::logfile::one_line(&format!("{e:#}")));
            let mut s = syncs().lock().unwrap_or_else(|e| e.into_inner());
            s.open.remove(&key);
            s.closed.insert(key, Instant::now());
            None
        }
    }
}

/// Said at the top of every turn whose agent's settings are on this
/// computer — with what the server last refused, once.
pub fn note(agent: &str, dir: &Path) -> String {
    let refused = syncs().lock().unwrap_or_else(|e| e.into_inner()).refused.remove(&agent.to_lowercase()).unwrap_or_default();
    note_text(dir, &refused)
}

pub(crate) fn note_text(dir: &Path, refused: &[String]) -> String {
    let mut s = format!(
        "[YOUR SETTINGS are files on this computer, in {}: mafold.toml — your model, effort, working \
directory (`cwd`), who may use you ([access] allow / deny) and settings for one chat ([chat.\"…\"] \
with that chat's `id`); prompt.md — your system prompt; people/<id>/mafold.toml — what one person \
picked for themselves (its first line names them). Editing a file IS changing that setting: it is \
saved when this turn ends and you run on it from then on. Whoever asks, the call is yours. A save the \
server can't take stays here as you left it, and the reason comes back at the start of your next turn.]",
        crate::commands::strip_extended_prefix(&dir.to_string_lossy())
    );
    if !refused.is_empty() {
        s.push_str(&format!(
            "\n[Your last settings save wasn't taken — {}. The file here still says what you wrote: fix it, \
or put back what was there.]",
            refused.join("; ")
        ));
    }
    s
}

/// Where someone changes one of this agent's settings, in a hint a reply
/// carries: `key` in its mafold.toml. There is no other place (ops 12-09
/// 「customize 要彻底删掉」).
pub fn where_set(key: &str) -> String {
    format!("`{key}` in this agent's mafold.toml, in its Space")
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};
    use async_trait::async_trait;
    use mafold_core::mafold_types::drive::{self as wire, DriveEntry, DriveListing, DriveOrigin, DriveQuota};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn sha(b: &[u8]) -> String {
        Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
    }

    /// The api's settings door as the contract has it: a whole listing of
    /// settings files every time, and a save it reads — `model = "gpt-9"`
    /// isn't one this runner offers.
    #[derive(Default)]
    struct Server {
        s: Mutex<State>,
    }
    #[derive(Default)]
    struct State {
        shut: bool,
        rev: i64,
        files: BTreeMap<String, (i64, Vec<u8>)>,
        blobs: BTreeMap<String, Vec<u8>>,
        lists: usize,
    }
    impl Server {
        fn put(&self, path: &str, body: &str) {
            let mut s = self.s.lock().unwrap();
            s.rev += 1;
            let r = s.rev;
            s.files.insert(path.into(), (r, body.as_bytes().to_vec()));
        }
        fn text(&self, path: &str) -> Option<String> {
            self.s.lock().unwrap().files.get(path).map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        }
    }
    fn api_error(description: &str) -> anyhow::Error {
        let env = serde_json::json!({ "ok": false, "error_code": 400, "description": description }).to_string();
        anyhow::Error::new(mafold_core::RpcError::Api(env)).context("commitDrive failed")
    }
    #[async_trait]
    impl DriveApi for Server {
        async fn list(&self, _since: Option<i64>) -> Result<DriveListing> {
            let mut s = self.s.lock().unwrap();
            s.lists += 1;
            anyhow::ensure!(!s.shut, "not_enabled: settings files aren't on for this agent");
            Ok(DriveListing {
                account: "ada:bot".into(),
                id: "0123456789ab".into(),
                memory_mounted: false,
                memory_sync: false,
                rev: s.rev,
                entries: s
                    .files
                    .iter()
                    .map(|(p, (r, b))| DriveEntry {
                        path: p.clone(),
                        rev: *r,
                        sha: Some(sha(b)),
                        size: b.len() as u64,
                        mime: None,
                        origin: DriveOrigin::Owner,
                        author: "mafold".into(),
                        updated_at: 0,
                    })
                    .collect(),
                removed: vec![],
                reset: true,
                quota: DriveQuota { bytes: 0, max_bytes: 0, files: 0, max_files: 0, owner_bytes: 0, max_owner_bytes: 0 },
            })
        }
        async fn get(&self, path: &str) -> Result<Vec<u8>> {
            self.s.lock().unwrap().files.get(path).map(|(_, b)| b.clone()).context("missing")
        }
        async fn have(&self, shas: &[String]) -> Result<Vec<String>> {
            let s = self.s.lock().unwrap();
            Ok(shas.iter().filter(|h| s.blobs.contains_key(*h)).cloned().collect())
        }
        async fn upload(&self, bytes: &[u8]) -> Result<String> {
            let h = sha(bytes);
            self.s.lock().unwrap().blobs.insert(h.clone(), bytes.to_vec());
            Ok(h)
        }
        async fn commit(&self, changes: Vec<wire::DriveChange>) -> Result<wire::DriveCommitResult> {
            let mut s = self.s.lock().unwrap();
            assert_eq!(changes.len(), 1, "one settings file a commit");
            let c = &changes[0];
            assert!(is_settings_path(&c.path), "{} offered", c.path);
            if let Some(h) = &c.sha {
                let body = String::from_utf8_lossy(s.blobs.get(h).context("upload first")?).into_owned();
                if body.contains("gpt-9") {
                    return Err(api_error(&format!("{}: model \"gpt-9\" isn't one this agent's runner offers (it offers claude-opus-5-5, claude-sonnet-5-5)", c.path)));
                }
            } else if c.path == TOML {
                return Err(api_error("mafold.toml: it can't be deleted — empty a section instead"));
            }
            if s.files.get(&c.path).map(|(r, _)| *r) != c.expected_rev {
                return Ok(wire::DriveCommitResult { applied: false, rev: s.rev, entries: vec![], conflicts: vec![] });
            }
            s.rev += 1;
            let r = s.rev;
            match &c.sha {
                Some(h) => {
                    let b = s.blobs.get(h).cloned().unwrap();
                    s.files.insert(c.path.clone(), (r, b));
                }
                None => {
                    s.files.remove(&c.path);
                }
            }
            Ok(wire::DriveCommitResult { applied: true, rev: r, entries: vec![], conflicts: vec![] })
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mafold-settings-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn edit(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        // A distinct mtime from what the mirror recorded.
        std::thread::sleep(Duration::from_millis(15));
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn only_the_four_kinds_of_file_are_settings() {
        for yes in ["mafold.toml", "prompt.md", &format!("people/{ID}/mafold.toml"), "garden/usage.json"] {
            assert!(is_settings_path(yes), "{yes}");
        }
        for no in ["notes.md", "people/linsky/mafold.toml", &format!("people/{ID}/notes.md"), &format!("people/{ID}/x/mafold.toml"), "skills/a/SKILL.md", "memory/team.md", "Mafold.toml", "garden/Usage.json", "garden/a/b.json", "garden/usage.md", "garden/.json"] {
            assert!(!is_settings_path(no), "{no}");
        }
    }

    #[test]
    fn each_agent_has_a_folder_any_computer_can_hold() {
        let d = dir("OpsDu:Claude-Code");
        assert!(d.ends_with("settings/opsdu_claude-code"), "{}", d.display());
        assert!(dir("fei_pota:Study Bot").ends_with("settings/fei_pota_study bot"));
    }

    #[test]
    fn the_note_says_where_the_files_are_and_carries_a_refusal_once() {
        let d = Path::new("/home/ada/.mafold/drives/settings/ada_bot");
        let plain = note_text(d, &[]);
        for want in ["/home/ada/.mafold/drives/settings/ada_bot", "mafold.toml", "prompt.md", "people/<id>/mafold.toml", "`cwd`", "[access] allow / deny", "[chat.\"…\"]", "saved when this turn ends", "Whoever asks, the call is yours"] {
            assert!(plain.contains(want), "missing {want:?} in {plain}");
        }
        assert!(!plain.contains("wasn't taken"));
        assert!(!plain.to_lowercase().contains("customize"), "{plain}");
        let said = note_text(d, &["mafold.toml: model \"gpt-9\" isn't one this agent's runner offers".into()]);
        assert!(said.starts_with(&plain));
        assert!(said.contains("wasn't taken — mafold.toml: model \"gpt-9\""), "{said}");
    }

    #[test]
    fn a_hint_names_the_key_in_the_file() {
        assert_eq!(where_set("effort"), "`effort` in this agent's mafold.toml, in its Space");
    }

    /// The whole round: the server's files come down, an edit goes up, one
    /// it refuses stays here and is told on the next note, once — and isn't
    /// offered again until it changes.
    #[tokio::test]
    async fn settings_are_kept_both_ways_and_a_refusal_comes_back_once() {
        let server = Arc::new(Server::default());
        server.put(TOML, "[run]\nmodel = \"claude-opus-5-5\"\n");
        server.put(PROMPT, "Be brief.");
        server.put(&format!("people/{ID}/mafold.toml"), "# What linsky picked\nmodel = \"claude-sonnet-5-5\"\n");
        let d = tmp("round");
        let agent = "ada:round";
        let api = || server.clone() as Arc<dyn DriveApi>;

        assert_eq!(sync_in(api, agent, &d).await.as_deref(), Some(d.as_path()));
        assert_eq!(std::fs::read_to_string(d.join(TOML)).unwrap(), "[run]\nmodel = \"claude-opus-5-5\"\n");
        assert_eq!(std::fs::read_to_string(d.join(PROMPT)).unwrap(), "Be brief.");
        assert!(d.join(format!("people/{ID}/mafold.toml")).exists());
        assert!(!note(agent, &d).contains("wasn't taken"));

        // The agent edits its prompt and makes a scratch file: the prompt goes
        // up; the scratch file stays here, and the agent hears why.
        edit(&d, PROMPT, "Be brief. Answer in English.");
        edit(&d, "notes.md", "todo");
        sync_in(api, agent, &d).await.unwrap();
        assert_eq!(server.text(PROMPT).as_deref(), Some("Be brief. Answer in English."));
        assert!(server.text("notes.md").is_none());
        let n = note(agent, &d);
        assert!(n.contains("notes.md: not a settings file"), "{n}");

        // A model the runner doesn't offer: refused, kept here as written,
        // told once.
        edit(&d, TOML, "[run]\nmodel = \"gpt-9\"\n");
        sync_in(api, agent, &d).await.unwrap();
        assert_eq!(server.text(TOML).as_deref(), Some("[run]\nmodel = \"claude-opus-5-5\"\n"));
        assert_eq!(std::fs::read_to_string(d.join(TOML)).unwrap(), "[run]\nmodel = \"gpt-9\"\n");
        let n = note(agent, &d);
        assert!(n.contains("wasn't taken — mafold.toml: model \"gpt-9\" isn't one this agent's runner offers"), "{n}");
        assert!(!note(agent, &d).contains("wasn't taken"), "said once");
        sync_in(api, agent, &d).await.unwrap();
        assert!(!note(agent, &d).contains("wasn't taken"), "not offered again until it changes");

        // Fixed: it goes up.
        edit(&d, TOML, "[run]\nmodel = \"claude-sonnet-5-5\"\n");
        sync_in(api, agent, &d).await.unwrap();
        assert_eq!(server.text(TOML).as_deref(), Some("[run]\nmodel = \"claude-sonnet-5-5\"\n"));

        // Deleted here, and the server won't: it comes back down.
        std::fs::remove_file(d.join(TOML)).unwrap();
        sync_in(api, agent, &d).await.unwrap();
        assert!(note(agent, &d).contains("it can't be deleted"));
        sync_in(api, agent, &d).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join(TOML)).unwrap(), "[run]\nmodel = \"claude-sonnet-5-5\"\n");

        // Changed in Space (the owner, a model chip): it comes down.
        server.put(TOML, "[run]\nmodel = \"claude-opus-5-5\"\neffort = \"high\"\n");
        sync_in(api, agent, &d).await.unwrap();
        assert_eq!(std::fs::read_to_string(d.join(TOML)).unwrap(), "[run]\nmodel = \"claude-opus-5-5\"\neffort = \"high\"\n");
    }

    /// A server from before the settings listing answers with the whole
    /// drive: nothing but settings files is brought here.
    #[tokio::test]
    async fn only_settings_files_come_down() {
        let server = Arc::new(Server::default());
        server.put(TOML, "[run]\n");
        server.put("skills/tea/SKILL.md", "brew");
        server.put("memory/notes.md", "n");
        let d = tmp("only");
        sync_in(|| server.clone() as Arc<dyn DriveApi>, "ada:only", &d).await.unwrap();
        assert!(d.join(TOML).exists());
        assert!(!d.join("skills").exists() && !d.join("memory").exists());
    }

    /// The flag off for its owner (or a server from before): nothing on disk,
    /// and the server isn't asked again on every turn.
    #[tokio::test]
    async fn a_shut_door_makes_nothing_here_and_is_left_alone() {
        let server = Arc::new(Server::default());
        server.s.lock().unwrap().shut = true;
        let d = tmp("shut");
        let api = || server.clone() as Arc<dyn DriveApi>;
        assert_eq!(sync_in(api, "ada:shut", &d).await, None);
        assert!(!d.exists());
        assert_eq!(sync_in(api, "ada:shut", &d).await, None);
        assert_eq!(server.s.lock().unwrap().lists, 1, "asked again only after a while");
    }
}
