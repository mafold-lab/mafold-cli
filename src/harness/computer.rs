//! Mafold Harness's tools on its owner's computer: a shell, and the files in
//! the agent's working folder. Named and shaped like Claude Code's own
//! (`Bash`, `Read`, `Write`, `Edit`, `Glob`, `Grep`), so a step renders as the
//! same card whichever runtime took it, and a model that knows one set knows
//! the other.
//!
//! - **Its folder.** The file tools take paths inside the working folder —
//!   relative to it, or absolute within it — and refuse any other, a symlink
//!   that leads out of it included. The shell starts there; like Claude
//!   Code's, it is a shell.
//! - **Never the fuel.** The shell loses every provider credential the daemon
//!   inherited and the turn's own key: the loop pays with that key, and
//!   nothing the model runs may read it.
//! - **Only the owner's circle.** A guest's turn is never handed this plugin
//!   (`super::mafold_harness`).

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mafold_harness::{HarnessPlugin, ToolCall, ToolSpec, TurnCtx};
use mafold_transcript::{AgentEvent, Transcript};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

/// How long a `Bash` call runs when it names no `timeout`, and the most it may.
const BASH_DEFAULT: Duration = Duration::from_secs(120);
const BASH_MAX: Duration = Duration::from_secs(600);

/// `Bash` can detach a command for good (`bash_hook::start`) — on Windows the
/// background worker belongs to Claude Code's hook, so not there yet.
const BACKGROUND: bool = cfg!(unix);

/// The most of one tool's output the model is handed; a longer one loses its
/// middle, never its end (where the error usually is).
const OUTPUT_CAP: usize = 30_000;

/// What a `Bash` call's pipes are read into at most, each; the rest is read
/// and dropped, so a chatty command never blocks on a full pipe.
const PIPE_KEEP: usize = 2 * 1024 * 1024;

/// `Read`: lines handed back when no `limit` is given, and the longest line.
const READ_LINES: usize = 2000;
const LINE_CAP: usize = 2000;

/// `Read` refuses a file larger than this rather than load it.
const READ_MAX_BYTES: u64 = 20 * 1024 * 1024;

/// A picture `Read` shows the model: its long edge at most this (what
/// Anthropic scales anything larger down to anyway), and its bytes at most
/// this many, so the base64 stays under the 5 MB a provider takes per image.
const PICTURE_EDGE: u32 = 1568;
const PICTURE_MAX_BYTES: usize = 3_500_000;

/// `Grep` skips a file larger than this.
const GREP_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// The most entries `Glob` and `Grep` list.
const LIST_CAP: usize = 200;

/// The shell and the files of one turn.
pub struct Computer {
    workdir: PathBuf,
    /// Laid over the daemon's own environment (scrubbed, [`shell_env`]): the
    /// seat without its fuel, where the turn is, the reply being written.
    env: Vec<(String, String)>,
    proc: super::TurnProc,
    /// Folders outside `workdir` that `Read`, `Write` and `Edit` may also
    /// reach, by absolute path: the agent's own memory (`instructions`).
    also: Vec<PathBuf>,
}

impl Computer {
    pub fn new(workdir: PathBuf, env: Vec<(String, String)>, proc: super::TurnProc) -> Self {
        Self { workdir, env, proc, also: Vec::new() }
    }

    /// See [`Computer::also`].
    pub fn with_also(mut self, also: Vec<PathBuf>) -> Self {
        self.also = also;
        self
    }
}

/// Environment prefixes another provider's credentials live under — OpenCode
/// Go's key is `OPENCODE_API_KEY` where its own tools keep it — plus any
/// wallet, Go or Codex value the daemon itself inherited:
/// none of it reaches the shell, from the daemon's environment or the seat's.
/// Everything else (PATH, HOME, tool logins) stays, so the agent's tools work.
pub(crate) const SCRUB: &[&str] =
    &["OPENAI_", "ANTHROPIC_", "DEEPSEEK_", "GEMINI_", "OPENROUTER_", "OPENCODE_", "MAFOLD_WALLET_", "MAFOLD_GO_", "MAFOLD_CODEX_"];

/// What the shell's environment adds to the daemon's: `seat` (the turn's env)
/// without the fuel — the wallet's reply key, the Go key and the Codex login
/// the loop pays with — and anything else under a [`SCRUB`] prefix.
pub fn shell_env(seat: &[(String, String)], extra: Vec<(String, String)>) -> Vec<(String, String)> {
    seat.iter()
        .filter(|(k, _)| !SCRUB.iter().any(|p| k.starts_with(p)))
        .cloned()
        .chain(extra)
        .collect()
}

/// The shell `Bash` runs a command in.
#[derive(Clone)]
struct Shell {
    program: PathBuf,
    /// How the command reaches it.
    hand: Hand,
    /// What the prompt calls it…
    name: &'static str,
    /// …and what else it says of it.
    note: &'static str,
}

/// What the prompt says of PowerShell, for a model that reaches for bash…
const PWSH_NOTE: &str = "- There's no Git Bash on this computer, so write PowerShell: `$env:NAME` reads a variable, and where an instruction shows `sh -c '…'`, do the same in PowerShell.\n";
/// …and of Windows PowerShell 5.1, which has no `&&`.
const POWERSHELL_5_NOTE: &str = "- There's no Git Bash on this computer, so write PowerShell: `$env:NAME` reads a variable, and where an instruction shows `sh -c '…'`, do the same in PowerShell. Windows PowerShell 5.1 has no `&&` or `||`: use `;`, and `if ($?) { … }`.\n";

