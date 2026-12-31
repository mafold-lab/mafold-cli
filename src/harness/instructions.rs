//! What a Claude Code agent reads before it starts, read for a Mafold
//! Harness one too (ops 12-19 «Steps 1–3 in one PR»): the project's
//! instructions — `CLAUDE.md`, `CLAUDE.local.md` and `AGENTS.md` from the
//! working folder up to the root, and the user's own `~/.claude/CLAUDE.md` —
//! and the agent's memory, the folder Claude Code keeps for this project
//! (`~/.claude/projects/<project>/memory`), read and written IN PLACE: an
//! agent moved between the two harnesses keeps one memory, not two copies
//! drifting apart.
//!
//! Only on the owner's circle's turns, as the computer is (`mount.guest`):
//! what the owner wrote for himself is not a guest's to read.

use mafold_harness::{HarnessPlugin, TurnCtx};
use std::path::{Path, PathBuf};

/// One instructions file, at most — a file past it is cut, and says so.
const FILE_CHARS: usize = 40_000;

/// All the instructions files together, at most: the nearest ones win.
const ALL_CHARS: usize = 120_000;

/// The memory's index, at most — Claude Code's own cut (24.4 KB).
const INDEX_BYTES: usize = 25_000;

/// The files read in each folder, in this order.
const NAMES: &[&str] = &["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md"];

pub struct Instructions {
    /// `(path, what it says)`, the user's own first, then from the root down
    /// to the working folder — the nearest last, as Claude Code orders them.
    files: Vec<(PathBuf, String)>,
    /// The memory folder, and its index when it has one.
    memory: Option<(PathBuf, Option<String>)>,
}

impl Instructions {
    /// Everything there is for `workdir`; `env` is the turn's (a
    /// `CLAUDE_CONFIG_DIR` in it moves `~/.claude`).
    pub fn read(workdir: &Path, env: &[(String, String)]) -> Self {
        let config = claude_dir(env);
        let mut seen: Vec<String> = Vec::new();
        let mut files = Vec::new();
        let mut take = |path: PathBuf| {
            let Ok(text) = std::fs::read_to_string(&path) else { return };
            let text = text.trim().to_string();
            // The same words twice (an AGENTS.md symlinked to CLAUDE.md) once.
            if text.is_empty() || seen.contains(&text) {
                return;
            }
            seen.push(text.clone());
            files.push((path, clip(&text, FILE_CHARS)));
        };
        if let Some(c) = &config {
            take(c.join("CLAUDE.md"));
        }
        let mut dirs: Vec<&Path> = workdir.ancestors().collect();
        dirs.reverse();
        for dir in dirs {
            for name in NAMES {
                take(dir.join(name));
            }
        }
        // Over the total: the farthest go first.
        while files.iter().map(|(_, t)| t.len()).sum::<usize>() > ALL_CHARS && files.len() > 1 {
            files.remove(0);
        }
        let memory = config.and_then(|c| memory_dir(&c, workdir)).map(|dir| {
            let index = std::fs::read_to_string(dir.join("MEMORY.md")).ok().map(|t| index_cut(&t));
            (dir, index)
        });
        Instructions { files, memory }
    }

    /// The memory folder, for `Read`/`Write`/`Edit` to reach.
    pub fn memory_folder(&self) -> Option<PathBuf> {
        self.memory.as_ref().map(|(d, _)| d.clone())
    }

    /// The instructions files alone: a subagent works by them, and the memory
    /// is the main agent's to keep.
    pub fn files_only(&self) -> Self {
        Instructions { files: self.files.clone(), memory: None }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.memory.is_none()
    }
}

/// `~/.claude`, or where `CLAUDE_CONFIG_DIR` moves it.
fn claude_dir(env: &[(String, String)]) -> Option<PathBuf> {
    let set = env
        .iter()
        .rev()
        .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok())
        .filter(|v| !v.trim().is_empty());
    set.map(PathBuf::from).or_else(|| crate::platform::home_dir().map(|h| h.join(".claude")))
}

