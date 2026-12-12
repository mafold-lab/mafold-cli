use super::*;
use mafold_core::mafold_types::drive::{DriveEntry, DriveOrigin, DriveQuota};
use std::sync::Mutex;

/// A drive server in memory, with the real one's semantics where the mirror
/// depends on them: revisions and `since_rev` deltas.
#[derive(Default)]
struct Fake {
    s: Mutex<FakeState>,
}
#[derive(Default)]
struct FakeState {
    rev: i64,
    /// What an api from before the memory withdrawal (≤ 0.0.182) still said
    /// for a bot whose memory had moved in.
    mounted: bool,
    /// The owner keeps the agent's memory in Space (step 4).
    memory_sync: bool,
    /// Uploaded bytes by sha.
    blobs: BTreeMap<String, Vec<u8>>,
    uploads: usize,
    files: BTreeMap<String, (i64, Vec<u8>)>,
    deleted: BTreeMap<String, i64>,
    reset_next: bool,
    gets: usize,
}
impl Fake {
    fn put(&self, path: &str, body: &str) {
        let mut s = self.s.lock().unwrap();
        s.rev += 1;
        let r = s.rev;
        s.deleted.remove(path);
        s.files.insert(path.into(), (r, body.as_bytes().to_vec()));
    }
    fn del(&self, path: &str) {
        let mut s = self.s.lock().unwrap();
        s.rev += 1;
        let r = s.rev;
        s.files.remove(path);
        s.deleted.insert(path.into(), r);
    }
    fn gets(&self) -> usize {
        self.s.lock().unwrap().gets
    }
}
fn entry(path: &str, rev: i64, b: &[u8]) -> DriveEntry {
    DriveEntry {
        path: path.into(),
        rev,
        sha: Some(sha_hex(b)),
        size: b.len() as u64,
        mime: None,
        origin: DriveOrigin::Owner,
        author: "x".into(),
        updated_at: 0,
    }
}
#[async_trait]
impl DriveApi for Fake {
    async fn list(&self, since: Option<i64>) -> Result<DriveListing> {
        let mut s = self.s.lock().unwrap();
        let reset = std::mem::take(&mut s.reset_next);
        let since = if reset { None } else { since };
        let cut = since.unwrap_or(-1);
        Ok(DriveListing {
            account: "a:bot".into(),
            id: "0123456789ab".into(),
            memory_mounted: s.mounted,
            memory_sync: s.memory_sync,
            rev: s.rev,
            entries: s.files.iter().filter(|(_, (r, _))| *r > cut).map(|(p, (r, b))| entry(p, *r, b)).collect(),
            removed: match since {
                None => vec![],
                Some(c) => s.deleted.iter().filter(|(_, r)| **r > c).map(|(p, _)| p.clone()).collect(),
            },
            reset,
            quota: DriveQuota { bytes: 0, max_bytes: 0, files: 0, max_files: 0, owner_bytes: 0, max_owner_bytes: 0 },
        })
    }
    async fn get(&self, path: &str) -> Result<Vec<u8>> {
        let mut s = self.s.lock().unwrap();
        s.gets += 1;
        s.files.get(path).map(|(_, b)| b.clone()).context("missing")
    }
    async fn have(&self, shas: &[String]) -> Result<Vec<String>> {
        let s = self.s.lock().unwrap();
        Ok(shas.iter().filter(|h| s.blobs.contains_key(*h)).cloned().collect())
    }
    async fn upload(&self, bytes: &[u8]) -> Result<String> {
        let mut s = self.s.lock().unwrap();
        anyhow::ensure!(s.memory_sync, "a bot can't upload to a drive");
        anyhow::ensure!(!String::from_utf8_lossy(bytes).contains("sk-ant-"), "holds_secret: this file holds a key or password");
        s.uploads += 1;
        let sha = sha_hex(bytes);
        s.blobs.insert(sha.clone(), bytes.to_vec());
        Ok(sha)
    }
    async fn commit(&self, changes: Vec<wire::DriveChange>) -> Result<wire::DriveCommitResult> {
        let mut s = self.s.lock().unwrap();
        anyhow::ensure!(s.memory_sync, "denied");
        // A group's routine that doesn't read (`group_space.rs`).
        anyhow::ensure!(!changes.iter().any(|c| c.path.ends_with("bad.toml")), "scheduled/bad.toml: `message` is missing");
        let stale = changes.iter().any(|c| s.files.get(&c.path).map(|(r, _)| *r) != c.expected_rev);
        if stale {
            return Ok(wire::DriveCommitResult { applied: false, rev: s.rev, entries: vec![], conflicts: vec![] });
        }
        s.rev += 1;
        let r = s.rev;
        for c in changes {
            match c.sha {
                Some(sha) => {
                    let b = s.blobs.get(&sha).cloned().context("upload first")?;
                    s.deleted.remove(&c.path);
                    s.files.insert(c.path, (r, b));
                }
                None => {
                    s.files.remove(&c.path);
                    s.deleted.insert(c.path, r);
                }
            }
        }
        Ok(wire::DriveCommitResult { applied: true, rev: r, entries: vec![], conflicts: vec![] })
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mafold-drive-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn read(m: &Mirror, rel: &str) -> Option<String> {
    std::fs::read_to_string(m.local(rel)).ok()
}
fn touch(m: &Mirror, rel: &str, body: &str) {
    let p = m.local(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    // Distinct mtime from whatever the mirror recorded.
    std::thread::sleep(std::time::Duration::from_millis(15));
    std::fs::write(p, body).unwrap();
}

#[tokio::test]
async fn a_mirror_materialises_the_drive_as_a_plugin_folder() {
    let f = Arc::new(Fake::default());
    f.put("skills/tea/SKILL.md", "---\nname: tea\n---");
    f.put("skills/tea/ref/temps.md", "80C");
    let dir = tmp("materialise");
    let m = Mirror::open(f.clone(), &dir, "ada:tea-bot").await.unwrap();
    assert!(m.root().ends_with("0123456789ab"), "{}", m.root());
    assert_eq!(read(&m, "skills/tea/ref/temps.md").as_deref(), Some("80C"));
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("0123456789ab/.claude-plugin/plugin.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "tea-bot");
    assert_eq!(mount(Some(m.as_ref())).await.plugin_dirs.last().map(String::as_str), Some(m.root().as_str()));
    // A second daemon start reuses the same state: nothing to fetch.
    let again = Mirror::open(f.clone(), &dir, "ada:tea-bot").await.unwrap();
    assert_eq!(again.pull().await.unwrap(), Pulled::default());
}

/// Drives hold no memory (2026-09-30). An api from before that still lists
/// `memory/` for a bot whose memory had moved in, and says it's mounted: the
/// mirror writes none of it, and nothing about the agent's memory changes.
#[tokio::test]
async fn memory_an_older_api_still_lists_never_reaches_the_disk() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().mounted = true;
    f.put("skills/tea/SKILL.md", "t");
    f.put("memory/MEMORY.md", "moved in");
    let dir = tmp("old-api-memory");
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    assert_eq!(read(&m, "skills/tea/SKILL.md").as_deref(), Some("t"));
    assert!(!m.local("memory").exists());
    assert_eq!(f.gets(), 1, "only the skill was fetched");
    let s = std::fs::read_to_string(dir.join("0123456789ab").join(STATE)).unwrap();
    assert!(!s.contains("memory"), "{s}");
}

#[tokio::test]
async fn server_changes_arrive_and_a_local_skill_edit_is_put_back() {
    let f = Arc::new(Fake::default());
    f.put("skills/tea/SKILL.md", "v1");
    f.put("skills/tea/old.md", "old");
    let dir = tmp("changes");
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    f.put("skills/tea/SKILL.md", "v2");
    f.del("skills/tea/old.md");
    let p = m.pull().await.unwrap();
    assert!(p.skills);
    assert_eq!(read(&m, "skills/tea/SKILL.md").as_deref(), Some("v2"));
    assert!(read(&m, "skills/tea/old.md").is_none());
    // The agent (or someone) edits a skill on disk: skills are the server's.
    touch(&m, "skills/tea/SKILL.md", "hacked");
    touch(&m, "skills/tea/planted.md", "planted");
    f.s.lock().unwrap().reset_next = true; // a full listing also sweeps strays
    m.pull().await.unwrap();
    assert_eq!(read(&m, "skills/tea/SKILL.md").as_deref(), Some("v2"));
    assert!(read(&m, "skills/tea/planted.md").is_none());
}

/// A mirror left by cli 0.9.130–0.9.133 — memory moved in (`memory_mounted`,
/// `memory/…` in `files`) and, from 0.9.133, the withdrawn old-memory offer's
/// `dirs`/`reported`/`offered` — still reads as THIS mirror's state (an
/// unreadable one starts over and refetches the whole drive). Its memory is
/// forgotten by the mirror but left on disk: the user's files, maybe the only
/// copy of something.
#[tokio::test]
async fn a_mirror_that_held_memory_reopens_without_it_and_keeps_the_files() {
    let f = Arc::new(Fake::default());
    f.put("skills/tea/SKILL.md", "t");
    let dir = tmp("held-memory");
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    drop(m);
    let state = dir.join("0123456789ab").join(STATE);
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    v["memory_mounted"] = json!(true);
    v["files"]["memory/MEMORY.md"] = json!({ "rev": 1, "sha": sha_hex(b"mine"), "size": 4, "mtime_ms": 0 });
    v["dirs"] = json!(["/Users/someone/project"]);
    v["reported"] = json!("8f411cd4");
    v["offered"] = json!(["0fadc5fa", 1790700906]);
    std::fs::write(&state, serde_json::to_vec(&v).unwrap()).unwrap();
    let mem = dir.join("0123456789ab").join("memory").join("MEMORY.md");
    std::fs::create_dir_all(mem.parent().unwrap()).unwrap();
    std::fs::write(&mem, "mine").unwrap();

    let gets = f.gets();
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    assert_eq!(f.gets(), gets, "the state was read: nothing refetched");
    assert_eq!(read(&m, "skills/tea/SKILL.md").as_deref(), Some("t"));
    assert_eq!(std::fs::read_to_string(&mem).unwrap(), "mine", "left on disk");
    f.put("skills/tea/SKILL.md", "t2");
    m.pull().await.unwrap();
    let s = std::fs::read_to_string(&state).unwrap();
    for gone in ["memory", "dirs", "reported", "offered"] {
        assert!(!s.contains(gone), "{gone}: {s}");
    }
    assert!(mem.exists(), "a pull doesn't touch it either");
}

/// Uninstalling a skill takes its folder with it, not just the files: an
/// empty `skills/<slug>/examples/` shell left behind looks like a broken
/// skill. Every way a file leaves the mirror (a server delete, the sweep of a
/// full listing) prunes only the folders it emptied — never one still holding
/// something, never the area root.
#[tokio::test]
async fn a_removed_file_leaves_no_empty_folders_behind() {
    let f = Arc::new(Fake::default());
    f.put("skills/comms/SKILL.md", "s");
    f.put("skills/comms/examples/a.md", "a");
    f.put("skills/comms/examples/b.md", "b");
    f.put("skills/tea/SKILL.md", "t");
    let dir = tmp("prune");
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    f.del("skills/comms/examples/a.md");
    m.pull().await.unwrap();
    assert!(m.local("skills/comms/examples/b.md").exists(), "a folder still holding a file stays");
    // Uninstall = the server deletes every file of the skill.
    f.del("skills/comms/SKILL.md");
    f.del("skills/comms/examples/b.md");
    m.pull().await.unwrap();
    assert!(!m.local("skills/comms").exists(), "the uninstalled skill's folder is gone");
    assert!(m.local("skills/tea/SKILL.md").exists());
    // A stray swept by a full listing goes with its folder…
    touch(&m, "skills/tea/stray/deep/x.md", "x");
    f.s.lock().unwrap().reset_next = true;
    m.pull().await.unwrap();
    assert!(!m.local("skills/tea/stray").exists());
    assert!(m.local("skills/tea/SKILL.md").exists());
    // The last skill going empties `skills/` — the root itself stays.
    f.del("skills/tea/SKILL.md");
    m.pull().await.unwrap();
    assert!(!m.local("skills/tea").exists());
    assert!(m.local("skills").is_dir());
}

/// Empty folders already left under `skills/` — by a daemon before the prune
/// above existed (cli 0.9.130), or made by hand — go when the mirror opens:
/// `skills/` is the server's, so an empty folder there is never anybody's
/// work in progress. Anything outside it is left alone.
#[tokio::test]
async fn opening_the_mirror_clears_empty_skill_folders_left_from_before() {
    let f = Arc::new(Fake::default());
    f.put("skills/tea/SKILL.md", "t");
    let dir = tmp("stale-empty");
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    for d in ["skills/comms/examples", "skills/tea/empty", "memory/drafts"] {
        std::fs::create_dir_all(m.local(d)).unwrap();
    }
    let m = Mirror::open(f.clone(), &dir, "ada:bot").await.unwrap();
    assert!(!m.local("skills/comms").exists(), "the shell a 0.9.130 uninstall left");
    assert!(!m.local("skills/tea/empty").exists());
    assert!(m.local("skills/tea/SKILL.md").exists());
    assert!(m.local("memory/drafts").is_dir(), "not the mirror's to sweep");
}

#[test]
fn a_process_with_another_mount_is_another_pool_key() {
    use crate::harness::{cc_conn::PoolKey, Mount};
    let k = || PoolKey::new("c", "s", "/w", None, None, None, None, &[]);
    let none = Mount::default();
    let skills = Mount { plugin_dirs: vec!["/d".into()], ..Default::default() };
    let two = Mount { plugin_dirs: vec!["/m".into(), "/d".into()], ..Default::default() };
    assert_eq!(k().with_mount(&skills), k().with_mount(&skills));
    assert_ne!(k().with_mount(&none), k().with_mount(&skills));
    assert_ne!(k().with_mount(&skills), k().with_mount(&two));
    let guest = Mount { guest: true, ..skills.clone() };
    assert_ne!(k().with_mount(&skills), k().with_mount(&guest), "a guest's process is never an owner's");
    let alices = Mount { reads: crate::chat::ReadsFor::People(vec!["alice".into()]), ..guest.clone() };
    let bobs = Mount { reads: crate::chat::ReadsFor::People(vec!["bob".into()]), ..guest.clone() };
    assert_ne!(k().with_mount(&alices), k().with_mount(&bobs), "one guest's process is never another's");
}

#[test]
fn plugin_labels_are_plain_and_never_mafold() {
    assert_eq!(plugin_label("opsdu:claude-code"), "claude-code");
    assert_eq!(plugin_label("fei_pota:Study Bot"), "study-bot");
    assert_eq!(plugin_label("x:mafold"), "mafold-bot");
    assert_eq!(plugin_label("x:__"), "bot");
}

/// SK-02 PR2: a turn its owner didn't start may only invoke skills from the
/// mounted plugins; the reason names the ones it may use. Other tools, and a
/// gate with nothing to hold (the owner's turn), are no opinion.
#[test]
fn the_skill_gate_holds_a_non_owner_turn_to_the_mounted_plugins() {
    let plugins = vec!["tea-bot".to_string(), "mafold".to_string()];
    let gate = |input: serde_json::Value| skill_gate("Skill", &input, &plugins);
    for ok in ["tea-bot:brew", "mafold:mafold-room", "/tea-bot:brew"] {
        assert_eq!(gate(json!({ "skill": ok })), None, "{ok}");
    }
    for no in ["superpowers:brainstorming", "geo", "price", "tea-bot", "vercel:deploy", "", "Mafold:mafold-video"] {
        let d = gate(json!({ "skill": no, "args": "x" })).unwrap_or_else(|| panic!("{no} must be refused"));
        assert_eq!(d["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(d["hookSpecificOutput"]["permissionDecision"], "deny");
        let why = d["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(why.contains("`tea-bot:…` and `mafold:…`"), "{why}");
    }
    // Older Claude Code named the skill `command`.
    assert!(gate(json!({ "command": "superpowers:brainstorming" })).is_some());
    assert_eq!(gate(json!({ "command": "tea-bot:brew" })), None);
    // Not the Skill tool: nothing to say (a claude from cli 0.9.130–0.9.133
    // still calls `drive-hook` for file writes).
    assert_eq!(skill_gate("Write", &json!({ "file_path": "/x" }), &plugins), None);
    // Nothing mounted: every skill is the owner's.
    let none = skill_gate("Skill", &json!({ "skill": "tea-bot:brew" }), &[]).unwrap();
    assert!(none["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("none are mounted here"));
}

#[test]
fn a_plugin_goes_by_its_manifest_name() {
    let d = tmp("plugin-name");
    assert_eq!(plugin_name(&d), None);
    std::fs::create_dir_all(d.join(".claude-plugin")).unwrap();
    std::fs::write(d.join(".claude-plugin").join("plugin.json"), r#"{"name":"tea-bot"}"#).unwrap();
    assert_eq!(plugin_name(&d).as_deref(), Some("tea-bot"));
    let _ = std::fs::remove_dir_all(&d);
}

/// A mounted plugin named like one of the owner's installed plugins can't
/// vouch for its skills — `<name>:<skill>` is all a call says — so that name
/// is held on turns the owner didn't start.
#[test]
fn a_mounted_name_the_owner_also_installed_is_held() {
    let root = tmp("gated-plugins");
    let mut dirs = vec![];
    for (dir, name) in [("mafold", "mafold"), ("drive", "vercel")] {
        let d = root.join(dir);
        std::fs::create_dir_all(d.join(".claude-plugin")).unwrap();
        std::fs::write(d.join(".claude-plugin").join("plugin.json"), format!(r#"{{"name":"{name}"}}"#)).unwrap();
        dirs.push(d.to_string_lossy().into_owned());
    }
    let mount = crate::harness::Mount { plugin_dirs: dirs, ..Default::default() };
    assert_eq!(gated_plugins(&mount, &[]), vec!["mafold".to_string(), "vercel".to_string()]);
    assert_eq!(gated_plugins(&mount, &["vercel".to_string(), "superpowers".to_string()]), vec!["mafold".to_string()]);

    let home = root.join("home");
    std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
    std::fs::write(
        home.join(".claude/plugins/installed_plugins.json"),
        r#"{"version":2,"plugins":{"vercel@claude-plugins-official":[{"installPath":"/x"}],"superpowers@m":[]}}"#,
    )
    .unwrap();
    let mut names = crate::discover::installed_plugin_names(&home);
    names.sort();
    assert_eq!(names, vec!["superpowers".to_string(), "vercel".to_string()]);
    let _ = std::fs::remove_dir_all(&root);
}

// ── Step 4: the agent's memory folder, kept in its Space ──

fn mem_file(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(15));
    std::fs::write(p, body).unwrap();
}
fn there(f: &Fake, path: &str) -> Option<String> {
    f.s.lock().unwrap().files.get(path).map(|(_, b)| String::from_utf8_lossy(b).into_owned())
}

/// Off by default: not a byte leaves the computer, whatever is in the folder.
/// On: the folder goes up under memory/<workdir's name>/, and the next round
/// has nothing to do.
#[tokio::test]
async fn memory_goes_up_only_once_its_owner_switches_it_on() {
    let f = Arc::new(Fake::default());
    let root = tmp("mem-on");
    let mem = root.join("cc-memory");
    mem_file(&mem, "MEMORY.md", "- [tea](tea.md)");
    mem_file(&mem, "tea.md", "ops drinks oolong");
    mem_file(&mem, ".DS_Store", "x");
    let sync = memory::MemorySync::open(f.clone(), &root);
    let dirs = ["/root/mafold".to_string()];
    let dir_of = |_: &str| mem.clone();

    assert_eq!(sync.sync_dirs(&dirs, dir_of).await.unwrap(), memory::Synced::default());
    assert_eq!(f.s.lock().unwrap().uploads, 0, "off: nothing uploaded");

    f.s.lock().unwrap().memory_sync = true;
    let first = sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!(first.up, 2);
    assert_eq!(there(&f, "memory/mafold/tea.md").as_deref(), Some("ops drinks oolong"));
    assert!(there(&f, "memory/mafold/.DS_Store").is_none(), "dotfiles aren't memory");
    assert_eq!(sync.sync_dirs(&dirs, dir_of).await.unwrap(), memory::Synced::default(), "nothing changed");
}

/// Both ways: an edit or a delete in Space reaches the folder; an edit or a
/// delete in the folder reaches Space; both edited = this computer's wins.
#[tokio::test]
async fn memory_changes_on_either_side_reach_the_other() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    let root = tmp("mem-both");
    let mem = root.join("cc-memory");
    for n in ["a.md", "b.md", "c.md", "d.md"] {
        mem_file(&mem, n, n);
    }
    let sync = memory::MemorySync::open(f.clone(), &root);
    let dirs = ["/w/proj".to_string()];
    let dir_of = |_: &str| mem.clone();
    sync.sync_dirs(&dirs, dir_of).await.unwrap();

    f.put("memory/proj/a.md", "edited in Space");
    f.del("memory/proj/b.md");
    mem_file(&mem, "c.md", "edited here");
    std::fs::remove_file(mem.join("d.md")).unwrap();
    let r = sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!((r.down, r.deleted_here, r.up, r.deleted_there), (1, 1, 1, 1), "{r:?}");
    assert_eq!(std::fs::read_to_string(mem.join("a.md")).unwrap(), "edited in Space");
    assert!(!mem.join("b.md").exists(), "deleted in Space, deleted here");
    assert_eq!(there(&f, "memory/proj/c.md").as_deref(), Some("edited here"));
    assert!(there(&f, "memory/proj/d.md").is_none(), "deleted here, deleted in Space");

    // Both sides edited: this computer's version wins.
    f.put("memory/proj/c.md", "Space's edit");
    mem_file(&mem, "c.md", "this computer's edit");
    sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!(there(&f, "memory/proj/c.md").as_deref(), Some("this computer's edit"));
    assert_eq!(std::fs::read_to_string(mem.join("c.md")).unwrap(), "this computer's edit");
}

/// A file holding a key stays on the computer, and isn't offered again until
/// it changes; switching off forgets the pairing, so a copy deleted in Space
/// while it was off never deletes a file here.
#[tokio::test]
async fn secrets_stay_here_and_switching_off_never_deletes_the_folder() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    let root = tmp("mem-off");
    let mem = root.join("cc-memory");
    mem_file(&mem, "keys.md", "token sk-ant-api03-xxxxxxxxxxxxxxxxxxxxxxxx");
    mem_file(&mem, "tea.md", "oolong");
    let sync = memory::MemorySync::open(f.clone(), &root);
    let dirs = ["/w/proj".to_string()];
    let dir_of = |_: &str| mem.clone();
    let r = sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!((r.up, r.kept_here), (1, 1));
    assert!(there(&f, "memory/proj/keys.md").is_none());
    let uploads = f.s.lock().unwrap().uploads;
    sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!(f.s.lock().unwrap().uploads, uploads, "not offered again unchanged");

    // Off, and the owner deletes the copy in Space.
    f.s.lock().unwrap().memory_sync = false;
    sync.sync_dirs(&dirs, dir_of).await.unwrap();
    f.del("memory/proj/tea.md");
    sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!(std::fs::read_to_string(mem.join("tea.md")).unwrap(), "oolong", "the folder here is never deleted by switching off");
    // On again: what is here goes up again.
    f.s.lock().unwrap().memory_sync = true;
    sync.sync_dirs(&dirs, dir_of).await.unwrap();
    assert_eq!(there(&f, "memory/proj/tea.md").as_deref(), Some("oolong"));
    assert_eq!(std::fs::read_to_string(mem.join("tea.md")).unwrap(), "oolong");
}

/// A group's Space (ops 12-04, agent team; `crate::team`): kept whole, both
/// ways. A folder's `.keep` never comes down — and so never reads as deleted
/// here — and a file the server won't read stays here until it changes.
#[tokio::test]
async fn a_groups_space_is_kept_whole_both_ways() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("scheduled/standup.toml", "title = \"standup\"");
    f.put("docs/specs/.keep", "");
    f.put("memory/team.md", "- 默认:第一个被 @ 的牵头。");
    let dir = tmp("group-space");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.down, r.up), (2, 0), "{r:?}");
    assert_eq!(std::fs::read_to_string(dir.join("memory/team.md")).unwrap(), "- 默认:第一个被 @ 的牵头。");
    assert!(!dir.join("docs/specs/.keep").exists());

    mem_file(&dir, "memory/team.md", "- 安卓的问题 Rei 牵头。");
    mem_file(&dir, "scheduled/bad.toml", "as = \"x\"");
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.up, r.kept_here, r.deleted_there), (1, 1, 0), "{r:?}");
    assert_eq!(there(&f, "memory/team.md").as_deref(), Some("- 安卓的问题 Rei 牵头。"));
    assert!(there(&f, "docs/specs/.keep").is_some(), "a .keep is never deleted for not being here");
    assert!(there(&f, "scheduled/bad.toml").is_none());
    assert!(dir.join("scheduled/bad.toml").exists(), "refused: stays here");

    // Nothing new: nothing to do, and the refused file isn't offered again.
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!(r, memory::Synced::default());
}

/// Two agents on one computer in the same group keep one folder (ops 12-04:
/// four researchers on cicd). Syncing at once, neither fails for the other's
/// temp file; and the one that synced second goes by what the first agreed —
/// a file deleted in Space is not put back from this computer.
#[tokio::test]
async fn two_agents_on_one_computer_share_a_groups_space() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("memory/team.md", "- 默认:第一个被 @ 的牵头。");
    f.put("docs/notes.md", "n");
    let dir = tmp("group-space-shared");
    let scout = memory::MemorySync::open_group(f.clone(), &dir);
    let scribe = memory::MemorySync::open_group(f.clone(), &dir);
    let analyst = memory::MemorySync::open_group(f.clone(), &dir);
    let (a, b) = tokio::join!(scout.sync_group(&dir), scribe.sync_group(&dir));
    a.unwrap();
    b.unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("memory/team.md")).unwrap(), "- 默认:第一个被 @ 的牵头。");

