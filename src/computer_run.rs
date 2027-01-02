//! `mafold computer …` — a program for the person's own apps on this computer,
//! through the Mafold desktop app (its cap `computer-runs`, flag
//! `computerRuns`, macOS; ops 12-24: computer use whatever the model). The same
//! shape as `mafold browser run` (browser.rs), which has the wire and what is
//! printed: the whole job handed over once as JavaScript, through a door of
//! its own (`~/.mafold/computer-door.json`), and its log, pictures and value
//! back. The app asks the person once per agent and app.
//!
//! Not computer.rs: that is the `computer` connection's executor, which takes
//! `computer.run` from an agent on another machine to the same door.

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Subcommand;

use crate::browser::{knock, read_program, run_here, Lent};
use crate::client::Client;

/// What a desktop app with no key here means, said once.
pub(crate) const NO_APP: &str = "the Mafold desktop app on this computer isn't lending the apps here now: it does on a Mac, while it's \
open and signed in, for an account with computer use on";

#[derive(Subcommand)]
pub enum ComputerCmd {
    /// Run a JavaScript program that works in the apps on this Mac, through
    /// the Mafold desktop app, in the background: your owner goes on in theirs.
    ///
    /// Write the whole job as one program and hand it over once: what it logs
    /// is printed as it comes, each `shot` is saved as a .jpg (the path is
    /// printed), and what it returns is printed last, as `result: <JSON>`. The
    /// app asks your owner once for each app. The apps you open are moved to a
    /// screen of your own that they don't see while you work and put back when
    /// you end, so your owner's screen stays theirs; Mafold's icon in the menu
    /// bar says you are at work, with Take over and Stop. That goes for every
    /// app, one they have open or are in as well: never worked in where it was.
    /// One another agent is working in is yours when that one ends.
    /// Ctrl-C stops the program. Up to three programs run at once.
    ///
    /// The first time, your owner turns on two macOS settings, and macOS may
    /// restart Mafold for them: wait, the program starts again from the top
    /// by itself once Mafold is back (it had touched no app yet).
    ///
    /// The program is the body of an async function, given:
    ///
    ///   computer.open(name)      an app, by name or bundle id, opened behind what your owner has in front
    ///   computer.apps()          the apps here: [{id, name, running, use}]; `use` is "yes" (once your owner
    ///                            says so), "look" (terminals: seen, not touched) or "no" (password managers,
    ///                            System Settings, Mafold itself)
    ///   computer.screen(where)   before the first open, only if your owner asked for it: 2 or 3 works on that
    ///                            monitor of theirs
    ///   computer.ask(why)        hand the app to your owner for a step only they do (a password, a code) and
    ///                            wait until they hand it back
    ///   console.log(...)         printed here
    ///   sleep(ms)
    ///
    /// and for each app:
    ///
    ///   app.windows()            [{id, title, w, h, shown}], the front one first
    ///   app.look({find})         → {window, title, w, h, text, items: [{ref, role, name, value}], note}
    ///   app.shot(name)           → {name, window, w, h}; the picture is saved here
    ///   app.click(target, {count: 2, button: "right"})
    ///                            target: a ref from the last look ("e12"), the words on the thing, or a point
    ///                            of the last picture, {x, y}
    ///   app.type(text, {at: target})
    ///                            type into a field; without `at`, where the app's own cursor is
    ///   app.fill(target, text)   write over what a field holds
    ///   app.key("cmd+s")         Enter Tab Escape Space Backspace, arrows, Home End PageUp PageDown, F1-F12, a
    ///                            letter or a digit, with cmd ctrl option shift fn
    ///   app.scroll(by, {at})     down by that many notches (negative: up)
    ///
    /// Each takes `window: id` for a window that isn't the front one. click,
    /// type, key and scroll answer {done: "confirmed"} or {done: "unsure"}:
    /// after an unsure one, look before the next step. Some apps take nothing
    /// in the background and say so: `front: true` brings the window to the
    /// front for that one step, and your owner's back after.
    ///
    /// An app that draws its own window names little in a look (`note` says
    /// so): take a shot, open the picture, and use {x, y} of it in your next
    /// program.
    /// An app that is a web page inside (Orca, Slack, VS Code) names its things
    /// but takes no `type` from behind: write a field with
    /// app.fill(ref, text), all of what it should hold.
    ///
    /// Never a password field: typing there throws (`password`). A press that
    /// sends, pays or deletes is shown to your owner first, and so is Return
    /// (a new line in `type` too), which sends in a chat; the run waits for
    /// their answer. A no throws (`declined`): leave it as it is, don't try it
    /// another way, tell them. `fill` writes several lines without Return.
    /// When your owner uses the app themselves the run waits until they hand
    /// it back; Escape twice there stops it. Never send, pay or delete what
    /// they didn't ask you to. For the web, `mafold browser run`.
    ///
    /// Example:
    ///
    ///   const notes = await computer.open("Notes");
    ///   await notes.key("cmd+n");
    ///   await notes.type("Groceries\n- eggs");
    ///   await notes.shot("note");
    ///   return (await notes.look()).title;
    #[command(verbatim_doc_comment)]
    Run {
        /// The program: a .js file on this machine, or `-` to read it from stdin.
        #[arg(required_unless_present = "code", conflicts_with = "code")]
        script: Option<String>,
        /// The program itself, instead of a file.
        #[arg(short = 'c', long)]
        code: Option<String>,
        /// Seconds the program may take: 1–3600. Default 600.
        #[arg(long)]
        timeout: Option<u64>,
        /// Where its pictures go. Default: a folder of the run's own in the
        /// system's temp.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Print one JSON object when it ends (result, log, pictures) instead
        /// of the text as it comes.
        #[arg(long)]
        json: bool,
    },
    /// Whether the desktop app on this computer lends the apps here now.
    Status,
}

pub async fn run(cmd: ComputerCmd, client: &Client) -> Result<()> {
    match cmd {
        ComputerCmd::Run { script, code, timeout, out, json } => {
            let program = read_program(code, script.as_deref())?;
            // A guest's turn never works in the owner's apps: the app's yes
            // was the owner's.
            if crate::turnenv::skill_plugins().is_some() {
                bail!("this turn is a guest's: the apps here are your owner's, so only their turns use them");
            }
            run_here(client, Lent::Computer, program, "default".into(), Vec::new(), Vec::new(), timeout, out, json, None).await
        }
        ComputerCmd::Status => {
            match knock(client, Lent::Computer).await? {
                Ok(app) => println!("open: the desktop app {app} lends the apps on this computer"),
                Err(e) => println!("closed: {e:#}"),
            }
            Ok(())
        }
    }
}