/// How a command reaches the shell.
#[derive(Clone)]
enum Hand {
    /// On its command line, after this flag (`bash -c`).
    Flag(&'static str),
    /// In a file it runs ([`Script`]).
    Script,
    /// PowerShell's `-EncodedCommand` ([`powershell_script`]).
    Encoded,
}

/// bash, else `sh`; on Windows Git Bash — what Claude Code's own Bash runs
/// in there — else PowerShell, as Claude Code does on a PC without Git, and
/// `cmd` only when even that is missing. Never the `bash` on Windows' PATH:
/// with WSL installed that is `System32\bash.exe`, WSL's launcher
/// (`super::git_bash`), and Windows looks in System32 before PATH, so it won
/// over any other bash.
fn shell() -> Shell {
    if cfg!(windows) {
        match super::git_bash() {
            // An MSYS program started from Windows splits its own command
            // line, by rules of its own for quotes, backslashes and `*`, so
            // the command goes in a file only bash reads.
            Ok(bash) => Shell { program: bash, hand: Hand::Script, name: "Git Bash", note: "" },
            Err(_) => powershell().unwrap_or(Shell { program: "cmd".into(), hand: Hand::Flag("/C"), name: "cmd", note: "" }),
        }
    } else if super::on_path("bash") {
        Shell { program: "bash".into(), hand: Hand::Flag("-c"), name: "bash", note: "" }
    } else {
        Shell { program: "sh".into(), hand: Hand::Flag("-c"), name: "sh", note: "" }
    }
}

/// PowerShell 7 where it's installed, else the Windows PowerShell 5.1 every
/// Windows 10 and 11 has — Claude Code's order too.
fn powershell() -> Option<Shell> {
    let dir = |var: &str| std::env::var_os(var).map(PathBuf::from);
    let seven = super::resolve("pwsh").or_else(|| dir("ProgramFiles").map(|p| p.join("PowerShell/7/pwsh.exe")).filter(|p| p.is_file()));
    if let Some(program) = seven {
        return Some(Shell { program, hand: Hand::Encoded, name: "PowerShell 7", note: PWSH_NOTE });
    }
    let five = dir("SystemRoot")?.join("System32/WindowsPowerShell/v1.0/powershell.exe");
    five.is_file().then_some(Shell { program: five, hand: Hand::Encoded, name: "Windows PowerShell 5.1", note: POWERSHELL_5_NOTE })
}

/// The longest `-EncodedCommand` handed over: Windows takes a command line of
/// 32,767 characters at most, the program's path and the flags included.
const ENCODED_MAX: usize = 32_000;

/// What PowerShell runs for `command`. First UTF-8 out — Windows PowerShell
/// writes a pipe in the console's code page, where 你好 is `??` — and no
/// progress bars, which it writes as XML into a pipe. Last how it ended, as
/// bash says it: PowerShell's own exit code is 0 or 1 whatever a program it
/// ran said. A `using` has to come first, so a command that starts with one
/// goes without the set-up.
fn powershell_script(command: &str) -> String {
    const SET_UP: &str = "try { [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false) } catch {}; \
        try { $OutputEncoding = [Text.UTF8Encoding]::new($false) } catch {}; \
        $ProgressPreference = 'SilentlyContinue'; $PSDefaultParameterValues['Out-File:Encoding'] = 'utf8'; \
        try { if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' } } catch {}\n";
    const END: &str = "\n$__mafold_ok = $?; if ($__mafold_ok) { exit 0 } elseif ($LASTEXITCODE) { exit $LASTEXITCODE } else { exit 1 }";
    let using = command.trim_start().get(..6).is_some_and(|w| w.eq_ignore_ascii_case("using "));
    format!("{}{command}{END}", if using { "" } else { SET_UP })
}

/// `-EncodedCommand`'s form: base64 of the UTF-16 text. Nothing between here
/// and PowerShell splits or unquotes it, as Windows does `-Command`'s, where
/// a command's own `"`s went missing.
fn encoded(script: &str) -> String {
    use base64::Engine as _;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

/// A command written to a file for the shell to run, removed when the call
/// is over, however it ends.
struct Script(PathBuf);

impl Script {
    fn write(command: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("mafold-bash-{}.sh", uuid::Uuid::new_v4().simple()));
        super::write_private(&path, command)?;
        Ok(Self(path))
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The script's path as Git Bash takes it: forward slashes, and always in
/// double quotes, so a `'` in it (a user named O'Brien) stays a letter.
#[cfg(windows)]
fn script_arg(cmd: &mut tokio::process::Command, script: &Path) {
    cmd.raw_arg(format!("\"{}\"", script.to_string_lossy().replace('\\', "/")));
}

#[cfg(not(windows))]
fn script_arg(cmd: &mut tokio::process::Command, script: &Path) {
    cmd.arg(script);
}

#[async_trait]
impl HarnessPlugin for Computer {
    fn id(&self) -> &'static str {
        "computer"
    }

    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        let sh = shell();
        vec![format!(
            "## This computer\n\
             You are working on your owner's computer ({os}), in the folder `{dir}`.\n\
             - `Bash` runs a command there in `{name}`: up to 10 minutes (`timeout`, in milliseconds; 2 minutes when not given).{background}\n\
             {note}\
             - `Read`, `Write` and `Edit` work on files inside that folder; `Glob` finds files in it by name and `Grep` searches what they say. Paths are relative to the folder, and anything outside it is refused — except that `Read` also opens the files people send you, at the paths their message names.\n\
             - `Read` on a picture (PNG, JPEG, GIF, WebP, BMP) shows it to you: look at it yourself rather than working around it with OCR or pixel counts.\n\
             - Read a file before you edit it. `Edit` replaces `old_string` with `new_string` exactly, and refuses when `old_string` is missing or appears more than once (unless `replace_all`).",
            os = std::env::consts::OS,
            dir = self.workdir.display(),
            name = sh.name,
            note = sh.note,
            background = if BACKGROUND {
                " Anything longer — a build, a release, a watch on CI — goes in the background (`run_in_background`): it runs on after this turn, however long it takes."
            } else {
                ""
            },
        )]
    }

    async fn tools(&self, _ctx: &TurnCtx) -> Vec<ToolSpec> {
        let spec = |name: &str, description: &str, parameters: Value, read_only: bool| ToolSpec {
            name: name.into(),
            description: description.into(),
            parameters,
            read_only,
        };
        let path = |what: &str| json!({ "type": "string", "description": what });
        vec![
            spec(
                "Bash",
                "Run a shell command in the working folder and return what it printed and its exit code.",
                json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The command to run." },
                        "timeout": { "type": "number", "description": "Milliseconds before it is stopped (default 120000, at most 600000; in the background, only when given)." },
                        "description": { "type": "string", "description": "What it does, in a few words." },
                        "run_in_background": { "type": "boolean", "description": "Detach it: it runs on after this turn, its output goes to a log, and how it ended comes back to you in a later turn." }
                    },
                    "required": ["command"]
                }),
                false,
            ),
            spec(
                "Read",
                "Read a file in the working folder, with line numbers. A picture is shown to you as a picture.",
                json!({
                    "type": "object",
                    "properties": {
                        "file_path": path("The file, relative to the working folder."),
                        "offset": { "type": "integer", "description": "The line to start at (1 = the first)." },
                        "limit": { "type": "integer", "description": "How many lines (default 2000)." }
                    },
                    "required": ["file_path"]
                }),
                true,
            ),
            spec(
                "Write",
                "Write a file in the working folder, replacing it if it exists (folders are made as needed).",
                json!({
                    "type": "object",
                    "properties": {
                        "file_path": path("The file, relative to the working folder."),
                        "content": { "type": "string", "description": "Everything the file will say." }
                    },
                    "required": ["file_path", "content"]
                }),
                false,
            ),
            spec(
                "Edit",
                "Replace an exact piece of a file in the working folder.",
                json!({
                    "type": "object",
                    "properties": {
                        "file_path": path("The file, relative to the working folder."),
                        "old_string": { "type": "string", "description": "The exact text to replace." },
                        "new_string": { "type": "string", "description": "What replaces it." },
                        "replace_all": { "type": "boolean", "description": "Replace every occurrence (default: exactly one must exist)." }
                    },
                    "required": ["file_path", "old_string", "new_string"]
                }),
                false,
            ),
            spec(
                "Glob",
                "Find files in the working folder by a glob pattern (`**/*.rs`), newest first. Ignored files (.gitignore) and hidden ones are skipped.",
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "The glob, relative to `path`." },
                        "path": path("The folder to look in (default: the working folder).")
                    },
                    "required": ["pattern"]
                }),
                true,
            ),
            spec(
                "Grep",
                "Search what the files in the working folder say, by regular expression. Ignored files (.gitignore) and hidden ones are skipped.",
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "The regular expression." },
                        "path": path("A file or folder to search (default: the working folder)."),
                        "glob": { "type": "string", "description": "Only files whose name matches this glob (`*.ts`)." },
                        "output_mode": { "type": "string", "enum": ["files_with_matches", "content", "count"], "description": "Matching files (default), matching lines, or a count per file." },
                        "case_insensitive": { "type": "boolean" }
                    },
                    "required": ["pattern"]
                }),
                true,
            ),
        ]
    }

    async fn execute(
        &self,
        _ctx: &TurnCtx,
        _state: &mut (dyn std::any::Any + Send),
        tx: &mut Transcript,
        call: &ToolCall,
    ) -> String {
        let input: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
        tx.push(&AgentEvent::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            input: super::model_tool_input(&call.name, &input),
        });
        let (said, failed) = match call.name.as_str() {
            "Bash" => {
                let (text, failed) = self.bash(&input).await;
                (Said::Text(text), failed)
            }
            name @ ("Read" | "Write" | "Edit" | "Glob" | "Grep") => {
                let (name, dir, also) = (name.to_string(), self.workdir.clone(), self.also.clone());
                tokio::task::spawn_blocking(move || files(&name, &dir, &also, &input))
                    .await
                    .unwrap_or_else(|e| (Said::Text(format!("the tool stopped: {e}")), true))
            }
            other => (Said::Text(format!("unknown tool: {other}")), true),
        };
        // The card says what happened; the model gets the words — or, for a
        // picture, the picture itself (the kernel's `mafold_content`), never
        // capped: cutting the middle out of a data URL is no picture at all.
        let (shown, back) = match said {
            Said::Text(text) => {
                let text = cap(text);
                (text.clone(), text)
            }
            Said::Picture { note, parts } => (note, json!({ "mafold_content": parts }).to_string()),
        };
        tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: shown });
        tx.push(&AgentEvent::ToolStatus { id: call.id.clone(), failed });
        back
    }
}