    // Deleted in Space. Analyst was started with the others but hasn't
    // synced yet: the copy here is one scout and scribe brought down.
    f.del("docs/notes.md");
    let r = analyst.sync_group(&dir).await.unwrap();
    assert_eq!((r.up, r.deleted_here), (0, 1), "{r:?}");
    assert!(!dir.join("docs/notes.md").exists());
    assert!(there(&f, "docs/notes.md").is_none(), "not put back");
}

// ── A group's pictures, videos and sounds come down when asked for (ops 12-09) ──

#[test]
fn pictures_videos_and_sounds_go_by_their_extension() {
    for m in ["docs/a.png", "docs/a.JPG", "docs/a.jpeg", "docs/x/_media/clip.MOV", "docs/v.webm", "docs/s.m4a", "docs/s.opus", "docs/p.heic", "memory/f.ico"] {
        assert!(memory::is_media(m), "{m}");
    }
    for d in ["docs/logo.svg", "docs/plan.pdf", "docs/page.md", "docs/a.png.md", "docs/x.png/readme", "docs/png", "scheduled/standup.toml"] {
        assert!(!memory::is_media(d), "{d}");
    }
}

/// A picture, a video or a sound in a group's Space isn't brought here with
/// the rest; an SVG and a PDF are, as documents. Not being here is never
/// "deleted here": round after round — from a full listing, after an edit in
/// Space — nothing of them comes down and nothing is deleted in Space.
#[tokio::test]
async fn a_groups_pictures_stay_in_space_until_asked_for() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("docs/trip/page.md", "![](_media/a.png)");
    f.put("docs/trip/_media/a.png", "png-1");
    f.put("docs/trip/_media/B.JPG", "jpg");
    f.put("docs/trip/_media/clip.mp4", "mp4");
    f.put("docs/trip/_media/voice.opus", "opus");
    f.put("docs/trip/_media/logo.svg", "<svg/>");
    f.put("docs/trip/plan.pdf", "%PDF");
    let dir = tmp("group-media");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.down, r.up, r.deleted_there), (3, 0, 0), "{r:?}");
    assert_eq!(f.gets(), 3, "only the page, the svg and the pdf were fetched");
    for doc in ["page.md", "_media/logo.svg", "plan.pdf"] {
        assert!(dir.join("docs/trip").join(doc).exists(), "{doc}");
    }
    for media in ["a.png", "B.JPG", "clip.mp4", "voice.opus"] {
        assert!(!dir.join("docs/trip/_media").join(media).exists(), "{media} came down");
    }

    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default(), "again: nothing to do");
    f.s.lock().unwrap().reset_next = true;
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default(), "a full listing: nothing to do");
    f.put("docs/trip/_media/a.png", "png-2");
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default(), "changed in Space: still left there");
    assert_eq!(f.gets(), 3);
    for (path, body) in [
        ("docs/trip/_media/a.png", "png-2"),
        ("docs/trip/_media/B.JPG", "jpg"),
        ("docs/trip/_media/clip.mp4", "mp4"),
        ("docs/trip/_media/voice.opus", "opus"),
    ] {
        assert_eq!(there(&f, path).as_deref(), Some(body), "{path} is still in Space");
    }
}

