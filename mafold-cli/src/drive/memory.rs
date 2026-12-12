//! A computer agent's memory folder, kept in its Space (`.docs/space-memory-v1.md`
//! step 4, ops 12-01: Place «Under the agent», Scope «Memory sync first»).
//!
//! Claude Code keeps what it remembers in `~/.claude/projects/<workdir>/memory/`
//! — the same folder the owner's own Claude Code uses in that workdir. That
//! folder STAYS where it is (nothing is re-pointed, no session is reset); this
//! keeps a copy of it at `memory/<folder>/` in the agent's drive, both ways:
//!
//! * what the agent (or the owner, at the terminal) writes goes up after the turn;
//! * what the owner deletes in the Space tab is deleted here on the next sync.
//!
//! Nothing happens until the owner switches it on (`DriveListing::memory_sync`)
//! — the server refuses the agent's uploads until then — and switching it off
//! only stops it: the folder on this computer is never deleted for that.
//!
//! Each file is a three-way merge against what both sides last agreed on
//! (`Known`): a change on one side wins. When both changed a text file (a doc,
//! a note, a settings file: [`MERGED`]), it is merged line by line the way
//! mdocs saves (`merge3`, ops 12-12 «Agent fix»): where both changed the same
//! lines, this computer's lines win and Space's version stays in that file's
//! history. Any other file both sides changed goes up whole, the same way.
//! The merge needs the bytes both last agreed on, so a text file's agreed
//! bytes are kept here too ([`MemorySync::bases`]); the server's history
//! can't be asked for them — it folds one writer's saves within 10 minutes
//! into one version, and the one this computer agreed may be gone. A file the
//! server won't take (it holds a key or password, or its name can't live on
//! every computer) stays here and isn't offered again until it changes.
//!
//! The same three-way sync keeps two other folders: a group's Space
//! (`crate::team`) — all of it but the pictures, videos and sounds this
//! computer doesn't have, which come down when the agent asks for one — and
//! an agent's settings files (`crate::settings`).

use super::{hold, merge3, mtime_ms, sha_hex, walk, write_atomic, DriveApi, Known};
use anyhow::{Context, Result};
use mafold_core::mafold_types::drive::{self as wire, DriveChange, DriveListing};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const STATE: &str = ".mafold-memory.json";
const GROUP_STATE: &str = ".mafold-space.json";
const SETTINGS_STATE: &str = ".mafold-settings.json";
/// Held while one agent on this computer syncs a group's Space.
const GROUP_LOCK: &str = ".mafold-space.lock";
/// Changes per commit — one upload batch is committed before the next starts,
/// so a first sync of a big folder that stops half way keeps what it did.
const BATCH: usize = 200;
/// What the server refuses a bot's upload with when the bytes hold a
/// credential (`mafold-api` drive_api.rs `HOLDS_SECRET`).
const HOLDS_SECRET: &str = "holds_secret";
/// Pictures, videos and sounds, by extension. A group's Space doesn't bring
/// one here until the agent asks for it ([`MemorySync::fetch_group`]; ops
/// 12-09: a group was about to hold 4.5 GB of pictures, and every computer
/// one of its agents runs on would have downloaded them all before its next
/// reply there). SVG and PDF are read like documents: they come down as ever.
const MEDIA: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "heic", "heif", "tif", "tiff", "ico", // pictures
    "mp4", "m4v", "mov", "webm", "mkv", "avi", // videos
    "mp3", "m4a", "wav", "ogg", "flac", "aac", "opus", // sounds
];

/// Text a round merges line by line when both sides changed it: docs, notes
/// and settings, what people and agents both write. Not JSON or code: a line
/// merge of those can leave a file that no longer reads, so they keep «this
/// computer's version wins», Space's in the file's history.
const MERGED: &[&str] = &["md", "mdoc", "markdown", "txt", "base", "toml", "yaml", "yml", "csv", "tsv"];
/// Past this a text file isn't merged, nor its agreed bytes kept here.
const MERGE_MAX_BYTES: u64 = 1 << 20;

/// Does this file's name end in one of `exts`, in any case?
fn ext_in(path: &str, exts: &[&str]) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, ext)| exts.iter().any(|m| m.eq_ignore_ascii_case(ext)))
}