/// The middle of `text` cut out when it is longer than [`OUTPUT_CAP`].
pub(crate) fn cap(text: String) -> String {
    if text.len() <= OUTPUT_CAP {
        return text;
    }
    let half = OUTPUT_CAP / 2;
    let head_end = floor_char(&text, half);
    let tail_start = ceil_char(&text, text.len() - half);
    format!(
        "{}\n\n… {} characters cut …\n\n{}",
        &text[..head_end],
        tail_start - head_end,
        &text[tail_start..]
    )
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

// ───────────────────────────────── Bash ─────────────────────────────────

/// Kills the command's whole process group unless disarmed — a Stop drops the
/// tool's future mid-run, and a timeout gives up on it; either way, nothing it
/// started keeps running for a turn that is over. A command that ends by
/// itself is disarmed: what it put in the background is the user's.
struct GroupKill {
    pid: Option<u32>,
    /// Windows' process group: Git Bash's `bash.exe` runs the real bash as a
    /// process of its own, so ending the pid alone left the command running.
    #[cfg(windows)]
    tree: Option<crate::platform::JobTree>,
}

impl GroupKill {
    fn disarm(&mut self) {
        self.pid = None;
    }

    /// Ends it, and all it started, now.
    fn kill(&mut self) {
        let Some(pid) = self.pid.take() else { return };
        #[cfg(unix)]
        // SAFETY: plain kill(2) on the group the command leads (process_group(0)).
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(tree) = &self.tree {
            tree.kill();
        }
        // …and the command itself, in case it never made it into the job.
        #[cfg(not(unix))]
        crate::platform::terminate(pid);
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A pipe read to its end in the background, kept up to [`PIPE_KEEP`].
fn drain<R: tokio::io::AsyncRead + Unpin + Send + 'static>(pipe: Option<R>) -> (Arc<Mutex<Vec<u8>>>, tokio::task::JoinHandle<()>) {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let into = kept.clone();
    let task = tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut k = into.lock().unwrap();
            let room = PIPE_KEEP.saturating_sub(k.len());
            k.extend_from_slice(&buf[..n.min(room)]);
        }
    });
    (kept, task)
}

impl Computer {
    async fn bash(&self, input: &Value) -> (String, bool) {
        let Some(command) = input["command"].as_str().filter(|c| !c.trim().is_empty()) else {
            return ("`Bash` needs a `command`.".into(), true);
        };
        if input["run_in_background"].as_bool() == Some(true) {
            return self.detach(command, input["timeout"].as_f64());
        }
        let limit = input["timeout"]
            .as_f64()
            .filter(|ms| *ms > 0.0)
            .map(|ms| Duration::from_millis(ms as u64))
            .unwrap_or(BASH_DEFAULT)
            .min(BASH_MAX);
        self.run_in(shell(), command, limit).await
    }

    /// `command` detached into its own session, as Claude Code's background
    /// `Bash` is (`bash_hook::start`): registered for this surface, so the
    /// daemon watches it after the turn and brings back how it ended, and
    /// capped at `timeout_ms` only when the model gave one.
    fn detach(&self, command: &str, timeout_ms: Option<f64>) -> (String, bool) {
        if !BACKGROUND {
            return ("Nothing runs in the background on this computer: run it in the foreground (up to 10 minutes).".into(), true);
        }
        let surface = self.env.iter().rev().find(|(k, _)| k == "MAFOLD_SURFACE").map(|(_, v)| v.clone()).filter(|v| !v.is_empty());
        let tag = crate::bash_hook::registry_tag(surface);
        let timeout_secs = timeout_ms.filter(|ms| *ms > 0.0).map(|ms| ((ms / 1000.0) as u64).max(1));
        let prepare = |cmd: &mut std::process::Command| {
            for (k, _) in std::env::vars_os() {
                let k = k.to_string_lossy();
                if SCRUB.iter().any(|p| k.starts_with(p)) {
                    cmd.env_remove(k.as_ref());
                }
            }
            if let Some(path) = super::path_with_own_bin() {
                cmd.env("PATH", path);
            }
            for (k, v) in &self.env {
                cmd.env(k, v);
            }
        };
        let cwd = self.workdir.to_string_lossy();
        match crate::bash_hook::start(command, timeout_secs, &cwd, &tag, crate::bgtasks::events_on(), &prepare) {
            Ok(told) => (told, false),
            Err(Some(why)) => (why, true),
            Err(None) => ("Couldn't start it in the background (the task registry under ~/.mafold/bgtasks wouldn't take it): run it in the foreground.".into(), true),
        }
    }

    /// `command` run in `sh` in the folder, stopped at `limit`: what it
    /// printed and how it ended, and whether that was a failure.
    async fn run_in(&self, sh: Shell, command: &str, limit: Duration) -> (String, bool) {
        let mut cmd = crate::platform::command(&sh.program);
        // Dropped after `group` below, so the file outlives what runs it.
        let _script = match sh.hand {
            Hand::Flag(flag) => {
                cmd.arg(flag).arg(command);
                None
            }
            Hand::Script => match Script::write(command) {
                Ok(script) => {
                    script_arg(&mut cmd, &script.0);
                    Some(script)
                }
                Err(e) => return (format!("couldn't write the command down for {}: {e}", sh.name), true),
            },
            Hand::Encoded => {
                let script = encoded(&powershell_script(command));
                if script.len() > ENCODED_MAX {
                    return (
                        format!(
                            "Not run: at {} characters this command is too long for {} — Windows caps a command line, and the command goes on it encoded. Write it to a `.ps1` file with `Write`, then run that file.",
                            command.chars().count(),
                            sh.name
                        ),
                        true,
                    );
                }
                // A script the command runs needs no signature (`Bypass`); a
                // question it asks fails instead of waiting (`NonInteractive`).
                cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"]).arg(script);
                None
            }
        };
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy();
            if SCRUB.iter().any(|p| k.starts_with(p)) {
                cmd.env_remove(k.as_ref());
            }
        }
        // `mafold …` is this daemon's own binary; a PATH the bot's own env
        // names still wins, as in Claude Code's turn.
        if let Some(path) = super::path_with_own_bin() {
            cmd.env("PATH", path);
        }
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd.current_dir(&self.workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        die_with_daemon(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return (format!("couldn't start `{}`: {e}", sh.program.display()), true),
        };
        let pid = child.id();
        let _serving = self.proc.serve(pid);
        let mut group = GroupKill {
            pid,
            // Into the job at once, before the shell has started anything.
            #[cfg(windows)]
            tree: child.raw_handle().and_then(crate::platform::JobTree::of),
        };
        let (out, out_task) = drain(child.stdout.take());
        let (err, err_task) = drain(child.stderr.take());
        let status = match tokio::time::timeout(limit, child.wait()).await {
            Ok(Ok(status)) => {
                group.disarm();
                Some(status)
            }
            Ok(Err(e)) => return (format!("lost the command: {e}"), true),
            // Ended at its timeout, and all it started, before its pipes are
            // waited on: they stay open while it runs, so it ran another
            // EXIT_DRAIN past the timeout (a CI run on Windows, 12-12).
            Err(_) => {
                group.kill();
                None
            }
        };
        // What it printed before it ended is in the pipes; a pipe still open
        // after this belongs to something it started and left running.
        let drained = tokio::time::timeout(super::EXIT_DRAIN, async {
            let _ = out_task.await;
            let _ = err_task.await;
        })
        .await
        .is_ok();
        let mut text = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
        let err = String::from_utf8_lossy(&err.lock().unwrap()).into_owned();
        if !err.trim().is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&err);
        }
        text.truncate(text.trim_end().len());
        let mut failed = false;
        match status {
            None => {
                failed = true;
                text.push_str(&format!("\n\nStopped after {} seconds (the timeout).", limit.as_secs()));
            }
            Some(s) if !s.success() => {
                failed = true;
                match s.code() {
                    Some(code) => text.push_str(&format!("\n\nExit code {code}")),
                    None => text.push_str("\n\nEnded by a signal"),
                }
            }
            Some(_) => {}
        }
        if status.is_some() && !drained {
            text.push_str("\n\n(Something it started is still running in the background and holding its output.)");
        }
        if text.trim().is_empty() {
            text = "(no output)".into();
        }
        (text.trim_start_matches('\n').to_string(), failed)
    }
}