/// A picture this computer already has — brought down before (here: the
/// same bytes as Space's, which a round agrees on) — is kept both ways as it
/// always was: an edit in Space comes down, an edit here goes up, a delete in
/// Space deletes it here, a delete here deletes it in Space. A picture made
/// here goes up.
#[tokio::test]
async fn a_picture_already_here_or_made_here_is_kept_both_ways() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    let dir = tmp("group-media-here");
    for (name, body) in [("a.png", "a1"), ("b.png", "b1"), ("c.png", "c1")] {
        f.put(&format!("docs/_media/{name}"), body);
        mem_file(&dir, &format!("docs/_media/{name}"), body);
    }
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default(), "the same bytes: agreed, nothing moved");

    f.put("docs/_media/a.png", "a2");
    mem_file(&dir, "docs/_media/b.png", "b2");
    f.del("docs/_media/c.png");
    mem_file(&dir, "docs/_media/new.png", "new");
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.down, r.up, r.deleted_here, r.deleted_there), (1, 2, 1, 0), "{r:?}");
    assert_eq!(std::fs::read_to_string(dir.join("docs/_media/a.png")).unwrap(), "a2", "edited in Space, brought here");
    assert_eq!(there(&f, "docs/_media/b.png").as_deref(), Some("b2"), "edited here, sent up");
    assert!(!dir.join("docs/_media/c.png").exists(), "deleted in Space, deleted here");
    assert_eq!(there(&f, "docs/_media/new.png").as_deref(), Some("new"), "made here, sent up");

    std::fs::remove_file(dir.join("docs/_media/a.png")).unwrap();
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.deleted_there, r.down), (1, 0), "{r:?}");
    assert!(there(&f, "docs/_media/a.png").is_none(), "deleted here, deleted in Space");
}

