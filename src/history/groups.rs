//! Which of Codex's own groups a chat is in, so that what stood together there
//! stacks together here under the same name (ops 01-01, «Same as Codex»).
//!
//! Codex has two kinds: a section, the person's own group in the sidebar, which
//! takes chats from any project; and a project, a name over one or more
//! folders. Both are tables of its state database (`state_<n>.sqlite`; the
//! highest n is the one in use). Which project a chat was put in is a column
//! there, or, for chats older than that column, a setting of the app's
//! (`.codex-global-state.sqlite`, before that a `.json`). Most chats have
//! neither: they are their folder's.
//!
//! Every read may come up empty (no app, an older Codex, a table that isn't
//! there yet). What is left then is the folder.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Codex files its pinned chats as a section too. Pinning says where a chat
/// shows, not what it is about.
const PINNED: &str = "01984de2-8f74-7c91-a3b2-5c5e937cf318";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Tells two groups of one name apart. Says nothing of the folder it is.
    pub key: String,
    pub name: String,
}

impl Group {
    fn new(kind: &str, id: &str, name: &str) -> Self {
        let key = Sha256::digest(format!("{kind}:{id}")).iter().take(8).map(|b| format!("{b:02x}")).collect();
        Group { key, name: name.trim().to_string() }
    }
}

#[derive(Debug, Default)]
pub struct Groups {
    /// The person's home folder: a chat in it is about no folder.
    user: String,
    /// Codex's own folder, where its worktrees are.
    codex: String,
    /// Chat → its section.
    section: HashMap<String, Group>,
    /// Chat → the project it was put in.
    put: HashMap<String, Group>,
    /// A project's folder → the project.
    roots: Vec<(String, Group)>,
    /// Chats started outside any project.
    none: HashSet<String>,
}

impl Groups {
    pub fn read(home: &Path) -> Self {
        let user = crate::platform::home_dir().map(|h| flat(&h.to_string_lossy())).unwrap_or_default();
        let mut g = Groups { user, codex: flat(&home.to_string_lossy()), ..Default::default() };
        let mut projects: HashMap<String, Group> = HashMap::new();
        if let Some(db) = state_db(home).and_then(|p| open(&p)) {
            for [id, name] in rows(&db, "SELECT id, name FROM projects") {
                projects.insert(id.clone(), Group::new("project", &id, &name));
            }
            for [id, path] in rows(&db, "SELECT project_id, path FROM project_roots ORDER BY project_id, position") {
                g.roots.extend(projects.get(&id).map(|p| (flat(&path), p.clone())));
            }
            for [chat, id] in rows(&db, "SELECT id, project_id FROM threads WHERE project_id IS NOT NULL") {
                g.put.extend(projects.get(&id).map(|p| (chat, p.clone())));
            }
            for [chat, id, name] in rows(
                &db,
                "SELECT t.id, s.id, s.name FROM threads t JOIN thread_sections s ON s.id = t.thread_section_id",
            ) {
                if id != PINNED {
                    g.section.insert(chat, Group::new("section", &id, &name));
                }
            }
        }
        g.read_app(&App::open(home), projects);
        // No name, nothing to call the stack.
        g.section.retain(|_, x| !x.name.is_empty());
        g.put.retain(|_, x| !x.name.is_empty());
        g.roots.retain(|(path, x)| !path.is_empty() && !x.name.is_empty());
        g
    }

    /// What the desktop app keeps: its projects under ids of its own, until the
    /// database has them, and the chats put in one before that.
    fn read_app(&mut self, app: &App, mut projects: HashMap<String, Group>) {
        let moved = app.get("app-server-project-id-by-legacy-project-id-by-host");
        for (old, new) in moved.as_object().into_iter().flatten().filter_map(|(_, m)| m.as_object()).flatten() {
            if let Some(p) = new.as_str().and_then(|n| projects.get(n)).cloned() {
                projects.insert(old.clone(), p);
            }
        }
        let local = app.get("local-projects");
        for (id, p) in local.as_object().into_iter().flatten() {
            if projects.contains_key(id) {
                continue;
            }
            let project = Group::new("project", id, p["name"].as_str().unwrap_or(""));
            let paths = p["rootPaths"].as_array().into_iter().flatten().filter_map(Value::as_str);
            self.roots.extend(paths.map(|r| (flat(r), project.clone())));
            projects.insert(id.clone(), project);
        }
        let put = app.get("thread-project-assignments");
        for (chat, to) in put.as_object().into_iter().flatten() {
            if let (false, Some(p)) = (self.put.contains_key(chat), to["projectId"].as_str().and_then(|id| projects.get(id))) {
                self.put.insert(chat.clone(), p.clone());
            }
        }
        self.none = app.get("projectless-thread-ids").as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    }