// ───────────────────────────────── files ─────────────────────────────────

/// A path the model gave, as the file it names inside `workdir` — or why not.
/// Lexically first (`..` never climbs out), then through the filesystem: the
/// deepest part of it that exists must still be inside once its symlinks are
/// followed.
pub fn resolve(workdir: &Path, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("a path is needed".into());
    }
    let given = Path::new(raw);
    let joined = if given.is_absolute() { given.to_path_buf() } else { workdir.join(given) };
    let path = normalize(&joined);
    let root = normalize(workdir);
    let outside = || format!("`{raw}` is outside the working folder ({}), so it is refused.", workdir.display());
    if !path.starts_with(&root) {
        return Err(outside());
    }
    let real_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut probe = Some(path.as_path());
    while let Some(p) = probe {
        if let Ok(real) = std::fs::canonicalize(p) {
            if !real.starts_with(&real_root) {
                return Err(outside());
            }
            break;
        }
        probe = p.parent();
    }
    Ok(path)
}

/// [`resolve`] in `workdir`, or — for an absolute path — in one of `also`.
fn resolve_in(workdir: &Path, also: &[PathBuf], raw: &str) -> Result<PathBuf, String> {
    resolve(workdir, raw).or_else(|outside| {
        if !Path::new(raw.trim()).is_absolute() {
            return Err(outside);
        }
        also.iter().find_map(|root| resolve(root, raw).ok()).ok_or(outside)
    })
}

/// `.` dropped and `..` applied, without asking the filesystem.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `path` as the model should see it: relative to the working folder.
fn shown(workdir: &Path, path: &Path) -> String {
    path.strip_prefix(normalize(workdir)).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// What a tool hands back: words, or a picture the model is shown — `note`
/// for the step's card, `parts` (OpenAI content parts) for the model.
pub(crate) enum Said {
    Text(String),
    Picture { note: String, parts: Value },
}

/// One of the file tools, run off the async runtime.
fn files(name: &str, workdir: &Path, also: &[PathBuf], input: &Value) -> (Said, bool) {
    let r = match name {
        "Read" => read(workdir, also, &crate::agent::attachments_dir(), input),
        "Write" => write(workdir, also, input).map(Said::Text),
        "Edit" => edit(workdir, also, input).map(Said::Text),
        "Glob" => glob(workdir, input).map(Said::Text),
        "Grep" => grep(workdir, input).map(Said::Text),
        other => Err(format!("unknown tool: {other}")),
    };
    match r {
        Ok(said) => (said, false),
        Err(why) => (Said::Text(why), true),
    }
}

fn arg<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input[key].as_str().ok_or_else(|| format!("`{key}` is needed"))
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

/// `received`: where the files people send this agent are saved
/// (`~/.mafold/attachments`) — the one place outside the folder `Read` may
/// open, by the absolute path the message named. The prompt sends the model
/// there; refusing it, the agent could only reach a photo it was sent through
/// `Bash`.
fn read(workdir: &Path, also: &[PathBuf], received: &Path, input: &Value) -> Result<Said, String> {
    let raw = arg(input, "file_path")?;
    let path = resolve_in(workdir, also, raw).or_else(|outside| {
        if Path::new(raw.trim()).is_absolute() {
            resolve(received, raw).map_err(|_| outside)
        } else {
            Err(outside)
        }
    })?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("can't read `{raw}`: {e}"))?;
    if meta.is_dir() {
        return Err(format!("`{raw}` is a folder — `Glob` lists what is in it."));
    }
    if meta.len() > READ_MAX_BYTES {
        return Err(format!("`{raw}` is {} bytes — too large to read whole; `Grep` it, or read part of it with `Bash`.", meta.len()));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("can't read `{raw}`: {e}"))?;
    if let Some(said) = picture(raw, &bytes) {
        return Ok(said);
    }
    if looks_binary(&bytes) {
        return Ok(Said::Text(format!("`{raw}` is a binary file ({} bytes), not shown.", bytes.len())));
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.is_empty() {
        return Ok(Said::Text(format!("`{raw}` is empty.")));
    }
    let offset = input["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let limit = input["limit"].as_u64().map(|n| n as usize).filter(|n| *n > 0).unwrap_or(READ_LINES);
    let total = text.lines().count();
    let mut out = String::new();
    for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let line = if line.len() > LINE_CAP { format!("{}…", &line[..floor_char(line, LINE_CAP)]) } else { line.to_string() };
        out.push_str(&format!("{:>6}\t{line}\n", i + 1));
    }
    if out.is_empty() {
        return Ok(Said::Text(format!("`{raw}` has {total} lines; nothing from line {offset}.")));
    }
    let last = (offset - 1 + limit).min(total);
    if last < total {
        out.push_str(&format!("… {} more lines (from line {}).\n", total - last, last + 1));
    }
    Ok(Said::Text(out))
}

/// `bytes` as a picture the model can look at, when they are one: as they
/// are when a provider takes them that way, else fitted into
/// [`PICTURE_EDGE`] (orientation applied) and re-encoded — PNG stays PNG
/// when that fits, so a screenshot's text stays sharp. `None` for anything
/// that isn't a picture this build decodes (HEIC included).
pub(crate) fn picture(raw: &str, bytes: &[u8]) -> Option<Said> {
    use image::ImageFormat;
    let format = image::guess_format(bytes).ok()?;
    let mime = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Bmp => "image/bmp",
        _ => return None,
    };
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(bytes), format).into_dimensions().ok()?;
    let as_is = mime != "image/bmp" && w.max(h) <= PICTURE_EDGE && bytes.len() <= PICTURE_MAX_BYTES;
    let (data, mime, size) = if as_is {
        (bytes.to_vec(), mime, crate::thumb::Size { w, h })
    } else {
        let img = crate::thumb::decode_oriented(bytes)?;
        let size = crate::thumb::fit(img.width(), img.height(), PICTURE_EDGE);
        let img = img.thumbnail(size.w, size.h);
        let png = (format == ImageFormat::Png || format == ImageFormat::Bmp)
            .then(|| {
                let mut out = Vec::new();
                img.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png).ok()?;
                Some(out)
            })
            .flatten()
            .filter(|b| b.len() <= PICTURE_MAX_BYTES);
        match png {
            Some(b) => (b, "image/png", size),
            None => (crate::thumb::encode_jpeg(&img, crate::thumb::PHOTO_QUALITY)?, "image/jpeg", size),
        }
    };
    use base64::Engine as _;
    let url = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&data));
    let name = Path::new(raw).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| raw.to_string());
    let scaled = if (size.w, size.h) == (w, h) { String::new() } else { format!(", shown at {}×{}", size.w, size.h) };
    Some(Said::Picture {
        note: format!("Looked at {name} ({w}×{h}{scaled})."),
        // The same `<image …>` markers the hosted `view_image` uses.
        parts: json!([
            { "type": "text", "text": format!("<image name=\"{name}\" width=\"{w}\" height=\"{h}\">") },
            { "type": "image_url", "image_url": { "url": url } },
            { "type": "text", "text": "</image>" },
        ]),
    })
}