/// `mafold space get` (its own process: its own `MemorySync` on the folder)
/// brings the picture down where the rest of the Space is, and from then on
/// it is a file like any other here: the daemon's next round has nothing to
/// do, and deleting it here deletes it in Space. One already here is left as
/// it is; one not in Space, a dotfile, or a path out of the folder is refused.
#[tokio::test]
async fn a_picture_asked_for_comes_down_and_is_kept_from_then_on() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("docs/trip/page.md", "![](_media/a.png)");
    f.put("docs/trip/_media/a.png", "png");
    f.put("docs/trip/_media/b.png", "b");
    f.put("docs/specs/.keep", "");
    let dir = tmp("group-media-get");
    let daemon = memory::MemorySync::open_group(f.clone(), &dir);
    daemon.sync_group(&dir).await.unwrap();
    assert!(!dir.join("docs/trip/_media/a.png").exists());

    let cli = memory::MemorySync::open_group(f.clone(), &dir);
    let got = cli.fetch_group(&dir, "docs/trip/_media/a.png").await.unwrap();
    assert_eq!(got, memory::Fetched { file: dir.join("docs/trip/_media/a.png"), already: false });
    assert_eq!(std::fs::read_to_string(&got.file).unwrap(), "png");
    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(".mafold-space.json")).unwrap()).unwrap();
    assert_eq!(state["known"]["docs/trip/_media/a.png"]["sha"], json!(sha_hex(b"png")), "agreed, as a round's download is");
    assert_eq!(daemon.sync_group(&dir).await.unwrap(), memory::Synced::default(), "an ordinary file here now");
    let gets = f.gets();
    assert!(cli.fetch_group(&dir, "docs/trip/_media/a.png").await.unwrap().already);
    assert_eq!(f.gets(), gets, "already here: nothing fetched");

    std::fs::remove_file(&got.file).unwrap();
    let r = daemon.sync_group(&dir).await.unwrap();
    assert_eq!((r.deleted_there, r.down), (1, 0), "{r:?}");
    assert!(there(&f, "docs/trip/_media/a.png").is_none(), "deleted here, deleted in Space");
    assert_eq!(there(&f, "docs/trip/_media/b.png").as_deref(), Some("b"), "the one never asked for is still there");

    for bad in ["docs/trip/_media/gone.png", "docs/specs/.keep", "../escape.png", "docs/../../escape.png", "/etc/passwd"] {
        assert!(cli.fetch_group(&dir, bad).await.is_err(), "{bad}");
    }
    assert!(!dir.join("docs/specs/.keep").exists());
    assert!(!dir.parent().unwrap().join("escape.png").exists());
}