/// Is this file a picture, a video or a sound ([`MEDIA`])? Its name's
/// extension decides, in any case.
pub(crate) fn is_media(path: &str) -> bool {
    ext_in(path, MEDIA)
}

/// Is this a text file a round merges ([`MERGED`]), at this size?
fn merges(path: &str, size: u64) -> bool {
    size <= MERGE_MAX_BYTES && ext_in(path, MERGED)
}

/// The workdirs whose memory folders this daemon keeps. Filled only when the
/// agent runs on Claude Code (`enable`): another harness keeps its memory
/// elsewhere, and this would sync a folder it never writes.
static WORKDIRS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

pub fn enable() {
    let _ = WORKDIRS.set(Mutex::new(BTreeSet::new()));
}

/// A workdir this agent runs turns in: its memory folder is one to keep.
pub fn remember(workdir: &str) {
    if let Some(w) = WORKDIRS.get() {
        w.lock().unwrap_or_else(|e| e.into_inner()).insert(workdir.to_string());
    }
}

fn workdirs() -> Vec<String> {
    WORKDIRS.get().map(|w| w.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()).unwrap_or_default()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    /// The drive revision `remote` is current at.
    rev: i64,
    /// `memory/` as the server has it: path → (rev, sha).
    remote: BTreeMap<String, (i64, String)>,
    /// workdir → its folder's name under `memory/`.
    names: BTreeMap<String, String>,
    /// What both sides last agreed on, per drive path.
    known: BTreeMap<String, Known>,
    /// Paths the server won't take as they are now (the sha refused).
    refused: BTreeMap<String, String>,
}

pub struct MemorySync {
    api: Arc<dyn DriveApi>,
    state_path: PathBuf,
    state: tokio::sync::Mutex<State>,
    scope: Scope,
}

/// Which drive a sync keeps, and how much of it.
#[derive(Clone, Copy, PartialEq)]
enum Scope {
    /// The agent's own drive: its `memory/`, while its owner keeps it on.
    Memory,
    /// A group's whole Space (ops 12-04, agent team; `crate::team`), the same
    /// way: anyone in the group may change it, so there is no switch — the
    /// server answering at all is the agent being let in. A picture, video or
    /// sound not here yet stays in Space until the agent asks for it
    /// ([`MemorySync::fetch_group`]).
    Group,
    /// The agent's settings files in its own drive (ops 12-09, flag
    /// `spaceConfig`; `crate::settings`): `mafold.toml`, `prompt.md` and
    /// `people/<id>/mafold.toml`, read by the server as each lands. The server
    /// handing them out is the owner having them on.
    Settings,
}

/// What one round did, for the log line and the tests.
#[derive(Debug, Default, PartialEq)]
pub struct Synced {
    pub up: usize,
    pub down: usize,
    pub deleted_here: usize,
    pub deleted_there: usize,
    pub kept_here: usize,
    /// Text files both sides changed, merged line by line (each also counted
    /// as up, or as down when Space's version already held this side's).
    pub merged: usize,
    /// Why the server said no, in its words (`<path>: <reason>`) — kept for
    /// a settings file, which the agent is told about on its next turn.
    pub refused: Vec<String>,
}

impl Synced {
    fn any(&self) -> bool {
        self.up + self.down + self.deleted_here + self.deleted_there > 0
    }

    /// The round, for the log line.
    fn said(&self) -> String {
        let mut said = format!("{} up, {} down, {} deleted here, {} deleted in Space", self.up, self.down, self.deleted_here, self.deleted_there);
        if self.merged > 0 {
            said += &format!(", {} merged with Space's", self.merged);
        }
        if self.kept_here > 0 {
            said += &format!(", {} kept on this computer", self.kept_here);
        }
        said
    }
}

/// A file [`MemorySync::fetch_group`] was asked for.
#[derive(Debug, PartialEq)]
pub struct Fetched {
    /// Where it is on this computer.
    pub file: PathBuf,
    /// It was here already, and was left as it is.
    pub already: bool,
}

/// A local file: sha and size.
#[derive(Clone)]
struct Local {
    sha: String,
    size: u64,
    file: PathBuf,
}

