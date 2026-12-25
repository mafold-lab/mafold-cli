//! `mafold plugins` — the plugins of an agent's TypeScript loop, managed where
//! they live: `[run] plugins` in its `mafold.toml` (ops 12-19 «plugin 等等的管理
//! 第一性是通过cli或配置文件来修改»). This edits that one line on this computer,
//! the way editing the file by hand would; it goes up with the agent's next turn.
//!
//! A row is `<id> = { on, npm?, from?, about? }`. The loop writes `from` and
//! `about` for what it loaded; `npm` marks one added here, which the loop loads
//! beside its file's own (`harness::ts_loop` facts `plugins_added`).

use anyhow::{bail, Context, Result};
use clap::Subcommand;

use crate::harness::ts_loop::{self, npm_spec_ok, plugin_on, plugins_table, settings_file, with_plugins};

#[derive(Subcommand, Debug, PartialEq)]
pub enum PluginsCmd {
    /// What is listed, on or off, and where each came from (the default).
    List,
    /// An npm plugin the loop loads beside its file's own, from the next
    /// reply on: `mafold plugins add mafold-plugin-x@^1`. Fetched now with
    /// `npm install --ignore-scripts` and opened once to see that it loads;
    /// one that doesn't isn't added.
    Add { spec: String },
    /// Take out one `add` put there. A plugin the harness file names is
    /// switched off instead (or taken out of the file).
    Remove { id: String },
    /// Set it up again from the next reply on.
    On { id: String },
    /// Not set up from the next reply on; it stays listed.
    Off { id: String },
}

/// `harness`: what the server says this agent runs on, when it was asked.
pub async fn run(cmd: PluginsCmd, agent: &str, harness: Option<String>) -> Result<()> {
    let (_, path) = settings_file(agent, None).map_err(anyhow::Error::msg)?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let place = place_of(&text, harness, crate::supervisor::runs_as(agent));
    if cmd == PluginsCmd::List {
        print!("{}", list(&text).map_err(anyhow::Error::msg)?);
        if let Err(why) = place.loop_folder(agent) {
            println!("· none of them load: {why}");
        }
        return Ok(());
    }
    let (next, mut said) = edit(&text, &cmd)?;
    if let PluginsCmd::Add { spec } = &cmd {
        let spec = spec.trim();
        let folder = place.loop_folder(agent).map_err(|why| anyhow::anyhow!("not added: {why}"))?;
        let id = ts_loop::check_plugin(agent, &folder, spec).await.map_err(|why| anyhow::anyhow!("not added, {spec} doesn't load: {why}"))?;
        said.push_str(&format!(" (plugin `{id}`)"));
    }
    if next != text {
        std::fs::write(&path, next).with_context(|| format!("couldn't write {}", path.display()))?;
    }
    println!("{said}");
    println!("· {} — goes up with @{agent}'s next turn", path.display());
    Ok(())
}

/// What an agent runs on and in which folder, as far as this computer knows.
#[derive(Debug, Default, PartialEq)]
struct Place {
    harness: Option<String>,
    folder: Option<String>,
}

/// The server's word on the harness first, then the file's, then the
/// daemon's row; the folder is the file's `cwd`, else the daemon's own.
fn place_of(text: &str, harness: Option<String>, daemon: Option<(Option<String>, String)>) -> Place {
    let doc = text.parse::<toml::Value>().ok();
    let run = |k: &str| doc.as_ref()?.get("run")?.get(k)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let (row_harness, row_folder) = daemon.map_or((None, None), |(h, w)| (h, Some(w)));
    Place {
        harness: harness.filter(|h| !h.is_empty()).or_else(|| run("harness")).or(row_harness),
        folder: run("cwd").map(|c| crate::harness::expand_home(&c)).or(row_folder),
    }
}