/// A picture deleted here that someone changed in Space meanwhile: the change
/// wins, as it would for any file — but it isn't brought back here. It stays
/// in Space, changed, and is forgotten here, so even Space going back to the
/// bytes this computer once had never reads as "deleted here".
#[tokio::test]
async fn a_picture_deleted_here_but_changed_in_space_stays_there() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("docs/_media/a.png", "v1");
    let dir = tmp("group-media-both");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    sync.sync_group(&dir).await.unwrap();
    sync.fetch_group(&dir, "docs/_media/a.png").await.unwrap();
    std::fs::remove_file(dir.join("docs/_media/a.png")).unwrap();
    f.put("docs/_media/a.png", "v2");
    let gets = f.gets();
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default());
    assert_eq!(f.gets(), gets, "not brought back");
    assert!(!dir.join("docs/_media/a.png").exists());
    assert_eq!(there(&f, "docs/_media/a.png").as_deref(), Some("v2"), "the change stays in Space");

    f.put("docs/_media/a.png", "v1");
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default());
    assert_eq!(there(&f, "docs/_media/a.png").as_deref(), Some("v1"), "never deleted for not being here");
}

/// Many writes of one file at once each get their own temp file.
#[test]
fn writes_of_one_file_at_once_all_land() {
    let dir = tmp("write-atomic-race");
    let p = dir.join("state.json");
    let hs: Vec<_> = (0..8).map(|i| {
        let p = p.clone();
        std::thread::spawn(move || (0..50).map(|j| super::write_atomic(&p, format!("{i}-{j}").as_bytes())).collect::<Result<Vec<_>>>())
    }).collect();
    for h in hs {
        h.join().unwrap().unwrap();
    }
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".mafold-tmp")));
}