fn write(workdir: &Path, also: &[PathBuf], input: &Value) -> Result<String, String> {
    let raw = arg(input, "file_path")?;
    let content = arg(input, "content")?;
    let path = resolve_in(workdir, also, raw)?;
    if path.is_dir() {
        return Err(format!("`{raw}` is a folder."));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("can't make the folder for `{raw}`: {e}"))?;
    }
    let existed = path.exists();
    std::fs::write(&path, content).map_err(|e| format!("can't write `{raw}`: {e}"))?;
    Ok(format!(
        "{} {} ({} lines).",
        if existed { "Rewrote" } else { "Created" },
        shown(workdir, &path),
        content.lines().count()
    ))
}

fn edit(workdir: &Path, also: &[PathBuf], input: &Value) -> Result<String, String> {
    let raw = arg(input, "file_path")?;
    let old = arg(input, "old_string")?;
    let new = arg(input, "new_string")?;
    let all = input["replace_all"].as_bool().unwrap_or(false);
    if old.is_empty() {
        return Err("`old_string` is empty — `Write` makes a new file.".into());
    }
    if old == new {
        return Err("`old_string` and `new_string` are the same; nothing to change.".into());
    }
    let path = resolve_in(workdir, also, raw)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("can't read `{raw}`: {e}"))?;
    let n = text.matches(old).count();
    let replaced = match (n, all) {
        (0, _) => return Err(format!("`old_string` is not in `{raw}` — read it again and copy the text exactly.")),
        (1, _) | (_, true) => {
            if all {
                text.replace(old, new)
            } else {
                text.replacen(old, new, 1)
            }
        }
        (n, false) => {
            return Err(format!(
                "`old_string` appears {n} times in `{raw}` — give more of the text around it, or set `replace_all`."
            ))
        }
    };
    std::fs::write(&path, replaced).map_err(|e| format!("can't write `{raw}`: {e}"))?;
    Ok(format!("Edited {} ({} replaced).", shown(workdir, &path), if all { n } else { 1 }))
}

/// Where a search starts: `path`, or the working folder.
fn base(workdir: &Path, input: &Value) -> Result<PathBuf, String> {
    match input["path"].as_str().filter(|p| !p.trim().is_empty()) {
        Some(p) => resolve(workdir, p),
        None => Ok(normalize(workdir)),
    }
}

fn matcher(pattern: &str) -> Result<globset::GlobMatcher, String> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| format!("`{pattern}` isn't a glob: {e}"))
}

fn glob(workdir: &Path, input: &Value) -> Result<String, String> {
    let pattern = arg(input, "pattern")?;
    let from = base(workdir, input)?;
    let m = matcher(pattern)?;
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in ignore::WalkBuilder::new(&from).build().flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry.path().strip_prefix(&from).unwrap_or(entry.path());
        if m.is_match(rel) {
            let at = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
            found.push((at, entry.path().to_path_buf()));
        }
    }
    if found.is_empty() {
        return Ok(format!("No files match `{pattern}`."));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let more = found.len().saturating_sub(LIST_CAP);
    let mut out: Vec<String> = found.iter().take(LIST_CAP).map(|(_, p)| shown(workdir, p)).collect();
    if more > 0 {
        out.push(format!("… and {more} more."));
    }
    Ok(out.join("\n"))
}

fn grep(workdir: &Path, input: &Value) -> Result<String, String> {
    let pattern = arg(input, "pattern")?;
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(input["case_insensitive"].as_bool().unwrap_or(false))
        .build()
        .map_err(|e| format!("`{pattern}` isn't a regular expression: {e}"))?;
    let from = base(workdir, input)?;
    let only = match input["glob"].as_str().filter(|g| !g.trim().is_empty()) {
        Some(g) => Some(matcher(g)?),
        None => None,
    };
    let mode = input["output_mode"].as_str().unwrap_or("files_with_matches");
    let mut lines: Vec<String> = Vec::new();
    let mut more = 0usize;
    for entry in ignore::WalkBuilder::new(&from).build().flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if let Some(m) = &only {
            let name = entry.path().file_name().map(Path::new).unwrap_or(entry.path());
            if !m.is_match(name) && !m.is_match(entry.path().strip_prefix(&from).unwrap_or(entry.path())) {
                continue;
            }
        }
        if entry.metadata().map(|m| m.len() > GREP_MAX_BYTES).unwrap_or(true) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if looks_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let file = shown(workdir, entry.path());
        let hits: Vec<(usize, &str)> = text.lines().enumerate().filter(|(_, l)| re.is_match(l)).collect();
        if hits.is_empty() {
            continue;
        }
        let rows: Vec<String> = match mode {
            "content" => hits
                .iter()
                .map(|(i, l)| {
                    let l = if l.len() > 500 { format!("{}…", &l[..floor_char(l, 500)]) } else { l.to_string() };
                    format!("{file}:{}:{l}", i + 1)
                })
                .collect(),
            "count" => vec![format!("{file}:{}", hits.len())],
            _ => vec![file],
        };
        for row in rows {
            if lines.len() < LIST_CAP {
                lines.push(row);
            } else {
                more += 1;
            }
        }
    }
    if lines.is_empty() {
        return Ok(format!("Nothing matches `{pattern}`."));
    }
    if more > 0 {
        lines.push(format!("… and {more} more."));
    }
    Ok(lines.join("\n"))
}