impl Place {
    /// The folder whose `mafold.harness.ts` loads this agent's plugins, or
    /// why nothing does.
    fn loop_folder(&self, agent: &str) -> Result<String, String> {
        if let Some(h) = &self.harness {
            let h = crate::harness::select(h);
            if h.id() != crate::harness::MAFOLD_HARNESS {
                return Err(format!("@{agent} runs on {}, and these plugins are Mafold Harness's", h.id()));
            }
        }
        let Some(folder) = &self.folder else {
            return Err(format!("this computer doesn't know which folder @{agent} works in — set [run] cwd in its {}", crate::settings::TOML));
        };
        if ts_loop::entry(folder).is_none() {
            return Err(format!(
                "there is no {file} in {folder}, and that file is what loads plugins — the smallest one:\n  import {{ harness }} from \"@mafold/harness\"\n  export default harness()",
                file = ts_loop::ENTRIES[0]
            ));
        }
        Ok(folder.clone())
    }
}

/// Whose settings: `--agent`, else this login's own handle, if this
/// computer keeps its settings.
pub fn agent_dir_or_hint(given: Option<String>, me: Option<String>) -> Result<String> {
    if let Some(a) = given.filter(|a| !a.trim().is_empty()) {
        return Ok(a.trim().trim_start_matches('@').to_string());
    }
    if let Some(me) = me.filter(|m| crate::settings::dir(m).is_dir()) {
        return Ok(me);
    }
    let kept: Vec<String> = std::fs::read_dir(crate::drive::drives_dir().join("settings"))
        .map(|d| d.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect())
        .unwrap_or_default();
    if kept.is_empty() {
        bail!("no agent's settings are kept on this computer — run its daemon here first");
    }
    let mut kept = kept;
    kept.sort();
    let more = kept.len().saturating_sub(10);
    kept.truncate(10);
    bail!(
        "which agent? `mafold plugins --agent <handle>` — kept here: {}{}",
        kept.join(", "),
        if more > 0 { format!(" (+{more})") } else { String::new() }
    )
}