// ── Both sides changed a text file: merged line by line (ops 12-12 «Agent fix») ──

fn kept(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.join(".mafold-space-base"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// A person edits one paragraph of a doc in mdocs while an agent edits
/// another here: both edits land, in Space and here, and the next round has
/// nothing to do. Only the agreed version's bytes stay kept.
#[tokio::test]
async fn a_doc_both_sides_changed_keeps_both_changes() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    let doc = "# Plan\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n";
    f.put("docs/plan.mdoc", doc);
    let dir = tmp("group-merge");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    sync.sync_group(&dir).await.unwrap();
    assert_eq!(kept(&dir), [sha_hex(doc.as_bytes())], "a doc's agreed bytes are kept");

    f.put("docs/plan.mdoc", &doc.replace("Third paragraph.", "Third paragraph, edited in mdocs."));
    mem_file(&dir, "docs/plan.mdoc", &doc.replace("First paragraph.", "First paragraph, edited by the agent."));
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.merged, r.up, r.down), (1, 1, 0), "{r:?}");
    let both = doc.replace("First paragraph.", "First paragraph, edited by the agent.").replace("Third paragraph.", "Third paragraph, edited in mdocs.");
    assert_eq!(there(&f, "docs/plan.mdoc").as_deref(), Some(both.as_str()));
    assert_eq!(std::fs::read_to_string(dir.join("docs/plan.mdoc")).unwrap(), both);
    assert_eq!(kept(&dir), [sha_hex(both.as_bytes())], "the old agreed bytes go");
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default(), "nothing left to do");
}