/// Claude Code's name for a project's folder under `projects/`: its path,
/// every character but a letter or digit a `-` (`/root/mafold` → `-root-mafold`).
pub fn project_key(dir: &Path) -> String {
    dir.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// The memory folder Claude Code keeps for `workdir`: under the folder's own
/// key, else under its repository's (a subfolder of a checkout shares it).
fn memory_dir(config: &Path, workdir: &Path) -> Option<PathBuf> {
    let repo = workdir.ancestors().find(|d| d.join(".git").exists());
    [Some(workdir), repo]
        .into_iter()
        .flatten()
        .map(|d| config.join("projects").join(project_key(d)).join("memory"))
        .find(|m| m.is_dir())
}

/// At most `n` characters of `text`, saying when it was cut.
fn clip(text: &str, n: usize) -> String {
    if text.chars().count() <= n {
        return text.to_string();
    }
    let kept: String = text.chars().take(n).collect();
    format!("{kept}\n\n…(cut here: the file goes on — `Read` it for the rest)")
}

/// The index up to [`INDEX_BYTES`], whole lines, saying what was left out.
fn index_cut(text: &str) -> String {
    if text.len() <= INDEX_BYTES {
        return text.trim().to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = String::new();
    let mut n = 0;
    for l in &lines {
        if kept.len() + l.len() + 1 > INDEX_BYTES {
            break;
        }
        kept.push_str(l);
        kept.push('\n');
        n += 1;
    }
    format!(
        "{}\n\n> WARNING: MEMORY.md is {:.1}KB (limit: {:.1}KB) — only {n} of {} lines were loaded. Keep index entries to one line; move detail into topic files.",
        kept.trim_end(),
        text.len() as f64 / 1024.0,
        INDEX_BYTES as f64 / 1024.0,
        lines.len()
    )
}

#[async_trait::async_trait]
impl HarnessPlugin for Instructions {
    fn id(&self) -> &'static str {
        "instructions"
    }

    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        let mut out = Vec::new();
        if !self.files.is_empty() {
            let mut s = String::from(
                "## Instructions\nWhat the owner and the project wrote down for whoever works here. These instructions \
                 OVERRIDE any default behaviour, and you follow them exactly as written; where two disagree, the one \
                 nearer the working folder wins.\n",
            );
            for (path, text) in &self.files {
                s.push_str(&format!("\nContents of {}:\n\n{text}\n", path.display()));
            }
            out.push(s);
        }
        if let Some((dir, index)) = &self.memory {
            let mut s = format!(
                "## Your memory\nYou keep a memory across conversations in `{dir}` — the same folder you keep when you \
                 run on Claude Code. `Read`, `Write` and `Edit` reach it by its absolute path. Each memory is one file \
                 holding one fact, with frontmatter (`name`, `description`, `metadata: type` = user | feedback | project | \
                 reference); `MEMORY.md` is the index, one line per memory. When you learn something worth keeping — \
                 how the owner wants you to work, a correction, a pitfall, a project fact the code doesn't record — \
                 write it there (update an existing file rather than add a duplicate) and add its line to the index. \
                 What you find there is background, true when it was written: check a file, function or flag still \
                 exists before you rely on it.\n",
                dir = dir.display()
            );
            match index {
                Some(i) if !i.is_empty() => s.push_str(&format!("\nContents of {}:\n\n{i}\n", dir.join("MEMORY.md").display())),
                _ => s.push_str("\nThe index is empty so far.\n"),
            }
            out.push(s);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mafold-instructions-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_nearest_instructions_come_last_and_the_memory_is_found() {
        let root = folder("read");
        let config = root.join("claude");
        let repo = root.join("repo");
        let work = repo.join("sub");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("CLAUDE.md"), "mine").unwrap();
        std::fs::write(repo.join("CLAUDE.md"), "the repo's").unwrap();
        std::fs::write(repo.join("AGENTS.md"), "the repo's").unwrap();
        std::fs::write(work.join("AGENTS.md"), "the sub's").unwrap();
        let mem = config.join("projects").join(project_key(&repo)).join("memory");
        std::fs::create_dir_all(&mem).unwrap();
        std::fs::write(mem.join("MEMORY.md"), "- [a](a.md) — a hook").unwrap();

        let env = vec![("CLAUDE_CONFIG_DIR".to_string(), config.to_string_lossy().into_owned())];
        let got = Instructions::read(&work, &env);
        let said: Vec<&str> = got.files.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(said, ["mine", "the repo's", "the sub's"], "the user's first, the same words once, the nearest last");
        assert_eq!(got.memory_folder(), Some(mem.clone()), "a subfolder shares its repository's memory");
        let prompt = got.prompt_sections(&TurnCtx::default()).join("\n");
        assert!(prompt.contains("- [a](a.md) — a hook") && prompt.contains(&mem.display().to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_written_is_nothing_said() {
        let root = folder("none");
        let env = vec![("CLAUDE_CONFIG_DIR".to_string(), root.join("claude").to_string_lossy().into_owned())];
        let got = Instructions::read(&root, &env);
        assert!(got.files.iter().all(|(p, _)| !p.starts_with(&root)));
        assert!(got.memory.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_long_index_is_cut_on_a_line() {
        let text: String = (0..3000).map(|i| format!("- [m{i}](m{i}.md) — hook {i}\n")).collect();
        let cut = index_cut(&text);
        assert!(cut.len() < INDEX_BYTES + 300);
        assert!(cut.contains("- [m0](m0.md)") && !cut.contains("- [m2999]") && cut.contains("WARNING"));
    }

    #[test]
    fn claude_codes_project_key() {
        assert_eq!(project_key(Path::new("/root/mafold")), "-root-mafold");
        assert_eq!(project_key(Path::new("/Users/ops/Desktop/mafold")), "-Users-ops-Desktop-mafold");
    }
}