enum Step {
    Push { path: String, file: PathBuf, sha: String, size: u64, expected: Option<i64> },
    Delete { path: String, expected: i64 },
    Pull { path: String, file: PathBuf, sha: String, rev: i64 },
    Remove { path: String, file: PathBuf },
    Agree { path: String, k: Known },
    Forget { path: String },
    /// Both sides changed a text file since `base`: this side's `mine`,
    /// Space's `theirs` at `rev`, merged line by line.
    Merge { path: String, file: PathBuf, base: String, mine: String, theirs: String, rev: i64 },
    /// Keep the agreed bytes of a text file that has none kept yet (agreed
    /// before a cli that kept them): they are the ones here.
    Seed { file: PathBuf, sha: String },
}

/// The folder name a workdir gets under `memory/`: its last segment, made a
/// name every computer can hold, and unique among the agent's folders.
fn folder_name(workdir: &str, taken: &BTreeSet<String>) -> String {
    let last = Path::new(workdir).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let clean: String = wire::normalize(last)
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    let clean = clean.trim_matches(|c| c == '-' || c == '.').chars().take(48).collect::<String>();
    let base = if clean.is_empty() || wire::validate_path(&format!("memory/{clean}/x")).is_err() { "folder".to_string() } else { clean };
    let free = |n: &str| !taken.iter().any(|t| wire::fold_key(t) == wire::fold_key(n));
    if free(&base) {
        return base;
    }
    (2..).map(|i| format!("{base}-{i}")).find(|n| free(n)).unwrap_or(base)
}

/// The memory folder Claude Code keeps for a workdir.
pub fn memory_dir(workdir: &str) -> PathBuf {
    crate::commands::project_dir(workdir).join("memory")
}