/// Where both changed the same line, this computer's line wins; what Space
/// added elsewhere still lands.
#[tokio::test]
async fn where_both_changed_one_line_this_computers_wins() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("memory/team.md", "- a\n- b\n- c\n");
    let dir = tmp("group-merge-clash");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    sync.sync_group(&dir).await.unwrap();

    f.put("memory/team.md", "- a\n- b, said in Space\n- c\n- d\n");
    mem_file(&dir, "memory/team.md", "- a\n- b, said here\n- c\n");
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.merged, r.up), (1, 1), "{r:?}");
    assert_eq!(there(&f, "memory/team.md").as_deref(), Some("- a\n- b, said here\n- c\n- d\n"));
}

/// When Space's version already holds this side's change, it just comes down.
#[tokio::test]
async fn a_merge_that_comes_to_spaces_version_comes_down() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("docs/a.md", "a\nb\nc\n");
    let dir = tmp("group-merge-down");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    sync.sync_group(&dir).await.unwrap();

    f.put("docs/a.md", "A\nb\nC\n");
    mem_file(&dir, "docs/a.md", "A\nb\nc\n");
    let uploads = f.s.lock().unwrap().uploads;
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.merged, r.up, r.down), (1, 0, 1), "{r:?}");
    assert_eq!(std::fs::read_to_string(dir.join("docs/a.md")).unwrap(), "A\nb\nC\n");
    assert_eq!(f.s.lock().unwrap().uploads, uploads, "nothing went up");
}