/// Linux: a command the shell runs dies with the daemon that started it —
/// however the daemon dies (kill -9, the OOM killer, a crash), where no
/// shutdown handler runs to end it and `kill_on_drop` never fires. Left
/// behind, it would go on working in the folder for a reply nobody reads, and
/// the next daemon can't pick the turn back up while it lives
/// (`agent::pick_up`).
///
/// SIGKILL, not SIGTERM: nobody is left to follow a SIGTERM up. The kernel
/// sends this when the THREAD that forked the command ends; that is a tokio
/// worker, which lives as long as the daemon's runtime (this crate never calls
/// `block_in_place`, which could retire one).
#[cfg(target_os = "linux")]
fn die_with_daemon(cmd: &mut tokio::process::Command) {
    let daemon = std::process::id();
    // SAFETY: between fork and exec only async-signal-safe calls are made
    // (prctl, getppid), and the errors built allocate nothing.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The daemon died between the fork and the line above: the
            // signal was missed, and this command must not start.
            if libc::getppid() as u32 != daemon {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// Elsewhere there is no such signal: the next daemon waits for a command the
/// one before it left running (`agent::pick_up`).
#[cfg(not(target_os = "linux"))]
fn die_with_daemon(_cmd: &mut tokio::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mafold-computer-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn computer(dir: &Path) -> Computer {
        Computer::new(dir.to_path_buf(), vec![], super::super::TurnProc::default())
    }

    async fn run(c: &Computer, name: &str, input: Value) -> (String, bool, Vec<AgentEvent>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let into = events.clone();
        let mut tx = Transcript::new();
        tx.set_tap(Arc::new(move |e: &AgentEvent| into.lock().unwrap().push(e.clone())));
        let call = ToolCall { id: "t1".into(), name: name.into(), arguments: input.to_string(), ..Default::default() };
        let text = c.execute(&TurnCtx::default(), &mut (), &mut tx, &call).await;
        let events = events.lock().unwrap().clone();
        let failed = events.iter().any(|e| matches!(e, AgentEvent::ToolStatus { failed: true, .. }));
        (text, failed, events)
    }

    #[test]
    fn a_path_must_stay_inside_the_folder() {
        let dir = folder("resolve");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        assert_eq!(resolve(&dir, "src/a.rs").unwrap(), normalize(&dir.join("src/a.rs")));
        assert_eq!(resolve(&dir, "./src/../b.txt").unwrap(), normalize(&dir.join("b.txt")));
        assert!(resolve(&dir, dir.join("src/new.rs").to_str().unwrap()).is_ok(), "absolute, inside");
        assert!(resolve(&dir, "../outside.txt").unwrap_err().contains("outside the working folder"));
        assert!(resolve(&dir, "/etc/hosts").is_err());
        assert!(resolve(&dir, "src/../../x").is_err());
        assert!(resolve(&dir, " ").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_folder_is_refused() {
        let dir = folder("link");
        let out = folder("elsewhere");
        std::fs::write(out.join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(&out, dir.join("door")).unwrap();
        assert!(resolve(&dir, "door/secret.txt").is_err(), "through a symlinked folder");
        assert!(resolve(&dir, "door/new.txt").is_err(), "a new file behind it too");
    }

    #[test]
    fn the_shell_never_gets_the_fuel() {
        let seat = vec![
            ("MAFOLD_WALLET_KEY".to_string(), "k".to_string()),
            ("MAFOLD_GO_KEY".to_string(), "g".to_string()),
            ("MAFOLD_CODEX_TOKEN".to_string(), "c".to_string()),
            ("OPENAI_API_KEY".to_string(), "o".to_string()),
            ("CLAUDE_CONFIG_DIR".to_string(), "/x".to_string()),
        ];
        let env = shell_env(&seat, vec![("MAFOLD_DRAFT".into(), "d".into())]);
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["CLAUDE_CONFIG_DIR", "MAFOLD_DRAFT"]);
    }

    #[tokio::test]
    async fn bash_runs_in_the_folder_and_says_how_it_ended() {
        let dir = folder("bash");
        std::fs::write(dir.join("here.txt"), "x").unwrap();
        let c = computer(&dir);
        let (text, failed, events) = run(&c, "Bash", json!({ "command": "ls && echo done" })).await;
        assert!(text.contains("here.txt") && text.contains("done"), "{text}");
        assert!(!failed);
        assert!(matches!(&events[0], AgentEvent::ToolCall { name, .. } if name == "Bash"), "the card first: {events:?}");
        let (text, failed, _) = run(&c, "Bash", json!({ "command": "echo oops >&2; exit 3" })).await;
        assert!(text.contains("oops") && text.contains("Exit code 3"), "{text}");
        assert!(failed);
    }

    /// `run_in_background` detaches the command the way Claude Code's hook
    /// does: registered under the turn's surface for the daemon to watch,
    /// in the folder, with the turn's env — and reaped when it ends, so the
    /// watcher's `kill(pid, 0)` doesn't take a zombie for a running task.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_background_command_outlives_the_call_and_is_registered() {
        let registry = crate::bgtasks::TEST_REGISTRY
            .get_or_init(|| {
                let d = std::env::temp_dir().join(format!("mf-bgwatch-{}", uuid::Uuid::new_v4()));
                std::fs::create_dir_all(&d).unwrap();
                d
            })
            .clone();
        let dir = folder("background");
        let tag = format!("conv-{}__chan__bot", uuid::Uuid::new_v4().simple());
        let c = Computer::new(dir.clone(), vec![("MAFOLD_SURFACE".into(), tag.clone())], super::super::TurnProc::default());
        let started = std::time::Instant::now();
        let (text, failed, events) = run(
            &c,
            "Bash",
            json!({ "command": "sleep 1; echo \"$MAFOLD_SURFACE\" > done.txt", "run_in_background": true }),
        )
        .await;
        assert!(!failed, "{text}");
        assert!(text.contains("Background task detached"), "{text}");
        assert!(started.elapsed() < Duration::from_secs(1), "the call returns before the command ends");
        assert!(
            matches!(&events[0], AgentEvent::ToolCall { input, .. } if input["run_in_background"] == true),
            "the card says it went to the background (the daemon counts it): {events:?}"
        );
        let mine: Vec<String> = std::fs::read_dir(&registry)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .filter(|n| n.starts_with(&format!("{tag}.")))
            .collect();
        for ext in ["sh", "log", "meta", "pid"] {
            assert!(mine.iter().any(|n| n.ends_with(&format!(".{ext}"))), "no .{ext}: {mine:?}");
        }
        let pid: i32 = std::fs::read_to_string(registry.join(mine.iter().find(|n| n.ends_with(".pid")).unwrap()))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let wrote = dir.join("done.txt");
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !wrote.exists() && std::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(std::fs::read_to_string(&wrote).unwrap().trim(), tag, "in the folder, with the turn's env");
        let until = std::time::Instant::now() + Duration::from_secs(5);
        // SAFETY: a plain probe of a pid this test started.
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "ended and reaped, not a zombie");
        for n in mine {
            let _ = std::fs::remove_file(registry.join(n));
        }
    }

    /// Ended at the timeout, not once its pipes had been waited on: those
    /// stay open while it runs, and it ran on for another five seconds
    /// (`win_bash_timeout_ends_what_it_started` caught it, 12-12).
    #[cfg(unix)]
    #[tokio::test]
    async fn bash_is_stopped_at_its_timeout_with_what_it_had_said() {
        let dir = folder("timeout");
        let c = computer(&dir);
        let started = std::time::Instant::now();
        let (text, failed, _) = run(&c, "Bash", json!({ "command": "echo first; sleep 2; echo late > late.txt", "timeout": 500 })).await;
        assert!(started.elapsed() < Duration::from_secs(2), "it ran on past its timeout");
        assert!(failed);
        assert!(text.contains("first") && text.contains("timeout"), "{text}");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!dir.join("late.txt").exists(), "the command ran on past its timeout");
    }

    /// What PowerShell is handed decodes to the command, whole, between the
    /// set-up and the exit — the exit on a line of its own, so a comment
    /// ending the command can't swallow it. A `using` stays first.
    #[test]
    fn powershell_gets_the_command_whole() {
        use base64::Engine as _;
        let command = "\"q\" 'a\\b' $env:X 你好 # the last word";
        let script = powershell_script(command);
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded(&script)).unwrap();
        let utf16: Vec<u16> = bytes.chunks(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        assert_eq!(String::from_utf16(&utf16).unwrap(), script);
        assert!(script.starts_with("try { [Console]::OutputEncoding"), "{script}");
        assert!(script.contains(&format!("\n{command}\n$__mafold_ok = $?;")), "{script}");
        assert!(powershell_script("  Using namespace System.Text; [StringBuilder]::new()").starts_with("  Using namespace"));
    }

    /// Too long for Windows' command line once encoded: refused, with what to
    /// do instead, and nothing started.
    #[tokio::test]
    async fn a_powershell_command_too_long_to_hand_over_is_refused() {
        let dir = folder("ps-long");
        let c = computer(&dir);
        let sh = Shell { program: dir.join("no-such-powershell"), hand: Hand::Encoded, name: "PowerShell 7", note: PWSH_NOTE };
        let (text, failed) = c.run_in(sh, &"x".repeat(13_000), BASH_DEFAULT).await;
        assert!(failed && text.starts_with("Not run: at 13000 characters") && text.contains("`Write`"), "{text}");
    }

    /// Harry's PC, 12-12: `X=abc; echo $X` printed an empty line, because
    /// WSL's `bash.exe` parsed the command before bash did. Git Bash gets it
    /// in a file instead, read once, by bash alone — the way taken here on
    /// plain bash — and the file is gone when the call is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_in_a_file_is_read_once_and_the_file_goes() {
        let dir = folder("script");
        let c = computer(&dir);
        let mark = uuid::Uuid::new_v4().simple().to_string();
        let sh = Shell { program: "bash".into(), hand: Hand::Script, name: "bash", note: "" };
        let (text, failed) = c.run_in(sh, &format!(r#"X=abc; echo "$X" '$X' 'a\\b' {mark}"#), BASH_DEFAULT).await;
        assert!(!failed, "{text}");
        assert_eq!(text, format!(r#"abc $X a\\b {mark}"#));
        let left = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("mafold-bash-"))
            .any(|e| std::fs::read_to_string(e.path()).is_ok_and(|s| s.contains(&mark)));
        assert!(!left, "the script outlived its call");
    }

    /// `mafold` in the shell is the daemon running it, however that daemon
    /// was started — here the test binary, by its bare name.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_shell_finds_this_binary_by_name() {
        let dir = folder("path");
        let c = computer(&dir);
        let name = crate::platform::current_exe().unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        let (text, failed, _) = run(&c, "Bash", json!({ "command": format!("command -v {name}") })).await;
        assert!(!failed && text.ends_with(&format!("/{name}")), "{text}");
    }

    /// What WSL's launcher got wrong on Harry's PC (12-12): the command parsed
    /// twice (`$X` blank, single quotes no help), and neither the turn's
    /// variables nor `mafold` across. Git Bash: read once, in the folder,
    /// with both.
    #[cfg(windows)]
    #[tokio::test]
    async fn win_bash_is_git_bash_and_reads_the_command_once() {
        assert_eq!(shell().name, "Git Bash", "{:?}", super::super::git_bash().map(|p| p.display().to_string()));
        let dir = folder("win-bash");
        std::fs::write(dir.join("here.txt"), "x").unwrap();
        let c = Computer::new(dir.clone(), vec![("MAFOLD_DRAFT".into(), "d-1".into())], super::super::TurnProc::default());
        let name = crate::platform::current_exe().unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        let command = format!(r#"X=abc; echo "$X" '$X' 'a\\b' "$MAFOLD_DRAFT" 你好; uname -s; ls here.txt; command -v {name}"#);
        let (text, failed, _) = run(&c, "Bash", json!({ "command": command })).await;
        assert!(!failed, "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.first().copied(), Some(r#"abc $X a\\b d-1 你好"#), "{text}");
        assert!(lines.get(1).is_some_and(|os| os.starts_with("MINGW") || os.starts_with("MSYS")), "not Git Bash: {text}");
        assert_eq!(lines.get(2).copied(), Some("here.txt"), "not in the folder: {text}");
        assert!(lines.get(3).is_some_and(|p| p.ends_with(&name) || p.ends_with(&format!("{name}.exe"))), "this binary isn't on its PATH: {text}");
    }

    /// Git Bash's `bash.exe` runs the real bash as a process of its own: a
    /// timeout ends that one too, and what it started.
    #[cfg(windows)]
    #[tokio::test]
    async fn win_bash_timeout_ends_what_it_started() {
        let dir = folder("win-timeout");
        let c = computer(&dir);
        let (text, failed, _) = run(&c, "Bash", json!({ "command": "echo first; sleep 8; echo late > late.txt", "timeout": 4000 })).await;
        assert!(failed && text.contains("first") && text.contains("timeout"), "{text}");
        tokio::time::sleep(Duration::from_secs(7)).await;
        assert!(!dir.join("late.txt").exists(), "the command ran on past its timeout");
    }

    /// Every PowerShell here: 5.1, which every Windows has, and 7 where it's
    /// installed (the CI image has both).
    #[cfg(windows)]
    fn powershells() -> Vec<Shell> {
        let five = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        assert!(five.is_file(), "no Windows PowerShell at {}", five.display());
        let mut all = vec![Shell { program: five, hand: Hand::Encoded, name: "Windows PowerShell 5.1", note: POWERSHELL_5_NOTE }];
        all.extend(super::super::resolve("pwsh").map(|program| Shell { program, hand: Hand::Encoded, name: "PowerShell 7", note: PWSH_NOTE }));
        all
    }

    /// No Git Bash (ops 12-12: plenty of people have none): PowerShell, 5.1
    /// and 7 alike, gets the command as written — its `"`s too, which
    /// `-Command` loses — in the folder, with the turn's variables and
    /// `mafold`, and says it in UTF-8.
    #[cfg(windows)]
    #[tokio::test]
    async fn win_powershell_reads_the_command_as_written() {
        let dir = folder("win-ps");
        std::fs::write(dir.join("here.txt"), "x").unwrap();
        let c = Computer::new(dir.clone(), vec![("MAFOLD_DRAFT".into(), "d-1".into())], super::super::TurnProc::default());
        let name = crate::platform::current_exe().unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        let command = format!(
            r#"$X = 'abc'; "$X" + ' $X a\b "q" ' + $env:MAFOLD_DRAFT + ' 你好'; Split-Path -Leaf (Get-Location).Path; Test-Path here.txt; (Get-Command {name}).Source"#
        );
        for sh in powershells() {
            let which = sh.name;
            let (text, failed) = c.run_in(sh, &command, BASH_DEFAULT).await;
            assert!(!failed, "{which}: {text}");
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.first().copied(), Some(r#"abc $X a\b "q" d-1 你好"#), "{which}: {text}");
            assert_eq!(lines.get(1).copied(), dir.file_name().and_then(|n| n.to_str()), "{which}, not in the folder: {text}");
            assert_eq!(lines.get(2).copied(), Some("True"), "{which}: {text}");
            assert!(lines.get(3).is_some_and(|p| p.ends_with(&format!("{name}.exe"))), "{which}, this binary isn't on its PATH: {text}");
        }
    }

    /// PowerShell's own exit code is 0 or 1; the call says what bash would:
    /// the last thing run's.
    #[cfg(windows)]
    #[tokio::test]
    async fn win_powershell_ends_as_the_last_thing_it_ran() {
        let dir = folder("win-ps-exit");
        let c = computer(&dir);
        for sh in powershells() {
            for (command, failed_as, says) in [
                ("Write-Output ok", false, "ok"),
                ("cmd /c exit 3", true, "Exit code 3"),
                ("cmd /c exit 3; Write-Output after", false, "after"),
                ("Get-Item nope.txt", true, "Exit code 1"),
                ("exit 5", true, "Exit code 5"),
            ] {
                let (text, failed) = c.run_in(sh.clone(), command, BASH_DEFAULT).await;
                assert!(failed == failed_as && text.contains(says), "{}, `{command}`: {text}", sh.name);
            }
        }
    }

    /// The timeout ends PowerShell and what it started.
    #[cfg(windows)]
    #[tokio::test]
    async fn win_powershell_timeout_ends_what_it_started() {
        for sh in powershells() {
            let which = sh.name;
            let dir = folder("win-ps-timeout");
            let c = computer(&dir);
            let started = std::time::Instant::now();
            let (text, failed) = c.run_in(sh, "Write-Output first; Start-Sleep 6; 'late' | Out-File late.txt", Duration::from_secs(2)).await;
            assert!(failed && text.contains("timeout"), "{which}: {text}");
            assert!(started.elapsed() < Duration::from_secs(5), "{which} ran on past its timeout");
            tokio::time::sleep(Duration::from_secs(6)).await;
            assert!(!dir.join("late.txt").exists(), "{which} ran on past its timeout");
        }
    }

    /// tplog 11-24: a photo sent to a Mafold Harness agent came back from
    /// `Read` as "binary file, not shown", and the agent fell back to OCR and
    /// pixel counts. A picture is now the picture, for the model; the card
    /// says what was looked at, never the base64.
    #[tokio::test]
    async fn read_shows_a_picture_to_the_model() {
        let dir = folder("picture");
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(40, 30).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        std::fs::write(dir.join("shot.png"), &png).unwrap();
        let c = computer(&dir);
        let (back, failed, events) = run(&c, "Read", json!({ "file_path": "shot.png" })).await;
        assert!(!failed);
        let parts: Value = serde_json::from_str(&back).expect("the kernel's shape");
        let parts = parts["mafold_content"].as_array().expect("mafold_content");
        assert_eq!(parts[0]["text"], "<image name=\"shot.png\" width=\"40\" height=\"30\">");
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        use base64::Engine as _;
        assert_eq!(url, format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png)), "small enough: as it is");
        let card = events.iter().find_map(|e| match e { AgentEvent::ToolResult { text, .. } => Some(text.clone()), _ => None }).unwrap();
        assert_eq!(card, "Looked at shot.png (40×30).");
    }

    /// Too big to send as it is: fitted into the edge, re-encoded.
    #[test]
    fn a_large_picture_is_fitted_before_the_model_sees_it() {
        let dir = folder("big-picture");
        let mut jpg = Vec::new();
        image::DynamicImage::new_rgb8(4000, 1000).write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        std::fs::write(dir.join("wide.jpg"), &jpg).unwrap();
        let Ok(Said::Picture { note, parts }) = read(&dir, &[], &dir, &json!({ "file_path": "wide.jpg" })) else { panic!("a picture") };
        assert_eq!(note, "Looked at wide.jpg (4000×1000, shown at 1568×392).");
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"), "{}", &url[..40]);
        use base64::Engine as _;
        let b = base64::engine::general_purpose::STANDARD.decode(&url["data:image/jpeg;base64,".len()..]).unwrap();
        assert_eq!(image::load_from_memory(&b).unwrap().width(), 1568);
    }

    /// The photos people send land outside the folder; `Read` opens them by
    /// the absolute path the message named — and only those, and only so.
    #[test]
    fn read_opens_what_people_sent_and_nothing_else_outside() {
        let dir = folder("sent-work");
        let sent = folder("sent-inbox");
        std::fs::write(sent.join("note.txt"), "hello").unwrap();
        let elsewhere = folder("sent-elsewhere");
        std::fs::write(elsewhere.join("secret.txt"), "no").unwrap();
        let path = sent.join("note.txt");
        let Ok(Said::Text(t)) = read(&dir, &[], &sent, &json!({ "file_path": path.to_string_lossy() })) else { panic!("opened") };
        assert_eq!(t, "     1\thello\n");
        let Err(why) = read(&dir, &[], &sent, &json!({ "file_path": "note.txt" })) else { panic!("relative is the folder's") };
        assert!(why.contains("can't read"), "{why}");
        let Err(why) = read(&dir, &[], &sent, &json!({ "file_path": elsewhere.join("secret.txt").to_string_lossy() })) else { panic!("refused") };
        assert!(why.contains("outside the working folder"), "{why}");
        let up = format!("{}/../{}/secret.txt", sent.display(), elsewhere.file_name().unwrap().to_string_lossy());
        assert!(read(&dir, &[], &sent, &json!({ "file_path": up })).is_err(), "`..` never climbs out of it");
    }

    #[tokio::test]
    async fn write_read_and_edit_a_file() {
        let dir = folder("files");
        let c = computer(&dir);
        let (text, failed, _) = run(&c, "Write", json!({ "file_path": "notes/a.md", "content": "one\ntwo\ntwo\n" })).await;
        assert!(!failed && text.starts_with("Created notes/a.md"), "{text}");
        let (text, _, _) = run(&c, "Read", json!({ "file_path": "notes/a.md" })).await;
        assert_eq!(text, "     1\tone\n     2\ttwo\n     3\ttwo\n");
        let (text, failed, _) = run(&c, "Edit", json!({ "file_path": "notes/a.md", "old_string": "two", "new_string": "2" })).await;
        assert!(failed && text.contains("appears 2 times"), "{text}");
        let (_, failed, _) = run(&c, "Edit", json!({ "file_path": "notes/a.md", "old_string": "one", "new_string": "1" })).await;
        assert!(!failed);
        let (_, failed, _) = run(&c, "Edit", json!({ "file_path": "notes/a.md", "old_string": "two", "new_string": "2", "replace_all": true })).await;
        assert!(!failed);
        assert_eq!(std::fs::read_to_string(dir.join("notes/a.md")).unwrap(), "1\n2\n2\n");
        let (text, failed, _) = run(&c, "Write", json!({ "file_path": "../escape.md", "content": "x" })).await;
        assert!(failed && text.contains("outside the working folder"), "{text}");
        assert!(!dir.parent().unwrap().join("escape.md").exists());
    }

    #[tokio::test]
    async fn glob_and_grep_skip_what_git_ignores() {
        let dir = folder("search");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "fn alpha() {}\n").unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() { alpha(); }\n").unwrap();
        std::fs::write(dir.join("target/gen.rs"), "fn alpha() {}\n").unwrap();
        // `ignore` honours .gitignore inside a git repository.
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let c = computer(&dir);
        let (text, _, _) = run(&c, "Glob", json!({ "pattern": "**/*.rs" })).await;
        let mut found: Vec<&str> = text.lines().collect();
        found.sort();
        assert_eq!(found, ["src/lib.rs", "src/main.rs"]);
        let (text, _, _) = run(&c, "Grep", json!({ "pattern": "alpha", "output_mode": "content" })).await;
        let mut found: Vec<&str> = text.lines().collect();
        found.sort();
        assert_eq!(found, ["src/lib.rs:1:fn alpha() {}", "src/main.rs:1:fn main() { alpha(); }"]);
        let (text, _, _) = run(&c, "Grep", json!({ "pattern": "main", "glob": "*.rs" })).await;
        assert_eq!(text, "src/main.rs");
    }

    #[test]
    fn a_long_output_loses_its_middle_not_its_end() {
        let text = format!("{}{}", "a".repeat(OUTPUT_CAP), "THE END");
        let capped = cap(text);
        assert!(capped.len() < OUTPUT_CAP + 100);
        assert!(capped.starts_with('a') && capped.ends_with("THE END"));
        assert!(capped.contains("characters cut"));
    }

    /// Start `program args` from a thread of its own, the way a daemon's
    /// worker starts a command, and let the thread end — which, for the
    /// kernel's parent-death signal, is the daemon dying. Its pid.
    #[cfg(target_os = "linux")]
    fn start_and_let_the_starter_end(program: &Path, args: &[&str], lifeline: bool) -> u32 {
        let (program, args) = (program.to_path_buf(), args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let mut cmd = crate::platform::command(&program);
                cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                if lifeline {
                    die_with_daemon(&mut cmd);
                }
                cmd.spawn().map(|c| c.id().unwrap()).unwrap_or_else(|e| panic!("couldn't start {}: {e}", program.display()))
            })
        })
        .join()
        .unwrap()
    }

    #[cfg(target_os = "linux")]
    fn reap(pid: u32) {
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
            libc::waitpid(pid as i32, std::ptr::null_mut(), 0);
        }
    }

    /// Linux: a command dies with the daemon that started it, however the
    /// daemon dies — kill -9, the OOM killer, a crash — where no shutdown
    /// handler runs; the kernel's parent-death signal is the lifeline. With
    /// none, the child of a starter that is gone lives on (the control).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_dies_with_the_daemon_that_started_it() {
        let sleep = Path::new("sleep");
        let with = start_and_let_the_starter_end(sleep, &["30"], true);
        let without = start_and_let_the_starter_end(sleep, &["30"], false);
        let gone = crate::platform::wait_until(Duration::from_secs(3), || !crate::platform::pid_running(with));
        let survived = crate::platform::pid_running(without);
        reap(with);
        reap(without);
        assert!(gone, "the command outlived the daemon that started it");
        assert!(survived, "without the lifeline the child lives on — so it is the lifeline that ended it");
    }
}