impl MemorySync {
    pub fn open(api: Arc<dyn DriveApi>, mirror_root: &Path) -> Self {
        let state_path = mirror_root.join(STATE);
        let state = std::fs::read(&state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { api, state_path, state: tokio::sync::Mutex::new(state), scope: Scope::Memory }
    }

    /// A group's Space, mirrored at `dir` (`crate::team`). The state file
    /// sits in the folder itself: a dotfile, which the walk never takes for a
    /// file of the group's.
    pub fn open_group(api: Arc<dyn DriveApi>, dir: &Path) -> Self {
        let state_path = dir.join(GROUP_STATE);
        let state = std::fs::read(&state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { api, state_path, state: tokio::sync::Mutex::new(state), scope: Scope::Group }
    }

    /// An agent's settings files, kept at `dir` (`crate::settings`), the
    /// state file beside them as a group's is.
    pub fn open_settings(api: Arc<dyn DriveApi>, dir: &Path) -> Self {
        let state_path = dir.join(SETTINGS_STATE);
        let state = std::fs::read(&state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { api, state_path, state: tokio::sync::Mutex::new(state), scope: Scope::Settings }
    }

    /// One round over a group's Space: what changed here goes up, what
    /// changed there comes down. A file the server refuses (a routine that
    /// doesn't read) stays here, named in the log, until it changes.
    pub async fn sync_group(&self, dir: &Path) -> Result<Synced> {
        self.sync_whole(dir, "group Space").await
    }

    /// One round over an agent's settings files, the same way. A file the
    /// server refuses stays here as the agent left it, and why is in
    /// `Synced::refused`; one it can't delete comes back down.
    pub async fn sync_settings(&self, dir: &Path) -> Result<Synced> {
        self.sync_whole(dir, "settings").await
    }

    /// Bring one file of a group's Space here now, as `mafold space get`
    /// asks — a picture, video or sound a round leaves in Space. It is written
    /// and agreed as a round's download is, so from then on it is kept both
    /// ways like any file here: deleted here, it is deleted in Space. A file
    /// already here is left as it is.
    pub async fn fetch_group(&self, dir: &Path, path: &str) -> Result<Fetched> {
        let path = wire::normalize(path);
        wire::validate_path(&path).map_err(|e| anyhow::anyhow!("`{path}`: {e}"))?;
        // A round never brings one here, and would never look at it here.
        anyhow::ensure!(!path.split('/').any(|seg| seg.starts_with('.')), "`{path}`: a name starting with a dot stays in Space");
        let file = path.split('/').fold(dir.to_path_buf(), |p, seg| p.join(seg));
        // One at a time with every agent's round here, starting from what the
        // last one agreed (`sync_whole`).
        let mut s = self.state.lock().await;
        let _held = hold(dir.join(GROUP_LOCK)).await?;
        if file.is_file() {
            return Ok(Fetched { file, already: true });
        }
        if let Some(saved) = std::fs::read(&self.state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            *s = saved;
        }
        self.read_remote(&mut s).await?;
        let (rev, sha) = s.remote.get(&path).cloned().with_context(|| format!("`{path}` isn't in this group's Space"))?;
        let bytes = self.api.get(&path).await?;
        anyhow::ensure!(sha_hex(&bytes) == sha, "`{path}` changed in Space as it came down — ask for it again");
        write_atomic(&file, &bytes)?;
        s.known.insert(path, Known { rev, sha, size: bytes.len() as u64, mtime_ms: mtime_ms(&file) });
        self.save(&s)?;
        Ok(Fetched { file, already: false })
    }

    async fn sync_whole(&self, dir: &Path, what: &str) -> Result<Synced> {
        let mut s = self.state.lock().await;
        // Every agent on this computer in the group keeps this one folder: one
        // sync at a time, each starting from what the last one agreed — an
        // agent going by what IT last saw would take a file another agent just
        // brought down for new here, and put back what was deleted in Space.
        // (An agent's settings are its own, but two of its turns, or a second
        // daemon of it, may sync at once.)
        let _held = hold(dir.join(GROUP_LOCK)).await?;
        if let Some(saved) = std::fs::read(&self.state_path).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            *s = saved;
        }
        let mut out = Synced::default();
        self.read_remote(&mut s).await?;
        let steps = self.plan(&s, dir, "");
        self.run(&mut s, steps, &mut out).await?;
        self.prune_bases(&s);
        self.save(&s)?;
        if out.any() {
            println!("☁ {what}: {}", out.said());
        }
        Ok(out)
    }

    fn save(&self, s: &State) -> Result<()> {
        write_atomic(&self.state_path, &serde_json::to_vec_pretty(s)?)
    }

    /// What the log calls this sync.
    fn what(&self) -> &'static str {
        match self.scope {
            Scope::Memory => "memory",
            Scope::Group => "group Space",
            Scope::Settings => "settings",
        }
    }

    /// The agreed bytes of the text files this sync merges, one file per sha,
    /// beside the state file (`.mafold-space.json` → `.mafold-space-base/`):
    /// a dot folder, which no round takes for a file of the drive's.
    fn bases(&self) -> PathBuf {
        let stem = self.state_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        self.state_path.with_file_name(format!("{stem}-base"))
    }

    /// The agreed bytes kept for `sha`, if they are here and are still them.
    fn base(&self, sha: &str) -> Option<Vec<u8>> {
        std::fs::read(self.bases().join(sha)).ok().filter(|b| sha_hex(b) == sha)
    }

    /// Keep `bytes` as the agreed version of `path`, when it is text a round merges.
    fn keep_base(&self, path: &str, sha: &str, bytes: &[u8]) {
        let f = self.bases().join(sha);
        if merges(path, bytes.len() as u64) && !f.is_file() {
            let _ = write_atomic(&f, bytes);
        }
    }

    /// Kept bytes no agreed file is at any more go.
    fn prune_bases(&self, s: &State) {
        let Ok(dir) = std::fs::read_dir(self.bases()) else { return };
        let agreed: BTreeSet<&str> = s.known.values().map(|k| k.sha.as_str()).collect();
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // A write's temp file is a dotfile, and none of ours.
            if name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()) && !agreed.contains(name.as_str()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Bring `remote` up to the server's revision; returns whether the sync is on.
    async fn read_remote(&self, s: &mut State) -> Result<bool> {
        let since = (s.rev > 0).then_some(s.rev);
        let l: DriveListing = self.api.list(since).await?;
        if l.reset || since.is_none() {
            s.remote.clear();
        }
        for e in &l.entries {
            if self.scope == Scope::Memory && wire::area(&e.path) != Some(wire::AREA_MEMORY) {
                continue;
            }
            // Only settings files are ever brought here, whatever a server
            // from before the settings listing answers.
            if self.scope == Scope::Settings && !crate::settings::is_settings_path(&e.path) {
                continue;
            }
            match &e.sha {
                Some(sha) => {
                    s.remote.insert(e.path.clone(), (e.rev, sha.clone()));
                }
                None => {
                    s.remote.remove(&e.path);
                }
            }
        }
        for p in &l.removed {
            s.remote.remove(p);
        }
        s.rev = l.rev;
        Ok(self.scope != Scope::Memory || l.memory_sync)
    }

    /// One round over every memory folder this agent keeps.
    pub async fn sync(&self) -> Result<Synced> {
        self.sync_dirs(&workdirs(), memory_dir).await
    }

    pub(crate) async fn sync_dirs(&self, workdirs: &[String], dir_of: impl Fn(&str) -> PathBuf) -> Result<Synced> {
        let mut s = self.state.lock().await;
        let mut out = Synced::default();
        if !self.read_remote(&mut s).await? {
            // Off: what was agreed is forgotten, so switching it on again
            // starts from what is on each side — never deleting a file here
            // because the copy in Space was deleted while it was off.
            if !s.known.is_empty() || !s.refused.is_empty() {
                s.known.clear();
                s.refused.clear();
                self.save(&s)?;
            }
            return Ok(out);
        }
        for workdir in workdirs {
            let dir = dir_of(workdir);
            if !dir.is_dir() {
                continue;
            }
            let name = match s.names.get(workdir) {
                Some(n) => n.clone(),
                None => {
                    let taken: BTreeSet<String> = s.names.values().cloned().collect();
                    let n = folder_name(workdir, &taken);
                    s.names.insert(workdir.clone(), n.clone());
                    n
                }
            };
            let steps = self.plan(&s, &dir, &format!("{}/{name}/", wire::AREA_MEMORY));
            self.run(&mut s, steps, &mut out).await?;
        }
        self.prune_bases(&s);
        self.save(&s)?;
        if out.any() {
            println!("☁ memory: {}", out.said());
        }
        Ok(out)
    }

    /// Decide, file by file, without touching anything.
    fn plan(&self, s: &State, dir: &Path, prefix: &str) -> Vec<Step> {
        let mut local: BTreeMap<String, Local> = BTreeMap::new();
        for f in walk(dir) {
            let Ok(rel) = f.strip_prefix(dir) else { continue };
            let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            // Dotfiles and our own temp files are not memory.
            if parts.iter().any(|p| p.starts_with('.')) {
                continue;
            }
            let path = wire::normalize(&format!("{prefix}{}", parts.join("/")));
            let known = s.known.get(&path);
            let sha_size = match known {
                Some(k) if std::fs::metadata(&f).is_ok_and(|m| m.len() == k.size) && mtime_ms(&f) == k.mtime_ms => {
                    Some((k.sha.clone(), k.size))
                }
                _ => std::fs::read(&f).ok().map(|b| (sha_hex(&b), b.len() as u64)),
            };
            if let Some((sha, size)) = sha_size {
                local.insert(path, Local { sha, size, file: f });
            }
        }
        let file_of = |path: &str| {
            let mut p = dir.to_path_buf();
            for seg in path[prefix.len()..].split('/') {
                p.push(seg);
            }
            p
        };
        // A dotfile in the drive (a group folder's `.keep`) is never brought
        // here — and so must not read as "deleted here" either.
        let shown = |p: &&String| p.starts_with(prefix) && !p.split('/').any(|seg| seg.starts_with('.'));
        let paths: BTreeSet<&String> = local
            .keys()
            .chain(s.remote.keys().filter(shown))
            .chain(s.known.keys().filter(shown))
            .collect();
        let mut steps = Vec::new();
        for path in paths {
            let l = local.get(path);
            let r = s.remote.get(path);
            let k = s.known.get(path);
            let agree = |rev: i64, l: &Local| Known { rev, sha: l.sha.clone(), size: l.size, mtime_ms: mtime_ms(&l.file) };
            // Same bytes on both sides: agreed, whatever happened before.
            if let (Some(l), Some((rev, sha))) = (l, r) {
                if &l.sha == sha {
                    // A text file whose agreed bytes aren't kept yet (agreed
                    // by a cli from before they were): they are the ones here.
                    if merges(path, l.size) && !self.bases().join(sha).is_file() {
                        steps.push(Step::Seed { file: l.file.clone(), sha: sha.clone() });
                    }
                    if k.is_none_or(|k| k.sha != *sha || k.rev != *rev || k.mtime_ms != mtime_ms(&l.file)) {
                        steps.push(Step::Agree { path: path.clone(), k: agree(*rev, l) });
                    }
                    continue;
                }
            }
            if l.is_none() && r.is_none() {
                if k.is_some() {
                    steps.push(Step::Forget { path: path.clone() });
                }
                continue;
            }
            // Refused as it is: stays here until it changes.
            if let Some(l) = l {
                if s.refused.get(path) == Some(&l.sha) {
                    continue;
                }
            }
            let here_changed = match (l, k) {
                (Some(l), Some(k)) => l.sha != k.sha,
                (None, None) => false,
                _ => true,
            };
            let there_changed = match (r, k) {
                (Some((_, sha)), Some(k)) => *sha != k.sha,
                (None, None) => false,
                _ => true,
            };
            // A picture, video or sound of a group's that isn't here comes
            // down only when the agent asks for it (`fetch_group`): what would
            // bring it here below is skipped, and not being here never reads
            // as "deleted here". One that never was here is left in Space as
            // it is; one deleted here but changed in Space since stays there,
            // changed, and is forgotten here. One that is here, or was deleted
            // here with Space's copy untouched, goes on as any file does.
            if l.is_none() && there_changed && self.scope == Scope::Group && is_media(path) {
                if k.is_some() {
                    steps.push(Step::Forget { path: path.clone() });
                }
                continue;
            }
            let expected = r.map(|(rev, _)| *rev);
            match (here_changed, there_changed, l, r) {
                // Both changed a text file whose agreed bytes are kept here:
                // merged line by line, this side's lines winning where both
                // changed the same ones.
                (true, true, Some(l), Some((rev, sha)))
                    if k.is_some_and(|k| merges(path, l.size) && merges(path, k.size) && self.bases().join(&k.sha).is_file()) =>
                {
                    steps.push(Step::Merge {
                        path: path.clone(),
                        file: l.file.clone(),
                        base: k.map(|k| k.sha.clone()).unwrap_or_default(),
                        mine: l.sha.clone(),
                        theirs: sha.clone(),
                        rev: *rev,
                    })
                }
                // A change here wins (a both-sides edit of anything else
                // included: Space keeps the version it replaces in the file's
                // history).
                (true, _, Some(l), _) => steps.push(Step::Push {
                    path: path.clone(),
                    file: l.file.clone(),
                    sha: l.sha.clone(),
                    size: l.size,
                    expected,
                }),
                // Deleted here, untouched there: delete it there.
                (true, false, None, Some((rev, _))) => steps.push(Step::Delete { path: path.clone(), expected: *rev }),
                // Changed there (or deleted here but edited there): bring it here.
                (_, true, _, Some((rev, sha))) => {
                    steps.push(Step::Pull { path: path.clone(), file: file_of(path), sha: sha.clone(), rev: *rev })
                }
                // Deleted there, untouched here: delete it here.
                (false, true, Some(l), None) => steps.push(Step::Remove { path: path.clone(), file: l.file.clone() }),
                _ => {}
            }
        }
        steps
    }

    async fn run(&self, s: &mut State, steps: Vec<Step>, out: &mut Synced) -> Result<()> {
        let mut changes: Vec<(DriveChange, Option<(Known, PathBuf)>)> = Vec::new();
        for step in steps {
            match step {
                Step::Agree { path, k } => {
                    s.known.insert(path, k);
                }
                Step::Forget { path } => {
                    s.known.remove(&path);
                }
                Step::Pull { path, file, sha, rev } => {
                    let bytes = self.api.get(&path).await?;
                    anyhow::ensure!(sha_hex(&bytes) == sha, "memory: `{path}` arrived corrupted");
                    write_atomic(&file, &bytes)?;
                    self.keep_base(&path, &sha, &bytes);
                    s.known.insert(path, Known { rev, sha, size: bytes.len() as u64, mtime_ms: mtime_ms(&file) });
                    out.down += 1;
                }
                Step::Seed { file, sha } => {
                    if let Ok(bytes) = std::fs::read(&file) {
                        if sha_hex(&bytes) == sha {
                            let _ = write_atomic(&self.bases().join(&sha), &bytes);
                        }
                    }
                }
                Step::Merge { path, file, base, mine, theirs, rev } => {
                    let there = self.api.get(&path).await?;
                    // Changed again here or in Space since the listing: the
                    // next round decides again.
                    let Ok(here) = std::fs::read(&file) else { continue };
                    if sha_hex(&there) != theirs || sha_hex(&here) != mine {
                        continue;
                    }
                    let merged = match (self.base(&base), std::str::from_utf8(&here), std::str::from_utf8(&there)) {
                        (Some(was), Ok(h), Ok(t)) => std::str::from_utf8(&was).ok().map(|w| merge3::merge3(w, h, t)),
                        _ => None,
                    };
                    // Not text after all: this computer's version goes up whole.
                    let (bytes, clashes) = match merged {
                        Some(m) => {
                            out.merged += 1;
                            (m.text.into_bytes(), m.clashes)
                        }
                        None => (here.clone(), 0),
                    };
                    if bytes == there {
                        // Space's version already holds this side's changes.
                        write_atomic(&file, &there)?;
                        self.keep_base(&path, &theirs, &there);
                        s.known.insert(path, Known { rev, sha: theirs, size: there.len() as u64, mtime_ms: mtime_ms(&file) });
                        out.down += 1;
                        continue;
                    }
                    if clashes > 0 {
                        println!(
                            "☁ {}: `{path}` — both sides changed the same lines in {clashes} {}: this computer's are kept, and Space's version stays in the file's history",
                            self.what(),
                            if clashes == 1 { "place" } else { "places" }
                        );
                    }
                    if bytes != here {
                        write_atomic(&file, &bytes)?;
                    }
                    let sha = sha_hex(&bytes);
                    let k = Known { rev: 0, sha: sha.clone(), size: bytes.len() as u64, mtime_ms: mtime_ms(&file) };
                    changes.push((DriveChange { path, sha: Some(sha), expected_rev: Some(rev), mime: None }, Some((k, file))));
                }
                Step::Remove { path, file } => {
                    let _ = std::fs::remove_file(&file);
                    s.known.remove(&path);
                    out.deleted_here += 1;
                }
                Step::Delete { path, expected } => {
                    changes.push((DriveChange { path, sha: None, expected_rev: Some(expected), mime: None }, None));
                }
                Step::Push { path, file, sha, size, expected } => {
                    let fits = match self.scope {
                        Scope::Settings => crate::settings::is_settings_path(&path),
                        _ => wire::validate_path(&path).is_ok(),
                    };
                    if !fits || size > super::MAX_FILE_BYTES {
                        if self.scope == Scope::Settings {
                            out.refused.push(if fits {
                                format!("{path}: too big to be a settings file")
                            } else {
                                format!(
                                    "{path}: not a settings file — only mafold.toml, prompt.md and people/<person id>/mafold.toml are kept; it stays on this computer"
                                )
                            });
                        }
                        s.refused.insert(path, sha);
                        out.kept_here += 1;
                        continue;
                    }
                    let k = Known { rev: 0, sha: sha.clone(), size, mtime_ms: mtime_ms(&file) };
                    changes.push((DriveChange { path, sha: Some(sha), expected_rev: expected, mime: None }, Some((k, file))));
                }
            }
        }
        // A group's routines are read when they land, and one that doesn't
        // read refuses its whole commit: one file a commit there, so it holds
        // up only itself. Settings files are read the same way.
        let batch_size = if self.scope == Scope::Memory { BATCH } else { 1 };
        for batch in changes.chunks(batch_size) {
            self.push_batch(s, batch, out).await?;
        }
        Ok(())
    }

    /// Upload what the server lacks, then commit the batch all at once.
    async fn push_batch(&self, s: &mut State, batch: &[(DriveChange, Option<(Known, PathBuf)>)], out: &mut Synced) -> Result<()> {
        let shas: Vec<String> = batch.iter().filter_map(|(c, _)| c.sha.clone()).collect();
        let have: BTreeSet<String> = if shas.is_empty() { BTreeSet::new() } else { self.api.have(&shas).await?.into_iter().collect() };
        let mut ready = Vec::new();
        let mut sent = BTreeSet::new();
        for (c, k) in batch {
            if let (Some(sha), Some((_, file))) = (&c.sha, k) {
                if !have.contains(sha) && !sent.contains(sha) {
                    let bytes = match std::fs::read(file) {
                        Ok(b) if sha_hex(&b) == *sha => b,
                        // Changed again since we looked: next round.
                        _ => continue,
                    };
                    match self.api.upload(&bytes).await {
                        Ok(_) => {
                            sent.insert(sha.clone());
                        }
                        Err(e) if format!("{e:#}").contains(HOLDS_SECRET) => {
                            if self.scope == Scope::Settings {
                                out.refused.push(format!("{}: holds what looks like a key or password, so it stays on this computer", c.path));
                            }
                            s.refused.insert(c.path.clone(), sha.clone());
                            out.kept_here += 1;
                            continue;
                        }
                        // The server answered no to the upload itself.
                        Err(e) if self.scope == Scope::Settings && verdict(&e).is_some() => {
                            out.refused.push(said_of(&c.path, &e));
                            s.refused.insert(c.path.clone(), sha.clone());
                            out.kept_here += 1;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            ready.push((c.clone(), k.clone()));
        }
        if ready.is_empty() {
            return Ok(());
        }
        let r = match self.api.commit(ready.iter().map(|(c, _)| c.clone()).collect()).await {
            Ok(r) => r,
            // The server read the file and said no (`scheduled/x.toml:
            // \`message\` is missing`): it stays here as it is.
            Err(e) if self.scope == Scope::Group => {
                eprintln!("group Space: {} not taken — {}", ready.iter().map(|(c, _)| c.path.as_str()).collect::<Vec<_>>().join(", "), crate::logfile::one_line(&format!("{e:#}")));
                for (c, _) in &ready {
                    if let Some(sha) = &c.sha {
                        s.refused.insert(c.path.clone(), sha.clone());
                        out.kept_here += 1;
                    }
                }
                return Ok(());
            }
            // A settings file the server read and said no to: it stays here as
            // the agent left it, and why goes back to the agent. One it won't
            // delete is brought back down next round. Anything short of an
            // answer (the network) is tried again next round instead.
            Err(e) if self.scope == Scope::Settings && verdict(&e).is_some() => {
                for (c, _) in &ready {
                    eprintln!("settings: {} not taken — {}", c.path, crate::logfile::one_line(&format!("{e:#}")));
                    out.refused.push(said_of(&c.path, &e));
                    match &c.sha {
                        Some(sha) => {
                            s.refused.insert(c.path.clone(), sha.clone());
                            out.kept_here += 1;
                        }
                        None => {
                            s.known.remove(&c.path);
                        }
                    }
                }
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if !r.applied {
            // Someone changed one of these meanwhile: the next round re-reads
            // and decides again with what is there now.
            return Ok(());
        }
        for (c, k) in ready {
            match (c.sha, k) {
                (Some(sha), Some((mut k, file))) => {
                    k.rev = r.rev;
                    // What went up is what both sides now agree on.
                    if merges(&c.path, k.size) {
                        if let Some(b) = std::fs::read(&file).ok().filter(|b| sha_hex(b) == sha) {
                            self.keep_base(&c.path, &sha, &b);
                        }
                    }
                    s.remote.insert(c.path.clone(), (r.rev, sha));
                    s.refused.remove(&c.path);
                    s.known.insert(c.path, k);
                    out.up += 1;
                }
                _ => {
                    s.remote.remove(&c.path);
                    s.known.remove(&c.path);
                    out.deleted_there += 1;
                }
            }
        }
        Ok(())
    }
}

/// The server's answer, when `e` is one (`{ok:false}`), in its own words —
/// not a request that never got there.
fn verdict(e: &anyhow::Error) -> Option<String> {
    match e.downcast_ref::<mafold_core::RpcError>() {
        Some(re @ mafold_core::RpcError::Api(_)) => Some(re.to_string()),
        _ => None,
    }
}

/// `<path>: <reason>` — the server names the file itself; one that didn't
/// gets it put in front.
fn said_of(path: &str, e: &anyhow::Error) -> String {
    let said = verdict(e).unwrap_or_else(|| format!("{e:#}"));
    if said.starts_with(path) { said } else { format!("{path}: {said}") }
}