/// JSON isn't merged (a line merge can leave it unreadable), and neither is a
/// doc agreed by a cli that kept no bytes: this computer's version goes up
/// whole, as before. Such a doc's bytes are kept from the next round that
/// finds both sides the same.
#[tokio::test]
async fn json_and_a_doc_without_kept_bytes_go_up_whole() {
    let f = Arc::new(Fake::default());
    f.s.lock().unwrap().memory_sync = true;
    f.put("docs/views.json", "{\n  \"a\": 1\n}\n");
    f.put("docs/old.md", "a\nb\nc\n");
    let dir = tmp("group-merge-whole");
    let sync = memory::MemorySync::open_group(f.clone(), &dir);
    sync.sync_group(&dir).await.unwrap();
    assert_eq!(kept(&dir).len(), 1, "only the doc's bytes are kept");
    std::fs::remove_dir_all(dir.join(".mafold-space-base")).unwrap();

    f.put("docs/views.json", "{\n  \"a\": 1,\n  \"b\": 2\n}\n");
    mem_file(&dir, "docs/views.json", "{\n  \"c\": 3\n}\n");
    f.put("docs/old.md", "a\nb\nC\n");
    mem_file(&dir, "docs/old.md", "A\nb\nc\n");
    let r = sync.sync_group(&dir).await.unwrap();
    assert_eq!((r.merged, r.up), (0, 2), "{r:?}");
    assert_eq!(there(&f, "docs/views.json").as_deref(), Some("{\n  \"c\": 3\n}\n"));
    assert_eq!(there(&f, "docs/old.md").as_deref(), Some("A\nb\nc\n"));
    assert_eq!(kept(&dir), [sha_hex(b"A\nb\nc\n")], "what went up is kept");

    // An older cli's state: agreed, nothing kept. A round that finds both
    // sides the same keeps them.
    std::fs::remove_dir_all(dir.join(".mafold-space-base")).unwrap();
    assert_eq!(sync.sync_group(&dir).await.unwrap(), memory::Synced::default());
    assert_eq!(kept(&dir), [sha_hex(b"A\nb\nc\n")]);
}