fn list(text: &str) -> Result<String, String> {
    let table = plugins_table(text)?;
    if table.is_empty() {
        return Ok(format!(
            "no plugins listed in {} — `mafold plugins add <npm package>`, or the harness file's `plugins`\n",
            crate::settings::TOML
        ));
    }
    let width = table.keys().map(|k| k.chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    for (id, row) in &table {
        let state = if plugin_on(Some(row)) { "on " } else { "off" };
        let s = |k: &str| row.get(k).and_then(toml::Value::as_str);
        let whence = match (s("npm"), s("from")) {
            (Some(spec), Some(from)) => format!("added: {spec} ({from})"),
            (Some(spec), None) => format!("added: {spec} (not loaded yet)"),
            (None, Some(from)) => from.to_string(),
            (None, None) => String::new(),
        };
        out.push_str(&format!("{state}  {id:<width$}  {whence}"));
        if let Some(about) = s("about") {
            out.push_str(&format!(" — {about}"));
        }
        out.push('\n');
    }
    Ok(out)
}

/// The package a spec names, without its version.
fn package(spec: &str) -> &str {
    match spec[1.min(spec.len())..].find('@') {
        Some(at) => &spec[..at + 1],
        None => spec,
    }
}

/// `text` with `cmd` done, and what to say.
fn edit(text: &str, cmd: &PluginsCmd) -> Result<(String, String)> {
    let mut table = plugins_table(text).map_err(anyhow::Error::msg)?;
    // A row by its id, or by the package an `add` named.
    let find = |table: &toml::value::Table, id: &str| -> Option<String> {
        if table.contains_key(id) {
            return Some(id.to_string());
        }
        let npm_of = |v: &toml::Value| v.get("npm").and_then(toml::Value::as_str).map(|s| package(s).to_string());
        table.iter().find(|(_, v)| npm_of(v).as_deref() == Some(package(id))).map(|(k, _)| k.clone())
    };
    let missing = |table: &toml::value::Table, id: &str| {
        let ids: Vec<&str> = table.keys().map(String::as_str).collect();
        if ids.is_empty() {
            anyhow::anyhow!("no plugin {id:?}: none are listed")
        } else {
            anyhow::anyhow!("no plugin {id:?} — listed: {}", ids.join(", "))
        }
    };
    let said = match cmd {
        PluginsCmd::List => unreachable!("list doesn't edit"),
        PluginsCmd::Add { spec } => {
            let spec = spec.trim();
            if !npm_spec_ok(spec) {
                bail!("{spec:?} isn't an npm package (a name, or name@version)");
            }
            match find(&table, spec) {
                Some(k) if table[&k].get("npm").is_none() => {
                    bail!("{k} is already the harness file's own plugin — `mafold plugins on {k}` switches it on")
                }
                Some(k) => {
                    let row = table.get_mut(&k).and_then(toml::Value::as_table_mut).expect("an added row is a table");
                    row.insert("npm".into(), toml::Value::String(spec.to_string()));
                    row.insert("on".into(), toml::Value::Boolean(true));
                    format!("✓ {k} is now {spec}, on — it loads, from the next reply on")
                }
                None => {
                    let mut row = toml::value::Table::new();
                    row.insert("on".into(), toml::Value::Boolean(true));
                    row.insert("npm".into(), toml::Value::String(spec.to_string()));
                    table.insert(package(spec).to_string(), toml::Value::Table(row));
                    format!("✓ added {spec} — it loads, from the next reply on")
                }
            }
        }
        PluginsCmd::Remove { id } => {
            let k = find(&table, id).ok_or_else(|| missing(&table, id))?;
            if table[&k].get("npm").is_none() {
                bail!("{k} comes from the harness file, so it would be listed again next turn — `mafold plugins off {k}`, or take it out of the file");
            }
            table.remove(&k);
            format!("✓ removed {k} — not loaded from the next reply on")
        }
        PluginsCmd::On { id } | PluginsCmd::Off { id } => {
            let k = find(&table, id).ok_or_else(|| missing(&table, id))?;
            let on = matches!(cmd, PluginsCmd::On { .. });
            let row = table.get_mut(&k).expect("found");
            match row {
                toml::Value::Table(t) => {
                    t.insert("on".into(), toml::Value::Boolean(on));
                }
                other => *other = toml::Value::Table(toml::value::Table::from_iter([("on".to_string(), toml::Value::Boolean(on))])),
            }
            format!("✓ {k} {} from the next reply on", if on { "on" } else { "off" })
        }
    };
    Ok((with_plugins(text, &table).map_err(anyhow::Error::msg)?, said))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::ts_loop::plugins_table;

    const FILE: &str = "# mine\n[run]\nmodel = \"opus\"\nplugins = { clock = { on = true, from = \"harness file\" } }\n\n[access]\nallow = [\"*\"]\n";

    fn ed(text: &str, cmd: PluginsCmd) -> String {
        edit(text, &cmd).unwrap().0
    }

    #[test]
    fn add_lists_an_npm_plugin_and_keeps_the_rest_of_the_file() {
        let next = ed(FILE, PluginsCmd::Add { spec: "@acme/mafold-memory@^1".into() });
        let t = plugins_table(&next).unwrap();
        assert_eq!(t["@acme/mafold-memory"]["npm"].as_str(), Some("@acme/mafold-memory@^1"));
        assert_eq!(t["@acme/mafold-memory"]["on"].as_bool(), Some(true));
        assert!(t.contains_key("clock"));
        assert!(next.starts_with("# mine\n[run]\n"), "{next}");
        assert!(next.contains("model = \"opus\"") && next.contains("[access]\nallow = [\"*\"]"), "{next}");
        // Again with another version: the same row, not a second one.
        let again = ed(&next, PluginsCmd::Add { spec: "@acme/mafold-memory@2.0.0".into() });
        let t = plugins_table(&again).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t["@acme/mafold-memory"]["npm"].as_str(), Some("@acme/mafold-memory@2.0.0"));
    }

    #[test]
    fn add_refuses_what_isnt_an_npm_name_or_is_the_files_own() {
        assert!(edit(FILE, &PluginsCmd::Add { spec: "../evil".into() }).is_err());
        assert!(edit(FILE, &PluginsCmd::Add { spec: "git+https://x/y".into() }).is_err());
        assert!(edit(FILE, &PluginsCmd::Add { spec: "clock".into() }).is_err());
    }

    #[test]
    fn off_and_on_switch_a_row_by_id_or_by_the_package_it_was_added_as() {
        let off = ed(FILE, PluginsCmd::Off { id: "clock".into() });
        assert_eq!(plugins_table(&off).unwrap()["clock"]["on"].as_bool(), Some(false));
        assert_eq!(plugins_table(&off).unwrap()["clock"]["from"].as_str(), Some("harness file"));
        let on = ed(&off, PluginsCmd::On { id: "clock".into() });
        assert_eq!(plugins_table(&on).unwrap()["clock"]["on"].as_bool(), Some(true));

        // Loaded once, an added plugin is listed by its id; its package still finds it.
        let loaded = "[run]\nplugins = { memory = { on = true, npm = \"mafold-plugin-memory@^1\", from = \"mafold-plugin-memory@1.2.0\" } }\n";
        let off = ed(loaded, PluginsCmd::Off { id: "mafold-plugin-memory".into() });
        assert_eq!(plugins_table(&off).unwrap()["memory"]["on"].as_bool(), Some(false));
        // A bare `x = true` row becomes a table.
        let bare = ed("[run]\nplugins = { x = true }\n", PluginsCmd::Off { id: "x".into() });
        assert_eq!(plugins_table(&bare).unwrap()["x"]["on"].as_bool(), Some(false));
        assert!(edit(FILE, &PluginsCmd::Off { id: "nope".into() }).unwrap_err().to_string().contains("listed: clock"));
    }

    #[test]
    fn remove_takes_out_an_added_plugin_only() {
        let added = ed(FILE, PluginsCmd::Add { spec: "mafold-plugin-x".into() });
        let gone = ed(&added, PluginsCmd::Remove { id: "mafold-plugin-x".into() });
        assert_eq!(plugins_table(&gone).unwrap().keys().collect::<Vec<_>>(), vec!["clock"]);
        assert!(edit(FILE, &PluginsCmd::Remove { id: "clock".into() }).unwrap_err().to_string().contains("plugins off clock"));
        // The last one gone: the line goes, the section stays.
        let none = ed("[run]\nplugins = { y = { on = true, npm = \"y\" } }\nmodel = \"x\"\n", PluginsCmd::Remove { id: "y".into() });
        assert_eq!(none, "[run]\nmodel = \"x\"\n");
    }

    #[test]
    fn an_agent_whose_loop_loads_no_plugins_is_told_why() {
        let tmp = std::env::temp_dir().join(format!("mafold-plugins-place-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let here = tmp.to_string_lossy().into_owned();
        let row = |h: &str| Some((Some(h.to_string()), here.clone()));
        let said = |p: Place| p.loop_folder("ada:kit");

        assert!(said(place_of("", None, row("claude-code"))).unwrap_err().contains("runs on claude-code"));
        assert!(said(place_of("", None, row("mafold-harness"))).unwrap_err().contains("there is no mafold.harness.ts"));
        std::fs::write(tmp.join("mafold.harness.ts"), "").unwrap();
        assert_eq!(said(place_of("", None, row("mafold-harness"))), Ok(here.clone()));
        // The server's word on the harness beats the daemon's row, and the file's folder its folder.
        assert_eq!(said(place_of("", Some("mafold-harness".into()), row("claude-code"))), Ok(here.clone()));
        let elsewhere = "[run]\ncwd = \"/nowhere/at/all\"\n";
        assert!(said(place_of(elsewhere, None, row("mafold-harness"))).unwrap_err().contains("/nowhere/at/all"));
        assert!(said(place_of("", None, None)).unwrap_err().contains("which folder"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn list_says_where_each_came_from() {
        let added = ed(FILE, PluginsCmd::Add { spec: "mafold-plugin-x@^1".into() });
        let off = ed(&added, PluginsCmd::Off { id: "clock".into() });
        let out = list(&off).unwrap();
        assert!(out.contains("off  clock"), "{out}");
        assert!(out.contains("on   mafold-plugin-x  added: mafold-plugin-x@^1 (not loaded yet)"), "{out}");
        assert!(list("").unwrap().starts_with("no plugins listed"));
    }
}