    /// The group of a chat that ran in `cwd`; None for one about nothing in
    /// particular.
    pub fn of(&self, chat: &str, cwd: &str) -> Option<Group> {
        if let Some(g) = self.section.get(chat).or_else(|| self.put.get(chat)) {
            return Some(g.clone());
        }
        let cwd = flat(cwd);
        if cwd.is_empty() || cwd == self.user || self.none.contains(chat) || projectless(&cwd) {
            return None;
        }
        // A worktree Codex made: `worktrees/<id>/<repo>/…`. It is the repo's.
        if let Some(repo) = cwd.strip_prefix(&format!("{}/worktrees/", self.codex)).and_then(|r| r.split('/').nth(1)) {
            let of_repo = self.roots.iter().find(|(path, _)| last(path) == repo);
            return Some(of_repo.map_or_else(|| Group::new("repo", repo, repo), |(_, p)| p.clone()));
        }
        if let Some((_, p)) = self.roots.iter().find(|(path, _)| *path == cwd) {
            return Some(p.clone());
        }
        // Inside a project's folder is the project's, the nearest one's. Not if
        // that folder holds other projects: then it is where things are kept
        // (a Desktop), and what is beside them in it is something else.
        let holds = |a: &str| self.roots.iter().any(|(b, _)| within(b, a));
        let near = self.roots.iter().filter(|(path, _)| within(&cwd, path) && !holds(path)).max_by_key(|(path, _)| path.len());
        Some(near.map_or_else(|| Group::new("folder", &cwd, last(&cwd)), |(_, p)| p.clone())).filter(|g| !g.name.is_empty())
    }
}

/// One way to write a path, whoever wrote it: `/` between, none at the end.
fn flat(path: &str) -> String {
    path.trim_start_matches(r"\\?\").replace('\\', "/").trim_end_matches('/').to_string()
}

fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

fn within(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// A chat started with no project gets a folder of its own from the app:
/// `Documents/Codex/2026-11-03/<words>`.
fn projectless(cwd: &str) -> bool {
    let day = cwd.split_once("/Documents/Codex/").map(|(_, r)| r.split('/').next().unwrap_or(""));
    day.is_some_and(|d| d.len() == 10 && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }))
}

fn state_db(home: &Path) -> Option<PathBuf> {
    let dir = std::env::var("CODEX_SQLITE_HOME").ok().filter(|d| !d.is_empty()).map_or_else(|| home.to_path_buf(), PathBuf::from);
    let n = |p: &PathBuf| p.file_name()?.to_str()?.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse::<u32>().ok();
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    all.filter_map(|p| Some((n(&p)?, p))).max().map(|(_, p)| p)
}

/// To read, never to write: Codex may have it open.
fn open(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    db.busy_timeout(Duration::from_secs(2)).ok()?;
    Some(db)
}

fn rows<const N: usize>(db: &Connection, sql: &str) -> Vec<[String; N]> {
    let read = || -> rusqlite::Result<Vec<[String; N]>> {
        let mut q = db.prepare(sql)?;
        let all = q.query_map([], |r| {
            let mut out = std::array::from_fn(|_| String::new());
            for (i, o) in out.iter_mut().enumerate() {
                *o = r.get::<_, Option<String>>(i)?.unwrap_or_default();
            }
            Ok(out)
        })?;
        all.collect()
    };
    // A table or a column this Codex hasn't got: there are no such groups.
    read().unwrap_or_default()
}

/// The desktop app's settings.
struct App {
    db: Option<Connection>,
    /// Where they were before the database.
    json: Value,
}

impl App {
    fn open(home: &Path) -> Self {
        let db = open(&home.join(".codex-global-state.sqlite"));
        let json = match db {
            Some(_) => Value::Null,
            None => std::fs::read(home.join(".codex-global-state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
        };
        App { db, json }
    }

    fn get(&self, key: &str) -> Value {
        let Some(db) = &self.db else { return self.json[key].clone() };
        let found: Option<String> = db.query_row("SELECT value FROM settings WHERE scope = 'global' AND key = ?1", [key], |r| r.get(0)).ok();
        found.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "groups_tests.rs"]
mod tests;
