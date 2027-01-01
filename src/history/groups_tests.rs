use super::*;
use crate::history::codex::tests::Dir;
use serde_json::json;

fn db(path: PathBuf, sql: &str) {
    Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

const TABLES: &str = "
    CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL);
    CREATE TABLE project_roots (project_id TEXT, position INTEGER, path TEXT);
    CREATE TABLE thread_sections (id TEXT PRIMARY KEY, name TEXT NOT NULL);
    CREATE TABLE threads (id TEXT PRIMARY KEY, project_id TEXT, thread_section_id TEXT);";

fn name(g: &Groups, chat: &str, cwd: &str) -> String {
    g.of(chat, cwd).map(|g| g.name).unwrap_or_default()
}

/// The card ops picked from, row by row.
#[test]
fn as_codex_has_them() {
    let d = Dir::new("groups");
    db(d.0.join("state_4.sqlite"), "CREATE TABLE threads (id TEXT);");
    db(d.0.join("state_5.sqlite"), &format!("{TABLES}
        INSERT INTO projects VALUES ('p1','Shop'), ('p2','Admin'), ('p3','Desktop');
        INSERT INTO project_roots VALUES ('p1',0,'/w/shop-site'), ('p2',0,'/w/admin/'), ('p2',1,'/else/tools'), ('p3',0,'/w');
        INSERT INTO thread_sections VALUES ('s1','Launch'), ('{PINNED}','Pinned');
        INSERT INTO threads VALUES ('post',NULL,'s1'), ('price','p2','s1'), ('pin',NULL,'{PINNED}'), ('moved','p2',NULL);"));
    let g = Groups::read(&d.0);
    for (chat, cwd, want) in [
        ("post", "/w/shop-site", "Launch"),
        ("price", "/w/admin/web", "Launch"),
        ("cart", "/w/shop-site", "Shop"),
        ("code", "/w/shop-site/web", "Shop"),
        ("mail", "/w/admin/web", "Admin"),
        ("tool", "/else/tools", "Admin"),
        ("moved", "/w/shop-site", "Admin"),
        ("pin", "/w/shop-site", "Shop"),
        ("desk", "/w", "Desktop"),
        ("other", "/w/garden", "garden"),
        ("like", "/w/shop-site-2", "shop-site-2"),
        ("trip", "/Users/ada/Documents/Codex/2026-11-03/plan-a-trip", ""),
        ("docs", "/Users/ada/Documents/Codex/notes", "notes"),
        ("nowhere", "", ""),
    ] {
        assert_eq!(name(&g, chat, cwd), want, "{chat} in {cwd}");
    }
    let tree = format!("{}/worktrees/3f2a", d.0.display());
    assert_eq!(name(&g, "t", &format!("{tree}/shop-site/web")), "Shop");
    assert_eq!(name(&g, "t", &format!("{tree}/bike")), "bike");
    let key = |cwd: &str| g.of("x", cwd).unwrap().key;
    assert_ne!(key("/a/web"), key("/b/web"), "one name, two folders");
    assert_eq!(key("/a/web"), key(r"\a\web\"));
    assert_eq!(key("/a/web").len(), 16);
}

/// Chats put in a project before the database knew of projects: the app's
/// settings have them, in its database or, older, its file.
#[test]
fn as_the_app_has_them() {
    let settings = json!({
        "app-server-project-id-by-legacy-project-id-by-host": { "local:/x": { "local-1": "p1" } },
        "local-projects": {
            "local-1": { "name": "Old name", "rootPaths": ["/w/shop-site"] },
            "local-2": { "name": "Garden", "rootPaths": ["/w/g", "/w/seeds"] },
        },
        "thread-project-assignments": { "a": { "projectId": "local-1" }, "b": { "projectId": "local-2" }, "c": { "projectId": "gone" } },
        "projectless-thread-ids": ["n"],
    });
    for file in [true, false] {
        let d = Dir::new(if file { "app-json" } else { "app-db" });
        db(d.0.join("state_5.sqlite"), &format!("{TABLES}
            INSERT INTO projects VALUES ('p1','Shop'); INSERT INTO project_roots VALUES ('p1',0,'/w/shop-site');"));
        if file {
            std::fs::write(d.0.join(".codex-global-state.json"), settings.to_string()).unwrap();
        } else {
            let p = d.0.join(".codex-global-state.sqlite");
            db(p.clone(), "CREATE TABLE settings (scope TEXT, key TEXT, value TEXT);");
            for (k, v) in settings.as_object().unwrap() {
                Connection::open(&p).unwrap().execute("INSERT INTO settings VALUES ('global', ?1, ?2)", [k, &v.to_string()]).unwrap();
            }
        }
        let g = Groups::read(&d.0);
        let all = [("a", "/else"), ("b", "/else"), ("x", "/w/seeds/beds"), ("x", "/w/shop-site"), ("c", "/w/other"), ("n", "/w/shop-site")];
        assert_eq!(all.map(|(chat, cwd)| name(&g, chat, cwd)), ["Shop", "Garden", "Garden", "Shop", "other", ""], "file: {file}");
    }
}

/// No database at all, or one that is no database: the folder is left.
#[test]
fn without_any_of_it_the_folder() {
    let d = Dir::new("groups-none");
    assert_eq!(name(&Groups::read(&d.0), "a", "/w/bike-shop"), "bike-shop");
    std::fs::write(d.0.join("state_5.sqlite"), "not a database").unwrap();
    std::fs::write(d.0.join(".codex-global-state.json"), "{").unwrap();
    assert_eq!(name(&Groups::read(&d.0), "a", "/w/bike-shop"), "bike-shop");
}

/// Codex has its database open and is writing to it.
#[test]
fn while_codex_is_writing() {
    let d = Dir::new("groups-live");
    let codex = Connection::open(d.0.join("state_5.sqlite")).unwrap();
    codex.execute_batch(&format!("PRAGMA journal_mode = WAL; {TABLES}
        INSERT INTO projects VALUES ('p1','Shop'); INSERT INTO project_roots VALUES ('p1',0,'/w/s');
        BEGIN IMMEDIATE; INSERT INTO projects VALUES ('p2','Half');")).unwrap();
    assert_eq!(name(&Groups::read(&d.0), "a", "/w/s"), "Shop");
    codex.execute_batch("COMMIT").unwrap();
}
