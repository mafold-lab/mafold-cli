//! mafold-cli — Mafold from your terminal.
//!
//!   mafold agent --token mb_… --workdir ~/repo   # run Claude Code as your bot
//!   mafold --token mb_… chats                     # list conversations
//!   mafold --token mb_… send @alice "hi there"    # send a message
//!
//! Auth is a bot token (`mb_…`) via --token or $MAFOLD_BOT_TOKEN.

mod account_health;
mod accounts;
mod agent;
mod apps;
mod ask_hook;
mod bash_hook;
#[cfg(windows)]
mod background_windows;
mod bgtasks;
mod bot_token;
mod cards;
mod cardtags;
mod channels;
mod chat;
mod client;
mod commands;
mod compact_hook;
mod computer;
mod computer_run;
mod conceal;
mod connection;
mod control;
mod d1;
mod daemon;
#[cfg(debug_assertions)]
mod dev_wallet_turn;
mod diagnose;
mod doing;
mod discover;
mod drafts;
mod drive;
mod flagcmd;
mod flags;
mod garden;
mod inline_draft;
mod fuel;
mod harness;
mod history;
mod inbox;
mod install;
mod installed;
mod langpack;
mod lifecycle;
mod logfile;
mod machine;
mod mail;
mod mcp_link;
mod mcp_stdio;
mod msgops;
mod pair;
mod pending;
mod permission_mcp;
mod platform;
mod proxy;
mod room;
mod plugincmd;
mod runtime_login;
mod sandbox;
mod browser;
mod panel;
mod seat_usage;
mod seat_watch;
mod session;
mod session_life;
mod settings;
mod sites;
mod steer_hook;
mod supervisor;
mod team;
mod thumb;
mod turnenv;
mod update;
mod vault;
mod video;
mod wallet;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use client::{Client, Dest};

#[derive(Parser)]
#[command(
    name = "mafold",
    version,
    about = "Mafold from your terminal — CLI client + coding-agent daemon (Claude Code, Codex, …)"
)]
struct Cli {
    #[arg(
        long,
        env = "MAFOLD_BASE",
        default_value = "https://api.mafold.com",
        global = true
    )]
    base: String,
    /// A credential: never echo its value in `--help` (clap prints env values
    /// by default, which put a live session token into an agent's transcript).
    #[arg(long, env = "MAFOLD_BOT_TOKEN", global = true, hide_env_values = true)]
    token: Option<String>,
    /// Act as this logged-in human account (default: the current one).
    /// Applies to every command that speaks as a person — `connection`,
    /// `report`, and the control plane.
    #[arg(long, env = "MAFOLD_ACCOUNT", global = true)]
    account: Option<String>,
    /// Turn off automatic updates (otherwise checked every 10 minutes).
    #[arg(long, env = "MAFOLD_NO_AUTO_UPDATE", global = true)]
    no_auto_update: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run an agent harness as your bot (daemon): receive messages, reply with
    /// the local agent CLI in the working directory.
    Agent {
        /// Working directory the harness runs in. If omitted, the bot's
        /// owner-set server config (`cwd`/`workdir`) is used, else the current
        /// directory. An explicit flag always wins over the server config.
        #[arg(long, env = "MAFOLD_WORKDIR")]
        workdir: Option<String>,
        /// Which agent harness to drive: claude-code (default), mafold-harness,
        /// codex, kimi-code. (Others land as they're implemented.)
        #[arg(long, env = "MAFOLD_HARNESS", default_value = "claude-code")]
        harness: String,
        /// Run in the background (detached from the terminal) so it keeps
        /// running after you close the shell. Logs to ~/.mafold/agent.log.
        #[arg(long, short)]
        detach: bool,
        /// Run the INBOX loop instead of the bot loop: look at the account's
        /// chats the way a person does (events + heartbeat), think, and speak
        /// only through `mafold send` / `mafold react` — the turn's own text
        /// goes to a log, never into a chat. Works for any account, human or
        /// bot (`--account <name>` for a human). See `.docs/clone-ceo-v1.md`.
        #[arg(long)]
        inbox: bool,
        #[command(flatten)]
        inbox_opts: inbox::InboxOpts,
    },
    /// Stop a background agent started with `agent --detach`.
    Stop,
    /// Show whether a background agent is running.
    Status {
        /// One JSON object for a program to read (the desktop app): version,
        /// this binary, the supervisor and the binary its service is
        /// registered against, accounts, daemons, harnesses, vault.
        #[arg(long)]
        json: bool,
    },
    /// Update mafold to the latest release.
    Update {
        /// Switch this machine's release channel, then update into it.
        ///
        /// `stable` (default) follows the releases Mafold has promoted.
        /// `nightly` takes every release the moment it is out, before stable
        /// does. `dev` follows builds made by hand to try one on a real
        /// machine. The choice is sticky (`~/.mafold/channel`): the supervisor
        /// and every agent here follow it until you switch back with
        /// `--channel stable`. `mafold status` says which one this is.
        #[arg(long, value_name = "stable|nightly|dev", value_parser = ["stable", "nightly", "dev"])]
        channel: Option<String>,
        /// Only ask whether a newer release is out — nothing is downloaded or
        /// installed.
        #[arg(long)]
        check: bool,
        /// Turn this computer's automatic updates on or off — a setting
        /// (`~/.mafold/auto-update`) the supervisor reads on every pass.
        /// Installs nothing; the service and its bots are left as they are.
        #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
        auto_update: Option<String>,
        /// One JSON object for a program to read (the desktop app).
        #[arg(long)]
        json: bool,
    },
    /// Install a coding-agent runtime (claude-code / codex / kimi-code; Mafold
    /// Harness is part of mafold). No argument lists the runtimes + their
    /// install state.
    Install {
        /// The runtime to install; omit to list all with their state.
        tool: Option<String>,
        /// Don't ask before running the official installer.
        #[arg(long, short)]
        yes: bool,
    },
    /// List your conversations.
    Chats,
    /// Read a conversation's recent messages. `mafold read` with no argument
    /// reads the room this turn is in; naming a room you are NOT in asks its
    /// people for a ticket instead of failing (exit 3 = waiting on their tap).
    ///
    /// The counterpart to `send`: until this existed the CLI could write to any
    /// conversation it could name and read none of them.
    Read {
        /// Conversation id, @username, or a name from `mafold chats`.
        chat: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Read a forum channel (id or #name). Inside a channel turn, this
        /// turn's own conversation already defaults to the turn's channel.
        #[arg(long)]
        channel: Option<String>,
        /// Read the main timeline (#all), even inside a channel turn.
        #[arg(long, conflicts_with = "channel")]
        main: bool,
        /// Read a thread: any message in it (`mafold read` marks the ones with
        /// a thread under them). Inside a thread turn, this turn's own
        /// conversation already defaults to the turn's thread.
        #[arg(long, value_name = "MESSAGE", conflicts_with_all = ["channel", "main"])]
        thread: Option<String>,
        /// Read the timeline this turn's thread hangs from.
        #[arg(long, conflicts_with_all = ["channel", "main", "thread"])]
        up: bool,
        /// Download the transcript's photos and files to ~/.mafold/attachments
        /// and print each one's path, so the agent can actually open them.
        /// Off by default: a long page of a photo-heavy room is a lot of bytes
        /// to fetch for a question about the text.
        #[arg(long)]
        media: bool,
        /// Machine-readable page, for code rather than for a model.
        #[arg(long)]
        json: bool,
        /// Only what you haven't read yet (as many as the chat's unread badge,
        /// capped by --limit), then mark it read — what opening a chat does.
        #[arg(long)]
        unread: bool,
        /// Accepted for old scripts; every row now shows its id.
        #[arg(long, hide = true)]
        ids: bool,
    },
    /// Print one message exactly as it was sent — every card whole, nothing
    /// folded or rewritten. What a `[folded: …]` note in a history points at.
    Msg {
        /// The message id (`mafold read` shows it on every row).
        id: String,
        /// The message as the API returns it, for code rather than for a model.
        #[arg(long)]
        json: bool,
    },
    /// Chat-history tickets: ask for one, see what you hold, revoke one you gave.
    Access {
        #[command(subcommand)]
        cmd: chat::AccessCmd,
    },
    /// A message's card state: what a card's readers wrote (votes, a shared
    /// list, moves) and what its sender put there — read what you may, write
    /// as yourself. `mafold msg` lists it too.
    State {
        #[command(subcommand)]
        cmd: chat::StateCmd,
    },
    /// Rooms: a global id with state items — `mafold state`'s items, lists
    /// and revisions, readable from any chat, card or agent its lists admit
    /// (`.docs/rooms-v1.md`). Make one, read and write it, watch it change.
    Room {
        #[command(subcommand)]
        cmd: room::RoomCmd,
    },
    /// Send a message. <chat> is a conversation id or a @username.
    Send {
        chat: String,
        /// Send into a forum channel (id or #name). Inside a channel turn, a
        /// send to the turn's own conversation already goes to the turn's
        /// channel; elsewhere the default is the main timeline.
        #[arg(long)]
        channel: Option<String>,
        /// Send to the main timeline (#all), even inside a channel turn.
        #[arg(long, conflicts_with = "channel")]
        main: bool,
        /// Send into a thread: any message in it, or one to start a thread
        /// under. Inside a thread turn, a send to the turn's own conversation
        /// already goes to the turn's thread.
        #[arg(long, value_name = "MESSAGE", conflicts_with_all = ["channel", "main"])]
        thread: Option<String>,
        /// Take a conclusion out of a thread: post on the timeline the thread
        /// hangs from, quoting what was asked (--reply to quote something
        /// else). The turn's own thread, or the one named by --thread.
        #[arg(long, conflicts_with_all = ["channel", "main"])]
        up: bool,
        /// Quote-reply to this message id (`mafold read --ids` shows them).
        #[arg(long)]
        reply: Option<String>,
        /// Inside an inbox turn, a send is held back when someone spoke there
        /// since the agent last looked (it prints what is new instead). Send
        /// it as written regardless.
        #[arg(long)]
        anyway: bool,
        /// Read the text from a file instead.
        #[arg(long, conflicts_with = "text")]
        file: Option<String>,
        /// Put a file in the message — a picture, a clip, any file (or a
        /// public http(s) URL, which the server fetches); repeat for several.
        /// Every file is uploaded first, then the text and the files go out as
        /// ONE message, so whoever it wakes gets the picture with the words.
        /// The kind is read from the bytes, as `mafold attach` does. With
        /// --attach the text may be left out. If any upload fails, nothing is
        /// sent.
        #[arg(long, value_name = "PATH")]
        attach: Vec<String>,
        /// Also upload each picture's untouched original, as `mafold attach
        /// --original` does: readers see the view fitted into 2560 and can
        /// open or download the original.
        #[arg(long, requires = "attach")]
        original: bool,
        /// Your own id for this send, passed on as its `client_msg_id`: the
        /// same id again in the same chat gets back the message the first send
        /// made instead of posting a second — so with it, a send whose answer
        /// is lost on the way back is retried.
        #[arg(long, value_name = "ID", value_parser = non_blank_id)]
        client_id: Option<String>,
        /// The text (words are joined with spaces), or `-` to read it from
        /// stdin. Options go before it: from its first word on, everything is
        /// the text.
        #[arg(trailing_var_arg = true, required_unless_present_any = ["file", "attach"])]
        text: Vec<String>,
    },
    /// Inside your turn: say what you are doing on the working card's line
    /// (at most 20 Chinese characters / 40 letters; each one replaces the one
    /// before). No message is sent.
    Doing {
        /// What you are doing, e.g. 在合并 #2102.
        #[arg(trailing_var_arg = true, required = true)]
        text: Vec<String>,
    },
    /// Fold messages behind a one-line pill everyone in the chat sees (a
    /// capsule): the lead of a team round folds what came between the question
    /// and its conclusion. Anyone can open it or take it away.
    Capsule {
        /// The conversation id.
        chat: String,
        /// The messages to fold (`mafold read --ids` shows them).
        #[arg(required = true)]
        messages: Vec<String>,
        /// What the pill says, one line.
        #[arg(long)]
        summary: String,
    },
    /// React to a message with an emoji (`--remove` takes it back).
    React {
        /// The message id (`mafold read --ids` shows them).
        message: String,
        emoji: String,
        #[arg(long)]
        remove: bool,
    },
    /// Tap a button on a card, exactly as a person's tap does — stop a reply
    /// that is being written (`stop`), answer a question card (`ask:answer
    /// <answer>`), a permission prompt (`perm:answer Allow`), … Whether you may
    /// is decided where it always is, by who tapped. Afterwards the message is
    /// read back and shown as it is now: a refusal only ever shows up as a
    /// pop-up on a screen, so the message itself is the proof.
    Tap {
        /// The message the card is in (`mafold read --ids` shows ids).
        message: String,
        /// The button's action, as the card sends it: `stop`, `ask:answer`, `perm:answer`, …
        action: String,
        /// What the button carries — the answer for `ask:answer`, the verdict for `perm:answer`.
        value: Option<String>,
        /// A structured payload instead of `value`, as JSON.
        #[arg(long, conflicts_with = "value")]
        fields: Option<String>,
    },
    /// Attach local files to the reply you are streaming right now — images,
    /// clips, documents. Run by an AGENT mid-turn (the daemon presets
    /// MAFOLD_DRAFT), so what it just made arrives in the same bubble as the
    /// text about it. The kind is read from the bytes: an image becomes a photo,
    /// a clip becomes a player, anything else becomes a file card — unless
    /// `--sticker` says a picture is a sticker. A public http(s) URL is
    /// accepted too: the SERVER fetches it, so a clip parked on a vendor CDN
    /// never comes down this machine's uplink.
    Attach {
        /// Files on this machine.
        #[arg(required = true)]
        files: Vec<String>,
        /// Message to attach to. Defaults to `$MAFOLD_DRAFT` — the in-flight
        /// reply — which is what an agent almost always wants.
        #[arg(long)]
        message: Option<String>,
        /// Send each picture as a STICKER — drawn bare at sticker size, no
        /// bubble, no full-screen viewer — instead of a photo. It also joins
        /// this account's sticker library, as a sticker sent from the composer
        /// does. Pictures only: png, jpeg, gif (animates) or webp.
        #[arg(long)]
        sticker: bool,
        /// What the sticker reads as where a picture can't be shown — a push
        /// notification, a quoted reply: `--emoji 😂`.
        #[arg(long, requires = "sticker")]
        emoji: Option<String>,
        /// Also upload each picture's untouched original. A picture goes up as
        /// a view fitted into 2560 (screenshots lossless, photos JPEG q85) —
        /// what everyone sees and models read; with this, readers can open the
        /// original too. Pictures that already fit go up as they are anyway.
        #[arg(long, conflicts_with = "sticker")]
        original: bool,
    },
    /// What a public web page says about itself — title, site, description,
    /// its own picture (og:image), icon and first body images with their alt
    /// text. For an AGENT about to put a page's real picture in a reply
    /// (`mafold/media`): web tools hand back a page's text, never its picture
    /// addresses. Read-only; the server fetches the page.
    Unfurl {
        /// The page (public http/https).
        url: String,
        /// Print the raw JSON instead of readable lines.
        #[arg(long)]
        json: bool,
    },
    /// Mafold's help library — the articles Mafold Cloud agents look things up
    /// in (agents, cards, apps, wallet, connections, chats, routines,
    /// troubleshooting). Search it before telling anyone how Mafold works:
    /// `mafold docs "定时提醒"`, then `mafold docs --topic routines`. No query
    /// lists the topics.
    Docs {
        /// What to look for, in English or Chinese.
        query: Option<String>,
        /// Read one topic in full instead.
        #[arg(long, conflicts_with = "query")]
        topic: Option<String>,
        /// Print the raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// Draw a live card as a group's cover — one published card's tag,
    /// `{% owner/slug k="v" /%}` — or `--clear` it so the picture shows again.
    /// Needs the group's edit-info permission. Setting it again with new
    /// attributes is how a stats cover stays current.
    Cover {
        /// The group's id.
        chat: String,
        /// The card tag (quote it).
        card: Option<String>,
        #[arg(long, conflicts_with = "card")]
        clear: bool,
    },
    /// An agent's inline card: what the panel over the input shows while
    /// someone types `@you …`. `set <owner/slug>` shows that card (it gets
    /// `query` and `agent`), `--hint` is the panel's top-right words;
    /// `--clear` takes the panel away. No arguments: what is set now.
    Inline {
        /// The card's `owner/slug`, published already.
        card: Option<String>,
        /// The panel header's right-hand words, 32 characters at most
        /// ("free until you tap").
        #[arg(long, conflicts_with = "clear")]
        hint: Option<String>,
        #[arg(long, conflicts_with = "card")]
        clear: bool,
    },
    /// An agent's panel card: the fixed full-width × 208px area at the top of
    /// the chat's ☰ menu in a DM with you. The card gets `agent` (you), `conv`
    /// (the chat) and `data` (a JSON object you set, 8 KB at most). No
    /// subcommand: what is set now; `--clear` takes the area away.
    Panel {
        #[command(subcommand)]
        cmd: Option<PanelCmd>,
        #[arg(long)]
        clear: bool,
    },
    /// Manage a forum's channels (list/create/rename/close/pin/stack/delete).
    ///
    /// One piece of work, one channel: before you start a new topic in a chat,
    /// `list` its channels; if none fits, `create` one and do the work in it
    /// (`mafold send <chat> --channel <id or #name> …`, @-ing whoever you hand it
    /// to). Inside a channel turn, `mafold send` / `mafold read` for that
    /// conversation already go to the turn's channel; `--main` is for what truly
    /// belongs in #all. If only managers may open channels in a room, use the
    /// closest existing one and say so. When the work is done and accepted,
    /// `close` it — only channels you opened.
    Channels {
        #[command(subcommand)]
        cmd: channels::ChannelsCmd,
    },
    /// A group's Space on this computer (`~/.mafold/drives/groups/<id>/`,
    /// kept both ways around your turns there): `get` brings one of its
    /// pictures, videos or sounds, which aren't copied here with the rest.
    Space {
        #[command(subcommand)]
        cmd: team::SpaceCmd,
    },
    /// Your D1 databases (list/create/info/rename/execute/bookmark/restore/
    /// delete/undelete) — shaped like `wrangler d1`. A bot works in its
    /// owner's account.
    D1 {
        #[command(subcommand)]
        cmd: d1::D1Cmd,
    },
    /// Cards on a person's Garden wall: put one up (any published card, drawing
    /// a garden/<name>.json in your Space), take it down, arrange — once they
    /// allow it on the consent card (`mafold garden ask`).
    Garden {
        #[command(subcommand)]
        cmd: garden::GardenCmd,
    },
    /// Your mafold.app sites: deploy a folder, list, remove — and a site's own
    /// Worker (its backend, your D1 databases bound in).
    Sites {
        #[command(subcommand)]
        cmd: sites::SitesCmd,
    },
    /// Your credentials at third parties (Claude Code, Anthropic, OpenAI,
    /// Codex, Notion, Figma) — encrypted so only your own devices can read
    /// them. `mafold connection list` to see them.
    Connection {
        #[command(subcommand)]
        cmd: connection::ConnectionCmd,
    },
    /// Lend THIS machine to a Mafold account without signing in: it gets one
    /// connection's key and may answer for that, and holds no session, no
    /// master key and no socket. For a box you don't trust with your account.
    Pair {
        /// What to call this machine in the approval screen. Defaults to its
        /// hostname.
        #[arg(long)]
        name: Option<String>,
        /// Forget the pairing stored on this machine. Does NOT revoke it on
        /// the account — that is `deleteConnection`, or the key in Settings.
        #[arg(long)]
        forget: bool,
    },
    /// Pin a message in the current conversation — by default the reply you are
    /// writing right now (inside an agent turn). Prints the pinned id.
    Pin {
        /// Message id; omit to pin the reply in flight.
        message: Option<String>,
        /// Conversation (id, @username or name); default = this turn's.
        #[arg(long)]
        chat: Option<String>,
        /// Remove the pin instead.
        #[arg(long)]
        unpin: bool,
    },
    /// Replace the text of a message you sent (e.g. the pinned record).
    Edit {
        /// The message to rewrite.
        message: String,
        /// The full new text, or `-` to read it from stdin.
        text: Option<String>,
        /// Read the full new text from a file instead.
        #[arg(long)]
        file: Option<String>,
        /// Replace only the reply's lead — its words after the work log and
        /// before its first card — and keep every card as it is.
        #[arg(long)]
        lead: bool,
    },
    /// Video generation (agent tool surface): models / submit / status / cancel.
    /// Prices are list prices for the estimate; the bill is the vendor's own
    /// token count on the finished job. A finished clip is already landed
    /// server-side (24 h vendor links never reach the chat).
    Video {
        #[command(subcommand)]
        cmd: video::VideoCmd,
    },
    /// Python in the reply's own sandbox (agent tool surface): run / end. One
    /// sandbox per reply — 1 vCPU, 3 GiB, no network — that ends with it; what
    /// the code writes to /mnt/data/out lands on the reply. The server decides
    /// who may run code and bills the agent's owner (flag `pySandbox`).
    Sandbox {
        #[command(subcommand)]
        cmd: sandbox::SandboxCmd,
    },
    /// The browser of the Mafold desktop app on this computer (agent tool
    /// surface): run / status. A whole JavaScript program handed over once,
    /// run in tabs the app opens in the background of the person's tab row;
    /// its log, pictures and value come back. The app asks the person once
    /// (flag `browserRuns`).
    Browser {
        #[command(subcommand)]
        cmd: browser::BrowserCmd,
    },
    /// The apps on this Mac, through the Mafold desktop app (agent tool
    /// surface): run / status. A whole JavaScript program handed over once
    /// that looks, clicks and types in the background; its log, pictures and
    /// value come back. The app asks the person once per app (flag
    /// `computerRuns`).
    Computer {
        #[command(subcommand)]
        cmd: computer_run::ComputerCmd,
    },
    /// Feature flags, with this identity's own token: list / show / add /
    /// remove / set / delete / check. The server decides who may
    /// (`flags.read` / `flags.write` — an agent holds them through its
    /// owner's agents' grant); every change is audited, and undone on the
    /// admin portal's Flags page.
    Flags {
        #[command(subcommand)]
        cmd: Option<flagcmd::FlagsCmd>,
    },
    /// The plugins of an agent's TypeScript loop (`mafold.harness.ts`), kept
    /// as `[run] plugins` in its mafold.toml on this computer: list / add
    /// <npm package> / remove / on / off. Takes effect from its next reply.
    Plugins {
        /// Whose: an agent's handle (`ada:lily`). Default: this login's own.
        #[arg(long, global = true)]
        agent: Option<String>,
        #[command(subcommand)]
        cmd: Option<plugincmd::PluginsCmd>,
    },
    /// Token wallet: balances / transfer / convert / rates / history / grants.
    Wallet {
        #[command(subcommand)]
        cmd: wallet::WalletCmd,
    },
    /// Your mailbox at mafold.com: address / list / read / wait / raw /
    /// block / blocks / delete. Receive only. An agent's address is
    /// `owner.label@mafold.com`, and `--as` lets its owner read it. Mail is
    /// an outside sender's words, so `read` and `wait` print it marked as such.
    Mail {
        #[command(subcommand)]
        cmd: mail::MailCmd,
    },
    /// Author, preview, and publish developer cards.
    Cards {
        #[command(subcommand)]
        cmd: cards::CardsCmd,
    },
    /// Author, preview, and publish developer mini-apps — and call an app's
    /// own backend (`mafold app methods` / `mafold app call`).
    #[command(alias = "app")]
    Apps {
        #[command(subcommand)]
        cmd: apps::AppsCmd,
    },
    /// Publish the cloud language packs (langpacks/*.json) — first-party only.
    Langpack {
        #[command(subcommand)]
        cmd: langpack::LangpackCmd,
    },

    // ── multi-daemon supervisor: one daemon per bot ──
    /// Add a bot daemon to the local config. Signed in (`mafold login`) as the
    /// bot's owner, the name is all it takes — the token comes from your login;
    /// otherwise pass --token.
    Add {
        /// The bot username (also the daemon's pid/log name).
        name: String,
        /// Where it works. Default: the folder you run this in.
        #[arg(long, env = "MAFOLD_WORKDIR")]
        workdir: Option<String>,
        /// Local harness hint; the server (getMe) is authoritative at runtime.
        #[arg(long)]
        harness: Option<String>,
        /// Extra environment for this daemon (repeatable, KEY=VALUE) — e.g.
        /// `--env CLAUDE_SECURESTORAGE_CONFIG_DIR=~/.mafold/claude-accounts/work`
        /// pins it to one Claude login (see `/login <name>` for adding logins)
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Create the agent first if you have none by this name, signed in with this (e.g. `--harness mafold-harness --fuel wallet` runs it on your wallet); an existing agent keeps its own.
        #[arg(long)]
        fuel: Option<String>,
        /// With --fuel: the model the new agent starts on.
        #[arg(long, requires = "fuel")]
        model: Option<String>,
    },
    /// Remove a bot daemon from the local config (stops it too).
    Rm { name: String },
    /// Start the supervisor, now and on every login — keeps all configured
    /// daemons running + owns updates. Succeeds only once it is running.
    Up {
        /// Move the service here onto THIS mafold when another install set it
        /// up (or it was started by hand, or registered with
        /// --no-auto-update): waits for replies in progress, restarts every
        /// bot once from this binary, and registers it to run this one.
        /// Exit status 2 when it ran but couldn't be confirmed.
        #[arg(long)]
        adopt: bool,
        /// With --adopt: say whose the service is and what adopting it would
        /// do (the bots it restarts); change nothing.
        #[arg(long, requires = "adopt")]
        check: bool,
        /// With --adopt: one JSON object instead of lines (for the desktop app).
        #[arg(long, requires = "adopt")]
        json: bool,
    },
    /// Stop the supervisor + all daemons, until `mafold up`. With a name, stop
    /// just that daemon — while the supervisor runs, it starts it again within
    /// ~10s (a restart). Waits for each to exit; fails if one doesn't.
    Down { name: Option<String> },
    /// Restart one bot: the supervisor stops its daemon and starts it again.
    /// Done once the new one is read back running — exit status 2 when it
    /// was asked but couldn't be confirmed. Replies it was writing are picked
    /// back up.
    Restart {
        /// The bot, as in `mafold status`.
        name: String,
        /// Print the outcome as one JSON object, for a program to read (the
        /// desktop app).
        #[arg(long)]
        json: bool,
    },
    /// Show the last lines of a bot's log — or, with no name, the supervisor's
    /// (the background service). Logs move aside to `<log>.1` past 10 MB.
    Logs {
        /// The bot (as in `mafold status`). Leave out for the supervisor's log.
        name: Option<String>,
        /// How many lines.
        #[arg(short = 'n', long, default_value_t = 40)]
        lines: usize,
        /// Keep printing what gets written, until interrupted.
        #[arg(short, long)]
        follow: bool,
        /// One JSON object per line, for a program to read (the desktop app).
        #[arg(long)]
        json: bool,
    },
    /// Write a diagnostics file to send to whoever helps you: this computer's
    /// status, its bots' settings (no tokens) and the end of each log, with
    /// tokens and email addresses masked — and no conversations.
    Diagnose {
        /// Where to write it (default: mafold-diagnose-<time>.json here).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Print where it went as JSON.
        #[arg(long)]
        json: bool,
    },

    // ── human control plane (New-Bot harness recommendation + provisioning) ──
    /// Log in your HUMAN account so the Mafold app can recommend a harness from
    /// this machine (and soon auto-provision bots). Reports installed harnesses.
    Login {
        #[arg(long)]
        username: Option<String>,
        #[arg(long)]
        password: Option<String>,
        /// Device flow for a program driving this (the desktop app): open no
        /// browser, and print each step as one JSON line on stdout —
        /// `{"event":"code",…}`, then `{"event":"approved",…}` or
        /// `{"event":"expired"}`. Other lines are notes for a person.
        #[arg(long)]
        device_json: bool,
        /// Log in only — leave the supervisor as it is (the caller decides
        /// whether this machine's service is its to start).
        #[arg(long)]
        no_up: bool,
    },
    /// The human accounts logged in on this machine: list them, switch which
    /// one commands act as, or forget one. No argument lists them.
    Account {
        #[command(subcommand)]
        cmd: Option<AccountCmd>,
    },
    /// Re-report this machine's available harnesses (uses the saved login).
    Report,
    /// The runtimes on this computer (Claude Code, …): sign one in.
    Runtime {
        #[command(subcommand)]
        cmd: RuntimeCmd,
    },
    /// Roll back to the previous binary (after a bad update). The version rolled
    /// back from is skipped by automatic updates until a newer one is out.
    Rollback {
        /// Say whether a rollback is possible and would stick; change nothing.
        #[arg(long)]
        check: bool,
        /// Roll back to a binary from before rollbacks could stick (it updates
        /// itself back at its next check unless automatic updates are off).
        #[arg(long)]
        force: bool,
        /// One JSON object instead of lines (for the desktop app).
        #[arg(long)]
        json: bool,
    },
    /// (internal) What this binary can do that an older one can't, as a JSON
    /// list of names — asked by another binary instead of guessing from versions.
    #[command(hide = true)]
    Capabilities,
    /// (internal) The long-lived supervisor loop — started by `up`.
    #[command(hide = true)]
    Supervise {
        /// Hide this process's console window (Windows: the logon task hands a
        /// console binary a visible console at sign-in). Keep this flag forever:
        /// registered tasks reference it, so removing it would make every
        /// existing task fail at logon with a clap error (exit code 2).
        #[arg(long, hide = true)]
        hidden: bool,
    },
    /// (internal) PreToolUse hook claude runs for AskUserQuestion — blocks until
    /// the user answers the chat card, then feeds the answer back. Not for humans.
    #[command(hide = true)]
    AskHook,
    /// (internal) PreToolUse hook claude runs for Bash — detaches
    /// run_in_background tasks into their own session so they survive the turn
    /// (claude kills its background shells at exit). Not for humans.
    #[command(hide = true)]
    BashHook,
    #[cfg(windows)]
    #[command(hide = true)]
    BackgroundWorker { config: std::path::PathBuf },
    /// (internal) PostToolUse hook claude runs after every tool — delivers what
    /// the user said mid-turn, so a long run can be corrected instead of killed.
    /// Not for humans.
    #[command(hide = true)]
    SteerHook,
    /// (internal) PreToolUse hook claude runs on file writes — refuses writes
    /// into the bot's memory on a turn its owner didn't trigger. Not for humans.
    #[command(hide = true)]
    DriveHook,
    /// (internal) Claude Code's PreCompact / PostCompact / SessionStart(compact)
    /// hook — treats the summary a compaction writes as untrusted input: shapes
    /// how it is written, checks it against what people actually said, and
    /// tells the model where it came from. Not for humans.
    #[command(hide = true)]
    CompactHook {
        /// Print the `--settings` blob that wires this binary in, and exit —
        /// so nothing outside the daemon has to hand-copy (and drift from) it.
        #[arg(long)]
        print_settings: bool,
    },
    /// (internal) The stdio MCP server claude asks when a permission RULE says a
    /// human has to approve a tool call — puts the question in the chat as an
    /// ask card and blocks on the tap. Not for humans.
    #[command(hide = true)]
    PermissionMcp,
    /// (internal) The stdio MCP server claude starts for a Mafold Harness turn
    /// on Claude Code — a pipe to that turn, which serves the harness's tools
    /// (`harness::claude_fuel`). Not for humans.
    #[command(hide = true)]
    HarnessBridge,
    /// (internal, debug builds) One wallet reply through the daemon's own
    /// wallet steps — mint the draft's key, Mafold Harness, the reply's
    /// total onto the result card — printed as one JSON line. What the billing
    /// table (`mafold-api` harness_table_tests) drives. Not for humans.
    #[cfg(debug_assertions)]
    #[command(hide = true)]
    DevWalletTurn {
        /// The reply's draft (opened by the agent, its trigger the owner's).
        #[arg(long)]
        draft: String,
        #[arg(long)]
        workdir: String,
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        model: Option<String>,
        /// Stop the turn this many ms after its first words arrive.
        #[arg(long)]
        stop_after_ms: Option<u64>,
        /// The agent's handle and the conversation: the turn's surface, so
        /// Mafold Harness keeps that agent's sessions.
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        chat: Option<String>,
    },
}

#[derive(Subcommand)]
enum PanelCmd {
    /// Show this published card in the area (`owner/slug`).
    Set {
        card: String,
        /// The card's data: a JSON object.
        #[arg(long, conflicts_with = "data_file")]
        data: Option<String>,
        /// The card's data, read from a JSON file.
        #[arg(long)]
        data_file: Option<std::path::PathBuf>,
        /// What only your owner is handed (the card gets it as `own`): a JSON
        /// object — your plan, your usage.
        #[arg(long, conflicts_with = "own_file")]
        own: Option<String>,
        /// The owner-only object, read from a JSON file.
        #[arg(long)]
        own_file: Option<std::path::PathBuf>,
    },
    /// Replace the data of the card already set, keeping the card.
    Data {
        /// A JSON object.
        json: String,
    },
}

/// A panel's data as given: a JSON object, or the error that says why not.
fn panel_data(text: &str) -> anyhow::Result<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| anyhow::anyhow!("the data is not JSON: {e}"))?;
    anyhow::ensure!(v.is_object(), "the data is a JSON object ({{…}})");
    Ok(v)
}

#[derive(Subcommand)]
enum RuntimeCmd {
    /// Sign a runtime in — what a bot's `/login` does in chat, without one:
    /// prints the sign-in link (no browser opens here; open it on any device),
    /// then reads the Authentication Code from stdin.
    Login {
        /// The runtime. Only Claude Code signs in this way.
        #[arg(value_parser = ["claude-code"])]
        runtime: String,
        /// A named login: a second subscription next to this computer's own
        /// (bots move onto it when a usage window fills). Leave out for this
        /// computer's own login.
        #[arg(long)]
        name: Option<String>,
        /// Sign in through the Anthropic Console instead of claude.ai.
        #[arg(long)]
        console: bool,
        /// For a program (the desktop app): each step as one JSON line on
        /// stdout — `{"event":"started",…}`, `{"event":"link","url":…}`, then
        /// `{"event":"done",…}` or `{"event":"failed","code":…}` — and the code
        /// as one line on stdin.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum AccountCmd {
    /// List the accounts logged in on this machine.
    List,
    /// Make this the account commands act as from now on.
    Use { username: String },
    /// Sign an account out here: revoke its session server-side, then forget
    /// it locally. The account itself is untouched — `mafold login` brings it
    /// back.
    Rm {
        username: String,
        /// Only forget it here, leaving the session alive server-side. For a
        /// machine you can't reach the api from; the session then has to be
        /// killed by hand in Settings ▸ Active Sessions.
        #[arg(long)]
        local: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // The agent stores its pid/log/config under `~/.mafold`, keyed off `$HOME`.
    // Windows doesn't set HOME — fall back to USERPROFILE so the same paths work.
    if std::env::var_os("HOME").is_none() {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            std::env::set_var("HOME", profile);
        }
    }

    let cli = Cli::parse();
    #[cfg(windows)]
    if let Cmd::BackgroundWorker { ref config } = cli.cmd {
        return background_windows::worker(config);
    }

    // The AskUserQuestion hook is invoked by claude (a child of the daemon) and
    // needs no auth — it just bridges stdin/the answer file. Handle it first.
    if matches!(cli.cmd, Cmd::AskHook) {
        return ask_hook::run();
    }
    if matches!(cli.cmd, Cmd::BashHook) {
        return bash_hook::run();
    }
    if matches!(cli.cmd, Cmd::SteerHook) {
        return steer_hook::run();
    }
    if matches!(cli.cmd, Cmd::DriveHook) {
        return drive::run_hook();
    }
    if let Cmd::CompactHook { print_settings } = cli.cmd {
        return compact_hook::run(print_settings);
    }
    if matches!(cli.cmd, Cmd::PermissionMcp) {
        return permission_mcp::run();
    }
    if matches!(cli.cmd, Cmd::HarnessBridge) {
        return harness::claude_fuel::bridge_main();
    }

    // `--account` decides whose session the person-shaped commands speak with,
    // so it is resolved ONCE here rather than re-derived per command. Naming an
    // account this machine hasn't logged in gets a list, not a silent fallback
    // to somebody else's credentials — running as the wrong person "works"
    // right up until it writes something. `login` and `account` are exempt:
    // there the name is the thing being created or inspected.
    if let Some(want) = cli.account.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let exempt = matches!(cli.cmd, Cmd::Login { .. } | Cmd::Account { .. });
        if !exempt && session::load_named(want).is_none() {
            let known = session::all();
            anyhow::bail!(
                "no account @{want} on this machine{}",
                if known.is_empty() {
                    " — run `mafold login` first".to_string()
                } else {
                    format!(
                        " — logged in here: {}",
                        known.iter().map(|s| format!("@{}", s.username)).collect::<Vec<_>>().join(", ")
                    )
                }
            );
        }
        session::select(want);
    }

    if let Cmd::Account { cmd } = &cli.cmd {
        return account_cmd(&cli.base, cmd.as_ref()).await;
    }

    // Daemon control + self-update need no auth.
    if matches!(cli.cmd, Cmd::Stop) {
        return daemon::stop();
    }
    if let Cmd::Status { json } = cli.cmd {
        if json {
            println!("{}", supervisor::status_json().await);
            return Ok(());
        }
        let _ = daemon::status(); // legacy single `agent --detach`
        supervisor::status(); // multi-daemon config
        return Ok(());
    }
    match &cli.cmd {
        Cmd::Up { adopt: true, check, json } => {
            // Adopting registers without the flag; the machine setting is
            // how to keep updates off now, and it stays as it is.
            if cli.no_auto_update && !*check {
                anyhow::bail!(
                    "--adopt registers the service without --no-auto-update — to keep updates off on this computer: `mafold update --auto-update off`"
                );
            }
            return supervisor::adopt(&cli.base, *check, *json);
        }
        Cmd::Up { .. } => return supervisor::up(&cli.base, cli.no_auto_update),
        Cmd::Down { name } => return supervisor::down(name.as_deref()),
        Cmd::Restart { name, json } => return supervisor::restart(name, *json),
        Cmd::Logs { name, lines, follow, json } => return supervisor::logs(name.as_deref(), *lines, *follow, *json),
        Cmd::Diagnose { out, json } => return diagnose::run(out.clone(), *json).await,
        Cmd::Rm { name } => return supervisor::rm(name),
        Cmd::Rollback { check, force, json } => {
            return update::rollback(update::RollbackAsk { check: *check, force: *force, json: *json })
        }
        Cmd::Capabilities => {
            println!("{}", serde_json::json!(update::CAPABILITIES));
            return Ok(());
        }
        Cmd::Runtime { cmd: RuntimeCmd::Login { runtime: _, name, console, json } } => {
            let ask = runtime_login::Ask { name: name.clone(), console: *console };
            return runtime_login::command(ask, *json).await;
        }
        Cmd::Supervise { hidden } => {
            if *hidden {
                platform::hide_console();
            }
            supervisor::supervise(cli.base, !cli.no_auto_update).await;
            return Ok(());
        }
        _ => {}
    }
    if let Cmd::Update { channel, check, auto_update, json } = &cli.cmd {
        // `--channel` is persisted BEFORE the update runs, so the update that
        // follows is already the new channel's — one command switches and
        // lands, instead of switching and leaving the machine on the old line
        // until the next tick.
        // clap took only the names `parse` knows.
        let channel = channel.as_deref().and_then(update::Channel::parse);
        let ask = update::Ask { check: *check, auto_update: auto_update.as_deref().map(|v| v == "on"), channel, json: *json };
        return update::command(&cli.base, ask).await;
    }
    // Cards: init/dev need no token; publish/list check for one themselves.
    if matches!(cli.cmd, Cmd::Cards { .. }) {
        let Cmd::Cards { cmd } = cli.cmd else {
            unreachable!()
        };
        return cards::run(cmd, cli.base, cli.token).await;
    }
    // Apps: init/dev need no token; publish/list/remove check for one themselves.
    if matches!(cli.cmd, Cmd::Apps { .. }) {
        let Cmd::Apps { cmd } = cli.cmd else {
            unreachable!()
        };
        return apps::run(cmd, cli.base, cli.token).await;
    }
    // Langpack: publish/list check for the first-party token themselves.
    if matches!(cli.cmd, Cmd::Langpack { .. }) {
        let Cmd::Langpack { cmd } = cli.cmd else {
            unreachable!()
        };
        return langpack::run(cmd, cli.base, cli.token).await;
    }
    // Human control plane: `login` mints the s_ session; `report` uses it. No bot token.
    if matches!(cli.cmd, Cmd::Login { .. }) {
        let Cmd::Login { username, password, device_json, no_up } = cli.cmd else {
            unreachable!()
        };
        return login(&cli.base, username, password, cli.no_auto_update, device_json, no_up).await;
    }
    if matches!(cli.cmd, Cmd::Report) {
        return report_harnesses(&cli.base).await;
    }
    // Connections are the PERSON's, so they run on the human session too — a bot
    // token must never be able to enumerate its owner's credentials.
    if let Cmd::Connection { cmd } = cli.cmd {
        return connection::run(&cli.base, cmd).await;
    }
    // Pairing runs on NO credential of the account's — that is what it is for.
    // It must sit above the token gate below, or the one command meant for a
    // machine that has nothing would demand a bot token first.
    if let Cmd::Pair { name, forget } = cli.cmd {
        return pair::run(&cli.base, name, forget).await;
    }
    // Machine setup — no account or token involved at all.
    if let Cmd::Install { tool, yes } = &cli.cmd {
        return install::run(tool.as_deref().unwrap_or(""), *yes);
    }

    // The bot loop and `add` drive a BOT and need its mb_ token. Everything that
    // just talks in chats speaks as whoever `speaking_token` resolves — which
    // may be a person (`--account`), since the API has one door for both.
    let bot_token = cli.token.clone().context(
        "set --token or $MAFOLD_BOT_TOKEN (your bot's mb_ token — create a bot in the Mafold app)",
    );
    let token = speaking_token(cli.token.clone(), cli.account.as_deref());

    match cli.cmd {
        Cmd::Agent { workdir, harness, inbox: true, inbox_opts, detach } => {
            if detach {
                anyhow::bail!(
                    "--inbox doesn't detach — run it under your service manager (systemd / launchd) or nohup"
                );
            }
            let workdir = workdir.map(|w| {
                std::fs::canonicalize(&w)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(w)
            });
            inbox::run(Client::new(cli.base, token?), workdir, harness, inbox_opts).await?;
        }
        Cmd::Agent {
            workdir,
            harness,
            detach,
            ..
        } => {
            let token = bot_token?;
            // An explicit --workdir wins; if omitted, the server owner-config (or
            // the current dir) decides at runtime. Resolve an explicit one to an
            // absolute path so the agent — and the detached child, which has a
            // different cwd — both operate on the same real directory.
            let workdir = workdir.map(|w| {
                std::fs::canonicalize(&w)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(w)
            });
            if detach {
                let pid = daemon::start_detached(
                    &cli.base,
                    &token,
                    workdir.as_deref(),
                    &harness,
                    cli.no_auto_update,
                )?;
                if let Some(w) = &workdir {
                    println!("  workdir: {w}");
                }
                println!("✓ agent running in background (pid {pid})");
                println!("  logs:   ~/.mafold/agent.log");
                println!("  status: mafold status");
                println!("  stop:   mafold stop");
            } else {
                agent::run(
                    Client::new(cli.base, token),
                    workdir,
                    harness,
                    !cli.no_auto_update,
                )
                .await?;
            }
        }
        Cmd::Add {
            name,
            workdir,
            harness,
            env,
            fuel,
            model,
        } => {
            let env = supervisor::parse_env(&env)?;
            // `--fuel`: the agent may not exist yet — this machine's login
            // creates it as its owner first (`bot_token::create_if_missing`),
            // then it is registered like any other. It needs the login, not
            // a token: a bot's token can't make bots.
            let (name, created) = match fuel.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
                Some(fuel) => {
                    let logins = session::all();
                    let login = bot_token::login_for(&name, cli.account.as_deref(), &logins).context(
                        "`--fuel` creates the agent as you — run `mafold login` (approve it on the web) first",
                    )?;
                    bot_token::create_if_missing(&cli.base, &name, harness.as_deref(), fuel, model.as_deref(), login).await?
                }
                None => (name, None),
            };
            // The token of an agent just created is its own; otherwise a
            // token given wins. Without one, this machine's login for the
            // bot's owner asks the server for it — nothing to paste, and
            // nothing that ever went through a chat (`bot_token`).
            let token = match created.or_else(|| cli.token.clone().filter(|t| !t.trim().is_empty())) {
                Some(t) => t,
                None => {
                    let logins = session::all();
                    let login = bot_token::login_for(&name, cli.account.as_deref(), &logins).context(
                        "not signed in on this machine — run `mafold login` (approve it on the web), then `mafold add` again; or pass --token",
                    )?;
                    bot_token::fetch(&cli.base, &name, login).await?
                }
            };
            let workdir = match workdir {
                Some(w) => w,
                None => std::env::current_dir()
                    .context("no --workdir and no current folder")?
                    .to_string_lossy()
                    .into_owned(),
            };
            supervisor::add(name, token, workdir, harness, env, &cli.base, cli.no_auto_update)?
        }
        Cmd::Chats => chats(&Client::new(cli.base, token?)).await?,
        Cmd::Read { chat: c, limit, channel, main, thread, up, media, json, unread, ids } => {
            chat::read(
                &Client::new(cli.base, token?),
                chat::ReadArgs { chat: c, limit, channel, main, thread, up, json, media, unread, ids },
            )
            .await?
        }
        Cmd::Msg { id, json } => chat::print_message(&Client::new(cli.base, token?), &id, json).await?,
        Cmd::Access { cmd } => chat::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::State { cmd } => chat::run_state(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Room { cmd } => room::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Send {
            chat,
            channel,
            main,
            thread,
            up,
            reply,
            anyway,
            file,
            attach,
            original,
            client_id,
            text,
        } => {
            let text = send_body(&text, file.as_deref(), !attach.is_empty(), std::io::stdin())?;
            send(
                &Client::new(cli.base, token?),
                &chat,
                Target::of(channel.as_deref(), main, thread.as_deref(), up),
                reply.as_deref(),
                Outgoing { text: &text, files: &attach, original, client_id: client_id.as_deref() },
                anyway,
            )
            .await?
        }
        Cmd::Doing { text } => doing::set(&text.join(" "))?,
        Cmd::Capsule { chat, messages, summary } => {
            capsule(&Client::new(cli.base, token?), &chat, &messages, &summary).await?
        }
        Cmd::React { message, emoji, remove } => {
            react(&Client::new(cli.base, token?), &message, &emoji, remove).await?
        }
        Cmd::Tap { message, action, value, fields } => {
            tap(&Client::new(cli.base, token?), &message, &action, value.as_deref(), fields.as_deref()).await?
        }
        Cmd::Attach { files, message, sticker, emoji, original } => {
            let how = if sticker {
                client::AttachAs::Sticker { emoji: emoji.as_deref() }
            } else {
                client::AttachAs::Detected { original }
            };
            let client = Client::new(cli.base, token?);
            // A one-shot process holds no flags yet; the daemon's are fresh.
            flags::refresh(&client).await;
            attach(&client, &files, message.as_deref(), how).await?
        }
        Cmd::Unfurl { url, json } => {
            let v = Client::new(cli.base, token?).call("unfurlUrl", serde_json::json!({ "url": url })).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", unfurl_lines(&v));
            }
        }
        Cmd::Docs { query, topic, json } => {
            let client = Client::new(cli.base, token?);
            let v = match &topic {
                Some(t) => client.call("readHelp", serde_json::json!({ "topic": t })).await?,
                None => client.call("searchHelp", serde_json::json!({ "query": query.unwrap_or_default() })).await?,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", docs_lines(&v));
            }
        }
        Cmd::Inline { card, hint, clear } => {
            let client = Client::new(cli.base, token?);
            if card.is_none() && !clear {
                let me = client.me().await?;
                let username = me["username"].as_str().unwrap_or_default();
                let got = client.call("getBotInline", serde_json::json!({ "username": username })).await?;
                match got["inline"]["card"].as_str() {
                    Some(c) => match got["inline"]["hint"].as_str() {
                        Some(h) => println!("{c} · \"{h}\""),
                        None => println!("{c}"),
                    },
                    None => println!("no inline card: typing @{username} shows no panel"),
                }
            } else {
                let inline = card.as_ref().map(|c| serde_json::json!({ "card": c, "hint": hint }));
                client.call("setBotInline", serde_json::json!({ "inline": inline })).await?;
                match card {
                    Some(c) => println!("✓ typing @you now shows {c}"),
                    None => println!("✓ inline card cleared: no panel"),
                }
            }
        }
        Cmd::Panel { cmd, clear } => {
            let client = Client::new(cli.base, token?);
            let me = client.me().await?;
            let username = me["username"].as_str().unwrap_or_default().to_string();
            match (cmd, clear) {
                (Some(_), true) => anyhow::bail!("--clear takes no subcommand"),
                (None, true) => {
                    client.call("setBotPanel", serde_json::json!({ "panel": null })).await?;
                    println!("✓ panel card cleared: no area in the ☰ menu");
                }
                (None, false) => {
                    let got = client.call("getBotPanel", serde_json::json!({ "username": username })).await?;
                    match got["panel"]["card"].as_str() {
                        Some(c) => {
                            println!("{c}");
                            if let Some(d) = got["panel"].get("data").filter(|d| !d.is_null()) {
                                println!("{}", serde_json::to_string_pretty(d)?);
                            }
                            if let Some(o) = got["panel"].get("own").filter(|o| !o.is_null()) {
                                println!("own (your owner only):\n{}", serde_json::to_string_pretty(o)?);
                            }
                        }
                        None => println!("no panel card: the ☰ menu in a DM with @{username} has no area"),
                    }
                }
                (Some(PanelCmd::Set { card, data, data_file, own, own_file }), false) => {
                    let read = |text: Option<String>, file: Option<std::path::PathBuf>| -> anyhow::Result<Option<serde_json::Value>> {
                        Ok(match (text, file) {
                            (Some(d), _) => Some(panel_data(&d)?),
                            (None, Some(f)) => Some(panel_data(&std::fs::read_to_string(&f)?)?),
                            (None, None) => None,
                        })
                    };
                    let data = read(data, data_file)?;
                    let own = read(own, own_file)?;
                    client.call("setBotPanel", serde_json::json!({ "panel": { "card": card, "data": data, "own": own } })).await?;
                    println!("✓ the ☰ menu in a DM with you now shows {card}");
                }
                (Some(PanelCmd::Data { json }), false) => {
                    let data = panel_data(&json)?;
                    let got = client.call("getBotPanel", serde_json::json!({ "username": username })).await?;
                    let card = got["panel"]["card"].as_str()
                        .ok_or_else(|| anyhow::anyhow!("no panel card set yet: `mafold panel set <owner/slug>` first"))?
                        .to_string();
                    // The owner-only half stays as it was.
                    let own = got["panel"].get("own").cloned().unwrap_or(serde_json::Value::Null);
                    client.call("setBotPanel", serde_json::json!({ "panel": { "card": card, "data": data, "own": own } })).await?;
                    println!("✓ {card} has its new data");
                }
            }
        }
        Cmd::Cover { chat, card, clear } => {
            let card = match (card, clear) {
                (Some(c), false) => Some(c),
                (None, true) => None,
                _ => anyhow::bail!("give the card tag, or --clear"),
            };
            let client = Client::new(cli.base, token?);
            let chat_id = client.resolve_chat(&chat).await?;
            let conv = client.call("setChatCoverCard", serde_json::json!({ "chat_id": chat_id, "card": card })).await?;
            match conv["cover_card"].as_str() {
                Some(c) => println!("✓ cover is now {}", c.split_whitespace().nth(1).unwrap_or(c)),
                None => println!("✓ cover card cleared"),
            }
        }
        Cmd::Channels { cmd } => channels::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Space { cmd } => team::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::D1 { cmd } => d1::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Sites { cmd } => sites::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Garden { cmd } => garden::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Video { cmd } => video::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Sandbox { cmd } => sandbox::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Browser { cmd } => browser::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Computer { cmd } => computer_run::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Pin { message, chat, unpin } => {
            msgops::pin(&Client::new(cli.base, token?), message.as_deref(), chat.as_deref(), unpin).await?
        }
        Cmd::Edit { message, text, file, lead } => {
            msgops::edit(&Client::new(cli.base, token?), &message, text.as_deref(), file.as_deref(), lead).await?
        }
        Cmd::Wallet { cmd } => wallet::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Mail { cmd } => mail::run(cmd, &Client::new(cli.base, token?)).await?,
        Cmd::Plugins { agent, cmd } => {
            let me = match (&agent, &token) {
                (None, Ok(t)) => Client::new(cli.base, t.clone()).me().await.ok(),
                _ => None,
            };
            let said = |k: &str| me.as_ref().and_then(|m| m[k].as_str().map(str::to_string));
            let harness = said("harness");
            plugincmd::run(cmd.unwrap_or(plugincmd::PluginsCmd::List), &plugincmd::agent_dir_or_hint(agent, said("username"))?, harness).await?
        }
        Cmd::Flags { cmd } => flagcmd::run(cmd.unwrap_or(flagcmd::FlagsCmd::List), &Client::new(cli.base, token?)).await?,
        #[cfg(debug_assertions)]
        Cmd::DevWalletTurn { draft, workdir, prompt, model, stop_after_ms, bot, chat } => {
            let ask = dev_wallet_turn::Ask { draft, workdir, prompt, model, stop_after_ms, bot, chat };
            dev_wallet_turn::run(Client::new(cli.base, bot_token?), ask).await?
        }
        Cmd::Stop | Cmd::Status { .. } | Cmd::Update { .. } | Cmd::Install { .. } | Cmd::Cards { .. }
        | Cmd::Apps { .. } | Cmd::Connection { .. } | Cmd::Runtime { .. }
        | Cmd::Pair { .. } | Cmd::Langpack { .. } | Cmd::Login { .. }
        | Cmd::Account { .. } | Cmd::Report
        | Cmd::Up { .. } | Cmd::Down { .. } | Cmd::Restart { .. } | Cmd::Logs { .. } | Cmd::Diagnose { .. } | Cmd::Rm { .. }
        | Cmd::Rollback { .. } | Cmd::Capabilities | Cmd::Supervise { .. } | Cmd::AskHook | Cmd::BashHook
        | Cmd::SteerHook | Cmd::DriveHook | Cmd::CompactHook { .. } | Cmd::PermissionMcp | Cmd::HarnessBridge => unreachable!(),
        #[cfg(windows)]
        Cmd::BackgroundWorker { .. } => unreachable!(),
    }
    Ok(())
}

pub(crate) fn prompt(label: &str) -> String {
    use std::io::Write;
    print!("{label}");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    s.trim().to_string()
}

/// Read a secret without echoing (Unix: toggle the tty via `stty`).
pub(crate) fn prompt_password(label: &str) -> String {
    use std::io::Write;
    print!("{label}");
    let _ = std::io::stdout().flush();
    let _ = platform::console_std_command("stty").arg("-echo").status();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
    let _ = platform::console_std_command("stty").arg("echo").status();
    println!();
    s.trim().to_string()
}

/// `mafold login` — mint a human `s_` session + report this machine's harnesses.
async fn login(
    base: &str,
    username: Option<String>,
    password: Option<String>,
    no_auto_update: bool,
    device_json: bool,
    no_up: bool,
) -> Result<()> {
    // Default (no args) → browser device flow, à la `gh auth login`. Passing
    // --username/--password keeps the direct password login (CI / scripted).
    if username.is_none() && password.is_none() {
        return login_device(base, no_auto_update, device_json, no_up).await;
    }
    let username = username.unwrap_or_else(|| prompt("Mafold username: "));
    let password = password.unwrap_or_else(|| prompt_password("Password: "));
    let http = reqwest::Client::new();
    let resp: serde_json::Value = http
        .post(format!("{base}/api/auth/login"))
        // Same device descriptor the browser device-flow sends — without it
        // this machine lands in Active Sessions as "Unknown device".
        .json(&serde_json::json!({ "username": username, "password": password, "device": session::device_name(), "platform": std::env::consts::OS }))
        .send()
        .await
        .context("login request failed")?
        .json()
        .await
        .context("login: non-JSON response")?;
    if resp.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        anyhow::bail!(
            "login failed: {}",
            resp["description"]
                .as_str()
                .unwrap_or("check username/password")
        );
    }
    let result = &resp["result"];
    let token = result["token"]
        .as_str()
        .context("login: no token in response")?
        .to_string();
    let uname = result["user"]["username"]
        .as_str()
        .unwrap_or(&username)
        .to_string();
    // Scripted path (CI, harnesses): mint the session + report, nothing more —
    // registering a boot-persistent supervisor is an interactive-machine move.
    finish_login(base, token, uname, false, no_auto_update).await
}

/// gh-style device login: get a short code, the user approves it in the Mafold
/// web app, and we poll until the session token comes back. Works on headless /
/// remote machines (no browser needed on THIS box — approve from your phone).
///
/// `machine`: a program is driving this (the desktop app, which approves the
/// code itself in the page where its person is already signed in). No browser
/// is opened and each step is one JSON line on stdout; `no_up` leaves the
/// supervisor alone, because whether this machine's service is the caller's to
/// start is the caller's decision (mafold-desktop checks who registered it).
async fn login_device(base: &str, no_auto_update: bool, machine: bool, no_up: bool) -> Result<()> {
    let http = reqwest::Client::new();
    let start: serde_json::Value = http
        .post(format!("{base}/api/auth/device/start"))
        .json(&serde_json::json!({ "device": session::device_name(), "platform": std::env::consts::OS }))
        .send().await.context("device/start failed")?
        .json().await.context("device/start: non-JSON response")?;
    let r = &start["result"];
    let device_code = r["device_code"]
        .as_str()
        .context("device/start: no device_code")?
        .to_string();
    let user_code = r["user_code"].as_str().unwrap_or("");
    let verify_url = r["verify_url"]
        .as_str()
        .unwrap_or("https://mafold.com/login/device");
    let interval = r["interval"].as_u64().unwrap_or(3).max(1);

    if machine {
        println!(
            "{}",
            serde_json::json!({
                "event": "code",
                "user_code": user_code,
                "verify_url": verify_url,
                "expires_in": r["expires_in"].as_u64().unwrap_or(600),
            })
        );
    } else {
        // The url carries the code (server-side), so the page can approve in one
        // tap — but print both anyway: the person may be reading this over ssh and
        // opening the page on another device, where they'll type the code by hand.
        let opened = platform::open_browser(verify_url);
        if opened {
            println!("\n  Opened your browser to approve this device.");
            println!("  (URL: {verify_url} — code {user_code})\n");
        } else {
            println!("\n  Open this URL in your browser:  {verify_url}");
            println!("  and enter the code:             {user_code}\n");
        }
        println!("  Waiting for you to approve…  (Ctrl-C to cancel)");
    }

    loop {
        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        let poll: serde_json::Value = http
            .post(format!("{base}/api/auth/device/poll"))
            .json(&serde_json::json!({ "device_code": device_code }))
            .send()
            .await
            .context("device/poll failed")?
            .json()
            .await
            .context("device/poll: non-JSON response")?;
        match poll["result"]["status"].as_str().unwrap_or("") {
            "approved" => {
                let token = poll["result"]["token"]
                    .as_str()
                    .context("approved but no token")?
                    .to_string();
                let uname = poll["result"]["username"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                finish_login(base, token, uname.clone(), !no_up, no_auto_update).await?;
                if machine {
                    println!("{}", serde_json::json!({ "event": "approved", "username": uname }));
                }
                return Ok(());
            }
            "expired" => {
                if machine {
                    println!("{}", serde_json::json!({ "event": "expired" }));
                }
                anyhow::bail!("that code expired — run `mafold login` again")
            }
            _ => {} // pending — keep polling
        }
    }
}

/// Persist the session + report this machine's harnesses (shared by both paths).
///
/// `auto_up`: the interactive (device-flow) login also brings the supervisor up.
/// A one-shot harness report goes stale after 90s (the api's online window), and
/// bots created on the web arrive as provisions only a running supervisor can
/// claim — so "logged in" without it is a machine that flickers online once and
/// then can never receive its first bot. The scripted path passes `false`.
async fn finish_login(base: &str, token: String, uname: String, auto_up: bool, no_auto_update: bool) -> Result<()> {
    let prev = session::load();
    let sess = session::Session {
        token,
        username: uname.clone(),
        device_id: session::device_id(prev.as_ref().map(|p| p.device_id.as_str())),
        device_name: session::device_name(),
    };
    session::save(&sess)?;
    println!("✓ logged in as {uname} on {}", sess.device_name);
    // A second login used to overwrite the first in silence. Now it stacks —
    // so say so, or someone who expected a clobber won't know the old account
    // is still here answering connection calls.
    let others: Vec<String> = session::all()
        .into_iter()
        .filter(|s| !s.username.eq_ignore_ascii_case(&uname))
        .map(|s| format!("@{}", s.username))
        .collect();
    if !others.is_empty() {
        println!("  also on this machine: {}  (mafold account)", others.join(", "));
    }
    report_with(base, &sess).await?;
    if auto_up {
        // Best-effort: a failure here must not fail the login itself.
        if let Err(e) = supervisor::up(base, no_auto_update) {
            eprintln!("note: couldn't start the supervisor ({e:#}) — run `mafold up` to keep this machine available");
        }
    } else {
        println!("\n→ keep this machine available + auto-provision new bots:  mafold up");
    }
    Ok(())
}

/// `mafold account [list|use|rm]` — the human logins this machine holds.
/// `list` and `use` never touch the network: they only read and re-point
/// ~/.mafold/session.json, so they still answer when the api is down, which is
/// exactly when you want to know who you are. Only `rm` calls out, because
/// signing out has to reach the server to mean anything.
async fn account_cmd(base: &str, cmd: Option<&AccountCmd>) -> Result<()> {
    match cmd.unwrap_or(&AccountCmd::List) {
        AccountCmd::List => {
            let accounts = session::all();
            if accounts.is_empty() {
                println!("No account logged in on this machine.  →  mafold login");
                return Ok(());
            }
            let current = session::current_username().unwrap_or_default();
            println!("{:<3}{:<24}{}", "", "ACCOUNT", "MACHINE");
            for s in &accounts {
                let mark = if s.username.eq_ignore_ascii_case(&current) { "*" } else { " " };
                println!("{mark:<3}{:<24}{}", format!("@{}", s.username), s.device_name);
            }
            // The star is the default, not a lock — say how to move it, and how
            // to override it for one command without moving it at all.
            println!(
                "\n  * = current   ·   switch: mafold account use <name>   ·   one command: --account <name>"
            );
        }
        AccountCmd::Use { username } => {
            let s = session::use_account(username)?;
            println!("✓ now acting as @{}", s.username);
        }
        AccountCmd::Rm { username, local } => {
            let Some(sess) = session::load_named(username) else {
                anyhow::bail!("no account @{username} on this machine — `mafold account` lists them");
            };
            // Revoke BEFORE forgetting. The stored token is the only thing that
            // can kill its own session, so dropping it first would strand a
            // live session nobody on this machine can reach any more — the
            // exact opposite of what signing out is for. A failure therefore
            // stops here rather than half-succeeding.
            if !*local {
                Client::new(base.to_string(), sess.token.clone())
                    .call("auth/logout", serde_json::json!({}))
                    .await
                    .with_context(|| {
                        format!(
                            "couldn't revoke @{username}'s session (nothing was forgotten, so you can retry). \
                             Offline? `mafold account rm {username} --local` forgets it here and leaves the \
                             session alive — kill it in Settings ▸ Active Sessions"
                        )
                    })?;
            }
            session::remove(username)?;
            let fate = if *local {
                "forgot here · session still ALIVE server-side"
            } else {
                "signed out · session revoked"
            };
            match session::current_username() {
                Some(next) => println!("✓ @{username} {fate} · now acting as @{next}"),
                None => println!("✓ @{username} {fate} · no accounts left on this machine"),
            }
        }
    }
    Ok(())
}

/// `mafold report` — re-report this machine's available harnesses.
async fn report_harnesses(base: &str) -> Result<()> {
    let sess = session::load().context("not logged in — run `mafold login` first")?;
    report_with(base, &sess).await
}

async fn report_with(base: &str, sess: &session::Session) -> Result<()> {
    let body = harness::report_body(sess).await;
    let avail: Vec<&str> = body["harnesses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| h["available"].as_bool() == Some(true))
        .filter_map(|h| h["id"].as_str())
        .collect();
    let res = Client::new(base.to_string(), sess.token.clone()).call("reportHarnesses", body.clone()).await;
    let outcome = match &res {
        Ok(_) => account_health::Outcome::Accepted,
        Err(e) => account_health::Outcome::of_error(e),
    };
    account_health::record(&sess.username, &sess.token, outcome);
    if outcome == account_health::Outcome::SignedOut {
        anyhow::bail!(
            "Mafold has signed @{u} out on this machine (sign-in expired or revoked) — `mafold login` as @{u} signs it back in",
            u = sess.username
        );
    }
    res.context("reportHarnesses failed")?;
    println!(
        "✓ reported harnesses on {} — available: {}",
        sess.device_name,
        if avail.is_empty() {
            "(none detected)".to_string()
        } else {
            avail.join(", ")
        }
    );
    Ok(())
}

async fn chats(client: &Client) -> Result<()> {
    let me = client.me().await?;
    let my = me["username"].as_str().unwrap_or_default().to_lowercase();
    let result = client.chats().await?;
    let items = result["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("(no conversations)");
        return Ok(());
    }
    // A turn outside the owner's circle lists only the rooms its people sit in
    // (and the one it is in): each row carries the room's last message, and
    // the others are other people's conversations with this agent.
    let reads = chat::ReadsFor::from_env();
    let here = std::env::var("MAFOLD_CONV").ok();
    let all = items.len();
    let items: Vec<serde_json::Value> = items
        .into_iter()
        .filter(|c| chat::may_read_room(Some(c), c["id"].as_str().unwrap_or_default(), here.as_deref(), &reads))
        .collect();
    if items.len() < all {
        println!("(这一轮不是主人圈子的人发起的:只列 TA 自己也在的会话)");
    }
    for c in items {
        // Three things this row used to drop, each of which is the difference
        // between two rows a reader can tell apart and two they cannot:
        //
        //   • the KIND. The old fallback ("title, else the first participant
        //     who isn't me") ran without looking at it, so an untitled GROUP
        //     took one member's display name and sat here looking exactly like
        //     a DM with that person. On @opsdu's list that printed «ops» twice
        //     (a DM with `opsdu:claude-code`, display-named "ops", and a
        //     3-person group) and «fei_pota» twice. The ids were never reused
        //     — every conversation id is a fresh v4 uuid — the printer was
        //     throwing away what told them apart.
        //   • the HANDLE. Two accounts may share a display name; usernames are
        //     the unique key, so a DM prints one.
        //   • the ID. It was read nowhere, which left the list unusable as
        //     input to anything: `mafold read`/`send` take a uuid or an
        //     @username and this printed neither.
        let title = chat::label_of(&c, &my);
        let shape = chat::shape_of(
            c["kind"].as_str().unwrap_or(""),
            c["participants"].as_array().map_or(0, |p| p.len()),
        );
        // The handle only earns its place on a DM: on a group it would be the
        // arbitrary first member's, which is the very confusion being fixed.
        let handle = (c["kind"].as_str() == Some("direct"))
            .then(|| {
                c["participants"]
                    .as_array()?
                    .iter()
                    .find(|p| p["username"].as_str().map(str::to_lowercase) != Some(my.clone()))?
                    ["username"]
                    .as_str()
                    .map(|u| format!("  @{u}"))
            })
            .flatten()
            .unwrap_or_default();
        let preview = c["last_message"]["content"].as_str().unwrap_or("—");
        let unread = c["unread_count"].as_u64().unwrap_or(0);
        let badge = if unread > 0 {
            format!("  ({unread})")
        } else {
            String::new()
        };
        let oneline = preview.replace('\n', " ");
        let oneline = if oneline.chars().count() > 60 {
            format!("{}…", oneline.chars().take(60).collect::<String>())
        } else {
            oneline
        };
        let id = c["id"].as_str().unwrap_or("");
        println!("• {title}{handle}{badge}\n  {shape} · {id}\n  {oneline}");
    }
    Ok(())
}

/// Hang local files on a message we authored — the general door for "the agent
/// made something, put it in the reply". Images become photo bubbles, clips
/// become players, everything else becomes a file card (the kind is decided from
/// the bytes in `Client::attach_media`), and `--sticker` makes a picture a
/// sticker. Codex's own generated images are swept up without this (see
/// `harness::codex::ImageSweep`); every other harness, and anything an agent
/// writes with a script, comes through here.
async fn attach(
    client: &Client,
    files: &[String],
    message: Option<&str>,
    how: client::AttachAs<'_>,
) -> Result<()> {
    let msg = match message {
        Some(m) => m.to_string(),
        None => {
            let env_id = turnenv::draft().context(
                "no message to attach to — run this inside an agent turn (the daemon sets \
                 MAFOLD_DRAFT), or pass --message <id>",
            )?;
            // The reply may have MOVED since this process was spawned: a turn
            // that gets steered re-opens its draft below the message that
            // steered it, and our env still names the discarded one. The daemon
            // leaves a forwarding address keyed by the original id
            // (`agent::draft_ptr_path`); without following it, a picture the
            // agent just made would be hung on a draft that no longer exists.
            // An update turn's bubble may not be open yet: sending a file
            // opens it (`agent::current_draft`).
            agent::current_draft(env_id).await?
        }
    };
    for f in files {
        if f.starts_with("http://") || f.starts_with("https://") {
            // A sticker is a picture this machine already holds; fetching one
            // server-side would land it as a plain photo, the opposite of what
            // `--sticker` asked for.
            if matches!(how, client::AttachAs::Sticker { .. }) {
                anyhow::bail!("--sticker takes a picture on this machine, not a URL ({f})");
            }
            // The server pulls the bytes itself — a generated clip parked on a
            // vendor CDN never has to come down this machine's uplink.
            client
                .attach_url(&msg, f)
                .await
                .with_context(|| format!("attaching {f}"))?;
            println!("✓ attached {f} (fetched server-side)");
            continue;
        }
        let path = std::path::Path::new(f);
        client
            .attach_media_as(&msg, path, how)
            .await
            .with_context(|| format!("attaching {}", path.display()))?;
        match how {
            client::AttachAs::Sticker { .. } => println!("✓ attached {} as a sticker", path.display()),
            client::AttachAs::Detected { .. } => println!("✓ attached {}", path.display()),
        }
    }
    Ok(())
}

/// Whose credential the chat-shaped commands (`chats`, `read`, `send`, `react`,
/// `attach`, `channels`, `wallet`, `agent --inbox`) speak with.
///
/// An explicit `--account` (or `$MAFOLD_ACCOUNT`) names a person logged in on
/// this machine and wins even over an inherited `$MAFOLD_BOT_TOKEN`: an agent
/// running inside a bot's turn that writes `--account opsdu` means to speak as
/// that person, and silently speaking as the bot instead would be the wrong
/// author on every message. Then the bot token; then whoever is logged in here.
/// The API takes both kinds at the same door (`mafold-api/src/auth.rs`).
fn speaking_token(bot_token: Option<String>, account: Option<&str>) -> Result<String> {
    if let Some(name) = account.map(str::trim).filter(|s| !s.is_empty()) {
        // Validated against the logins on this machine at the top of `main`.
        return session::load_named(name)
            .map(|s| s.token)
            .with_context(|| format!("no account @{name} on this machine — `mafold login`"));
    }
    if let Some(t) = bot_token.filter(|t| !t.trim().is_empty()) {
        return Ok(t);
    }
    session::load().map(|s| s.token).context(
        "no identity — pass --token / $MAFOLD_BOT_TOKEN (a bot), or `mafold login` and --account <you> (a person)",
    )
}

/// `mafold send`. Two environment switches, set by the inbox loop for the agent
/// it runs and meaningful to anyone scripting a person-shaped sender:
///
/// * `MAFOLD_SEND_PACE=1` — show "typing…" first and wait roughly as long as a
///   person takes to type the text, so a burst of short messages arrives the
///   way a person's does instead of all in the same second.
/// * `MAFOLD_SEND_JOURNAL=<file>` — append one JSON line per message sent, so
///   the loop knows afterwards who its agent actually spoke to.
/// * `MAFOLD_SEND_DRY=1` — say what WOULD be sent and send nothing (the inbox
///   loop's `--dry-run`). Checked before anything touches the network: even
///   resolving an `@username` can open a DM.
/// * `MAFOLD_SEND_SEEN=<file>` — the inbox loop's record of what its agent has
///   seen; when the timeline moved on since, the send is held back and what
///   is new is printed instead ([`inbox::send_guard`]; `anyway` overrides).
/// Where `mafold send` was told to go.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target<'a> {
    /// `--channel <id or #name>`.
    Channel(&'a str),
    /// `--main`: the main timeline, even inside a channel turn.
    Main,
    /// `--thread <message>`: that message's thread.
    Thread(&'a str),
    /// `--up`: the timeline a thread hangs from — the one `--thread` names, or
    /// this turn's.
    Up(Option<&'a str>),
    /// Nothing said: the turn's own thread, then the turn's own channel, when the chat is the turn's own
    /// conversation (`chat::turn_channel`), the main timeline otherwise.
    ///
    /// It used to be the main timeline always, and an agent working in a
    /// channel — the only place anyone was watching it — spoke into `#all`
    /// whenever it used `send` instead of its reply (2026-10-05: the GitHub
    /// device code a channel's turn was waiting on went to `#all`).
    Default,
}

impl<'a> Target<'a> {
    fn of(channel: Option<&'a str>, main: bool, thread: Option<&'a str>, up: bool) -> Self {
        match (channel, thread) {
            (_, t) if up => Target::Up(t),
            (Some(c), _) => Target::Channel(c),
            (None, Some(t)) => Target::Thread(t),
            (None, None) if main => Target::Main,
            (None, None) => Target::Default,
        }
    }
}

/// What `mafold send` posts: its words joined with spaces, or — read exactly
/// as `mafold edit` reads its text ([`msgops::body_from`]) — stdin for a lone
/// `-`, or `--file`. With `--attach` (`attaching`) the text is optional
/// ([`msgops::caption_from`]): files alone are a message, as a picture pasted
/// and sent without a word is. Without, a blank text is refused as ever.
fn send_body(text: &[String], file: Option<&str>, attaching: bool, stdin: impl std::io::Read) -> Result<String> {
    let text = (!text.is_empty()).then(|| text.join(" "));
    if attaching {
        msgops::caption_from(text.as_deref(), file, stdin)
    } else {
        msgops::body_from(text.as_deref(), file, stdin)
    }
}

/// `--client-id` goes out as given, but never blank: the server keys a send
/// on it, and every send sharing one blank key would come back as the first.
fn non_blank_id(s: &str) -> Result<String, String> {
    if s.trim().is_empty() {
        return Err("the id is blank".into());
    }
    Ok(s.to_string())
}

/// What `mafold send` puts in its one message.
struct Outgoing<'a> {
    /// The text ([`send_body`]); blank only beside files.
    text: &'a str,
    /// `--attach`: files on this machine or public URLs, every one uploaded
    /// before anything is sent.
    files: &'a [String],
    /// `--original`: each picture's untouched original goes up beside its view.
    original: bool,
    /// `--client-id`: the send's idempotency key (`client_msg_id`).
    client_id: Option<&'a str>,
}

fn is_url(f: &str) -> bool {
    f.starts_with("http://") || f.starts_with("https://")
}

/// Every `--attach` naming a file on this machine has to BE one — checked
/// before anything touches the network, so a typo in the third path costs no
/// uploads and sends nothing.
fn check_files(files: &[String]) -> Result<()> {
    for f in files.iter().filter(|f| !is_url(f)) {
        let meta = std::fs::metadata(f).with_context(|| format!("--attach {f}: can't open it — nothing was sent"))?;
        if !meta.is_file() {
            anyhow::bail!("--attach {f}: not a file — nothing was sent");
        }
    }
    Ok(())
}

/// Upload every `--attach`, in order, and answer the attachments they became.
/// The same door `mafold attach` goes through — `Client::upload_attachment`
/// (kind from the bytes, a photo's view and strip) or, for a URL,
/// `Client::ingest_attachment` — only nothing is hung anywhere yet. The first
/// failure ends it: the text is not sent without the picture it was about.
async fn upload_files(client: &Client, files: &[String], original: bool) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let att = if is_url(f) {
            client.ingest_attachment(f).await
        } else {
            client
                .upload_attachment(std::path::Path::new(f), client::AttachAs::Detected { original })
                .await
        };
        out.push(att.with_context(|| format!("uploading {f} failed — nothing was sent"))?);
    }
    Ok(out)
}

async fn send(
    client: &Client,
    chat: &str,
    target: Target<'_>,
    reply: Option<&str>,
    out: Outgoing<'_>,
    anyway: bool,
) -> Result<()> {
    let text = out.text;
    check_files(out.files)?;
    if env_flag("MAFOLD_SEND_DRY") {
        let channel = match target {
            Target::Channel(c) => Some(c.to_string()),
            Target::Main | Target::Thread(_) | Target::Up(_) => None,
            Target::Default => chat::turn_channel(chat),
        };
        let mut entry = serde_json::json!({
            "kind": "send", "dry": true, "chat_id": chat, "channel_id": channel, "reply_to": reply, "text": text,
        });
        if !out.files.is_empty() {
            entry["attachments"] = serde_json::json!(out.files);
        }
        journal(&entry);
        let at = channel.map(|c| format!(" #{c}")).unwrap_or_default();
        let re = reply.map(|r| format!(" (回复 #{r})")).unwrap_or_default();
        let with = if out.files.is_empty() { String::new() } else { format!(" + {}", out.files.join(", ")) };
        println!("✓ (dry-run,没有真发) → {chat}{at}{re}: {text}{with}");
        return Ok(());
    }
    // Every file is up before anything is sent: the message goes out once,
    // words and files together, or — when an upload fails — not at all.
    let attachments = if out.files.is_empty() {
        Vec::new()
    } else {
        // A one-shot process holds no flags yet (a photo's view and strip are
        // behind thumbSend) — the same refresh `mafold attach` makes.
        flags::refresh(client).await;
        upload_files(client, out.files, out.original).await?
    };
    // The receipt says where it landed, every time — a `#all` that went
    // unremarked is how the wrong timeline went unnoticed.
    let mut thread = None;
    let mut quote = None;
    let (chat_id, channel_id, label) = match target {
        Target::Channel(ch) => {
            let (chat_id, ch) = channels::resolve(client, chat, ch).await?;
            let name = ch["name"].as_str().unwrap_or("?").to_string();
            (chat_id, ch["id"].as_str().map(str::to_string), format!("{chat} #{name}"))
        }
        Target::Main => (client.resolve_chat(chat).await?, None, format!("{chat} #all")),
        Target::Thread(at) => {
            let chat_id = client.resolve_chat(chat).await?;
            let hangs = chat::thread_of(client, &chat_id, at).await?;
            thread = Some(hangs.root);
            (chat_id, hangs.channel, format!("{chat} thread"))
        }
        Target::Up(at) => {
            let chat_id = client.resolve_chat(chat).await?;
            let root = match at {
                Some(at) => at.to_string(),
                None => chat::turn_thread(client, &chat_id)
                    .await
                    .context("--up: this turn isn't in a thread (name one with --thread)")?,
            };
            let hangs = chat::thread_of(client, &chat_id, &root).await?;
            quote = Some(chat::what_was_asked(client, &hangs).await);
            let at = match &hangs.channel {
                Some(ch) => format!("#{}", chat::channel_name(client, &chat_id, ch).await),
                None => "#all".to_string(),
            };
            (chat_id, hangs.channel, format!("{chat} {at} (the timeline this thread hangs from)"))
        }
        Target::Default => {
            let chat_id = client.resolve_chat(chat).await?;
            thread = chat::turn_thread(client, &chat_id).await;
            match chat::turn_channel(&chat_id) {
                Some(ch) if thread.is_some() => (chat_id, Some(ch), format!("{chat} this turn's thread (--up for the timeline)")),
                None if thread.is_some() => (chat_id, None, format!("{chat} this turn's thread (--up for the timeline)")),
                Some(ch) => {
                    let name = chat::channel_name(client, &chat_id, &ch).await;
                    (chat_id, Some(ch), format!("{chat} #{name} (this turn's channel; --main for #all)"))
                }
                None => (chat_id, None, chat.to_string()),
            }
        }
    };
    if !anyway && thread.is_none() {
        if let Some(fresh) = inbox::send_guard(client, &chat_id, channel_id.as_deref(), &label).await {
            println!("{fresh}");
            anyhow::bail!("没发出去 —— 先看上面的新消息");
        }
    }
    doing::gate_send(&chat_id, text)?;
    if env_flag("MAFOLD_SEND_PACE") {
        pace_typing(client, &chat_id, channel_id.as_deref(), text).await;
    }
    let reply = reply.or(quote.as_deref());
    let mut dest = Dest::chat(&chat_id).channel(channel_id.as_deref()).thread(thread.as_deref());
    dest.reply_to_message_id = reply;
    let sent = client.send_message(dest, text, &attachments, out.client_id).await?;
    doing::sent(&chat_id);
    let mut entry = serde_json::json!({
        "kind": "send",
        "chat_id": chat_id,
        "channel_id": channel_id,
        "thread_root_id": thread,
        "message_id": sent["id"],
        "reply_to": reply,
        "text": text,
    });
    if !attachments.is_empty() {
        entry["attachments"] = serde_json::json!(attachments);
    }
    journal(&entry);
    if let Some(id) = sent["id"].as_str() {
        agent::write_declared(client, id, text).await;
    }
    let id = sent["id"].as_str().map(|id| format!(" · #{id}")).unwrap_or_default();
    println!("✓ sent to {label}{id} · {}", msgops::receipt(text));
    Ok(())
}

async fn capsule(client: &Client, chat: &str, messages: &[String], summary: &str) -> Result<()> {
    let summary = summary.trim();
    anyhow::ensure!(!summary.is_empty(), "--summary is empty: say in one line what the folded messages were");
    if env_flag("MAFOLD_SEND_DRY") {
        journal(&serde_json::json!({ "kind": "capsule", "dry": true, "chat": chat, "message_ids": messages }));
        println!("✓ (dry-run) would fold {} message(s)", messages.len());
        return Ok(());
    }
    let cap = client
        .call(
            "createCapsule",
            serde_json::json!({ "conversation_id": chat, "message_ids": messages, "summary": summary }),
        )
        .await?;
    journal(&serde_json::json!({ "kind": "capsule", "chat": chat, "message_ids": messages }));
    println!("✓ folded {} message(s) · capsule {}", messages.len(), cap.get("id").and_then(|v| v.as_str()).unwrap_or("?"));
    Ok(())
}

async fn react(client: &Client, message: &str, emoji: &str, remove: bool) -> Result<()> {
    if env_flag("MAFOLD_SEND_DRY") {
        journal(&serde_json::json!({ "kind": "react", "dry": true, "message_id": message, "emoji": emoji }));
        println!("✓ (dry-run,没有真点) {emoji} → #{message}");
        return Ok(());
    }
    client.set_reaction(message, emoji, remove).await?;
    journal(&serde_json::json!({
        "kind": if remove { "unreact" } else { "react" },
        "message_id": message,
        "emoji": emoji,
    }));
    println!("✓ {} {emoji}", if remove { "removed" } else { "reacted" });
    Ok(())
}

/// What a tap carries: `value` as the string most buttons send (an answer, a
/// verdict), or `fields` as a JSON payload; neither = a bare tap (`stop`).
fn tap_payload(value: Option<&str>, fields: Option<&str>) -> Result<Option<serde_json::Value>> {
    match (value, fields) {
        (Some(v), _) => Ok(Some(serde_json::Value::String(v.to_string()))),
        (None, Some(f)) => serde_json::from_str(f).map(Some).context("--fields is not valid JSON"),
        (None, None) => Ok(None),
    }
}

/// The answer stamped into a question card once it was answered
/// (`{% mafold/ask answered="…" %}`).
fn answered_of(content: &str) -> Option<String> {
    let at = content.find("answered=\"")? + "answered=\"".len();
    let rest = &content[at..];
    Some(rest[..rest.find('"')?].replace("&quot;", "\""))
}

/// The message as it is after a tap, in one line.
fn after_tap(before: &serde_json::Value, after: &serde_json::Value, now_ms: u64) -> String {
    if inbox::in_progress(after) {
        return format!("仍在进行 —— {}", inbox::working_status(after, now_ms));
    }
    let content = after["content"].as_str().unwrap_or("");
    if inbox::in_progress(before) {
        return "已停下(不再生成)".to_string();
    }
    if let Some(a) = answered_of(content) {
        return format!("卡片已回答:「{a}」");
    }
    let body = chat::readable_body(content, after["id"].as_str().unwrap_or(""));
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = body.chars().count();
    if n > 200 { format!("{}…", body.chars().take(200).collect::<String>()) } else { body }
}

/// `mafold tap` — a card button pressed through the same pipe a finger uses.
/// The server tells us only that the tap was DELIVERED; whether it took is
/// decided on the other side (a bot's daemon refuses a stop from someone it
/// doesn't allow with a pop-up nobody here can see). So the message is read
/// back until it changes (or ~10s pass) and shown as it is.
async fn tap(client: &Client, message: &str, action: &str, value: Option<&str>, fields: Option<&str>) -> Result<()> {
    let payload = tap_payload(value, fields)?;
    if env_flag("MAFOLD_SEND_DRY") {
        journal(&serde_json::json!({ "kind": "tap", "dry": true, "message_id": message, "action": action }));
        println!("✓ (dry-run,没有真点) {action} → #{message}");
        return Ok(());
    }
    let before = client.get_message(message).await.context("reading the message the card is in")?;
    let chat_id = before["conversation_id"].as_str().context("that message has no conversation")?.to_string();
    // A card in another of this agent's rooms is pressed — and read back —
    // only for a turn whose people could open that room (`chat::ensure_may_open`).
    chat::ensure_may_open(client, &chat_id).await;
    let r = client.send_component_action(&chat_id, message, action, payload).await?;
    journal(&serde_json::json!({ "kind": "tap", "chat_id": chat_id, "message_id": message, "action": action }));
    if let Some(m) = r["message"].as_str().filter(|m| !m.trim().is_empty()) {
        println!("{m}");
    }
    let mut after = before.clone();
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if let Ok(m) = client.get_message(message).await {
            after = m;
        }
        if after["content"] != before["content"] || after["finalized_at"] != before["finalized_at"] {
            break;
        }
    }
    let now = inbox::now_ms();
    let state = after_tap(&before, &after, now);
    println!("✓ 点了 {action} → #{message}\n现在:{state}");
    if action == "stop" && inbox::in_progress(&before) && inbox::in_progress(&after) {
        anyhow::bail!("没停下 —— 对方没有接受这次叫停(多半是没有权限),或者还没收到");
    }
    Ok(())
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// How long a person takes to type `text`: a beat to start, then per
/// character, capped — nobody watches dots for half a minute.
fn typing_secs(text: &str) -> f64 {
    (1.2 + 0.08 * text.chars().count() as f64).min(8.0)
}

/// Show "typing…" for about as long as typing `text` takes. Clients drop the
/// indicator after a few seconds, so it is renewed every 4s. Best-effort: a
/// failed indicator must never cost the message.
async fn pace_typing(client: &Client, chat_id: &str, channel_id: Option<&str>, text: &str) {
    let mut left = typing_secs(text);
    while left > 0.0 {
        let _ = client.send_chat_action(chat_id, channel_id, "typing").await;
        let step = left.min(4.0);
        tokio::time::sleep(std::time::Duration::from_secs_f64(step)).await;
        left -= step;
    }
}

/// Append one line to `$MAFOLD_SEND_JOURNAL`, if it is set. Best-effort.
fn journal(entry: &serde_json::Value) {
    let Ok(path) = std::env::var("MAFOLD_SEND_JOURNAL") else { return };
    if path.trim().is_empty() {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{entry}");
    }
}

#[cfg(test)]
mod send_target_tests {
    use super::*;

    fn send_target(args: &[&str]) -> Result<(Option<String>, bool), clap::Error> {
        let argv = ["mafold", "send", "72355ef4-c43f-44ba-a0d5-b2c061026cd6"].iter().chain(args).chain(["hi"].iter());
        match Cli::try_parse_from(argv)?.cmd {
            Cmd::Send { channel, main, .. } => Ok((channel, main)),
            _ => unreachable!(),
        }
    }

    /// Nothing said ⇒ the turn decides (its channel, or #all outside one);
    /// `--main` is #all even inside a channel turn; a named channel wins; and
    /// asking for both is refused rather than silently picking one.
    #[test]
    fn where_a_send_goes_is_said_once() {
        let (c, m) = send_target(&[]).unwrap();
        assert_eq!(Target::of(c.as_deref(), m, None, false), Target::Default);
        let (c, m) = send_target(&["--main"]).unwrap();
        assert_eq!(Target::of(c.as_deref(), m, None, false), Target::Main);
        let (c, m) = send_target(&["--channel", "#发版"]).unwrap();
        assert_eq!(Target::of(c.as_deref(), m, None, false), Target::Channel("#发版"));
        assert!(send_target(&["--main", "--channel", "#发版"]).is_err());
        assert_eq!(Target::of(None, false, Some("m1"), false), Target::Thread("m1"));
        assert_eq!(Target::of(None, false, None, true), Target::Up(None));
        assert_eq!(Target::of(None, false, Some("m1"), true), Target::Up(Some("m1")));
        for both in [&["--up", "--main"][..], &["--up", "--channel", "x"], &["--thread", "m", "--main"], &["--thread", "m", "--channel", "x"]] {
            assert!(send_target(both).is_err(), "{both:?}");
        }
        assert!(send_target(&["--thread", "m", "--up"]).is_ok());
        assert!(Cli::try_parse_from(["mafold", "read", "--up", "--thread", "m"]).is_err());
        assert!(Cli::try_parse_from(["mafold", "read", "--main", "--channel", "x"]).is_err());
        assert!(Cli::try_parse_from(["mafold", "read", "--main"]).is_ok());
    }

    /// What `mafold send <chat> <args…>` posts when `stdin` is piped in.
    fn sends(args: &[&str], stdin: &str) -> Result<String> {
        sends_from(args, stdin.as_bytes())
    }

    fn sends_from(args: &[&str], stdin: impl std::io::Read) -> Result<String> {
        let argv = ["mafold", "send", "72355ef4-c43f-44ba-a0d5-b2c061026cd6"].iter().chain(args);
        match Cli::try_parse_from(argv)?.cmd {
            Cmd::Send { text, file, attach, .. } => send_body(&text, file.as_deref(), !attach.is_empty(), stdin),
            _ => unreachable!(),
        }
    }

    /// A stdin that must not be touched: reading it is the hang a caller
    /// with no pipe would sit in.
    struct NoStdin;
    impl std::io::Read for NoStdin {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("stdin was read, and nothing asked for it");
        }
    }

    /// What `mafold send <chat> <args…>` parses into: `--attach`, `--client-id`
    /// and the text.
    fn send_parts(args: &[&str]) -> Result<(Vec<String>, Option<String>, Vec<String>), clap::Error> {
        let argv = ["mafold", "send", "72355ef4-c43f-44ba-a0d5-b2c061026cd6"].iter().chain(args);
        match Cli::try_parse_from(argv)?.cmd {
            Cmd::Send { attach, client_id, text, .. } => Ok((attach, client_id, text)),
            _ => unreachable!(),
        }
    }

    /// `--attach` takes ONE path per use (repeat it for more) and never eats
    /// the text after it; the client id goes through verbatim, but a blank
    /// one is refused.
    #[test]
    fn attach_takes_one_path_per_use_and_leaves_the_text_alone() {
        let (attach, id, text) = send_parts(&["--attach", "a.png", "--attach", "b.pdf", "看", "这两个"]).unwrap();
        assert_eq!(attach, ["a.png", "b.pdf"]);
        assert_eq!(id, None);
        assert_eq!(text, ["看", "这两个"]);

        let (attach, id, text) = send_parts(&["--client-id", " desk:7f/1 ", "--attach", "a.png"]).unwrap();
        assert_eq!(attach, ["a.png"]);
        assert_eq!(id.as_deref(), Some(" desk:7f/1 "), "passed through verbatim");
        assert!(text.is_empty(), "files alone parse: the text is optional with --attach");

        assert!(send_parts(&["--client-id", "  ", "hi"]).is_err(), "a blank id would make every send its twin");
        assert!(send_parts(&[]).is_err(), "no text, no --file, no --attach: refused as ever");
        assert!(send_parts(&["--client-id", "x"]).is_err(), "an id is not something to send");
    }

    /// Blank text is a message only when there are files: a picture pasted and
    /// sent alone. Without `--attach` it is refused exactly as before — and
    /// with files but no text argument, stdin is never read.
    #[test]
    fn blank_text_is_allowed_only_beside_files() {
        assert_eq!(sends_from(&["--attach", "a.png"], NoStdin).unwrap(), "", "no text arg: nothing read from stdin");
        assert_eq!(sends(&["--attach", "a.png", "  "], "").unwrap(), "", "a blank caption is no caption");
        assert_eq!(sends(&["--attach", "a.png", "-"], "").unwrap(), "", "an empty pipe beside a file");
        assert_eq!(sends(&["--attach", "a.png", "-"], "看这张\n").unwrap(), "看这张");
        assert_eq!(sends(&["--attach", "a.png", "看", "这张"], "").unwrap(), "看 这张");

        // Without files, nothing changed.
        assert!(sends(&[""], "").is_err());
        assert!(sends(&["  "], "").is_err());
        assert!(sends(&["-"], "").is_err());
        let err = format!("{:#}", sends(&["  "], "").unwrap_err());
        assert!(err.contains("the text is blank"), "{err}");
    }

    /// The desktop app finds out whether this `mafold` can send files by
    /// looking for `--attach` in `mafold send --help`.
    #[test]
    fn send_help_names_attach_and_client_id() {
        let err = Cli::try_parse_from(["mafold", "send", "--help"]).err().expect("--help prints the help");
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp);
        let help = err.to_string();
        assert!(help.contains("--attach"), "{help}");
        assert!(help.contains("--client-id"), "{help}");
    }

    /// 2026-10-19/20, linsky's Rei: `… | mafold send <chat> -` — the way
    /// `mafold edit` documents — posted a bubble reading just "-", six times,
    /// each acknowledged "✓ sent". `-` is stdin for `send` exactly as for `edit`.
    #[test]
    fn a_dash_reads_the_text_from_stdin_as_edit_does() {
        let piped = "617.42 的安装脚本好了，现在可以开始：\n1. Win+R → 输入 cmd\n";
        assert_eq!(sends(&["-"], piped).unwrap(), piped.trim_end());
        assert_eq!(
            sends(&["-"], piped).unwrap(),
            msgops::body_from(Some("-"), None, piped.as_bytes()).unwrap(),
            "send and edit read a text the same way"
        );
        // Only a lone `-` means stdin; among words it is a word.
        assert_eq!(sends(&["a", "-", "b"], piped).unwrap(), "a - b");
        assert_eq!(sends(&["没问题", "-", "就这样"], "").unwrap(), "没问题 - 就这样");
    }

    /// Nothing to say is refused before anything is sent: an empty pipe, a
    /// blank argument, a text of nothing but whitespace.
    #[test]
    fn an_empty_text_is_refused_not_sent() {
        assert!(sends(&["-"], "").is_err(), "nothing was piped in");
        assert!(sends(&["-"], " \n\n").is_err());
        assert!(sends(&[""], "").is_err());
        assert!(sends(&["  ", "\t"], "").is_err());
    }

    /// `--file` like `edit`'s, and never together with a text.
    #[test]
    fn send_reads_a_file_as_edit_does() {
        let path = std::env::temp_dir().join(format!("mafold-send-body-{}.txt", std::process::id()));
        std::fs::write(&path, "第一行\n第二行\n").unwrap();
        let p = path.to_str().unwrap();
        assert_eq!(sends(&["--file", p], "").unwrap(), "第一行\n第二行");
        assert!(sends(&["--file", p, "hi"], "").is_err(), "a text OR a file");
        std::fs::write(&path, "\n").unwrap();
        assert!(sends(&["--file", p], "").is_err(), "an empty file is an empty text");
        std::fs::remove_file(&path).ok();
    }

    /// A tap carries what the card's own button carries: most send a string
    /// (an ask answer, a permission verdict), `stop` sends nothing.
    #[test]
    fn a_tap_carries_what_the_button_carries() {
        assert_eq!(tap_payload(Some("Allow"), None).unwrap(), Some(serde_json::json!("Allow")));
        assert_eq!(tap_payload(None, Some(r#"{"name":"x"}"#)).unwrap(), Some(serde_json::json!({"name": "x"})));
        assert_eq!(tap_payload(None, None).unwrap(), None);
        assert!(tap_payload(None, Some("{not json")).is_err());
        assert!(Cli::try_parse_from(["mafold", "tap", "m1", "stop"]).is_ok());
        assert!(Cli::try_parse_from(["mafold", "tap", "m1", "ask:answer", "Cloudflare"]).is_ok());
        assert!(
            Cli::try_parse_from(["mafold", "tap", "m1", "x", "v", "--fields", "{}"]).is_err(),
            "a value and --fields at once is ambiguous"
        );
    }

    /// After a tap the message is shown as it is now — the only place a
    /// refused stop can be seen from here.
    #[test]
    fn after_a_tap_the_message_says_whether_it_took() {
        let writing = serde_json::json!({
            "sender": { "username": "opsdu:claude-code", "kind": "bot" },
            "created_at": "2026-10-06T02:00:00Z",
            "finalized_at": null,
            "content": "查日志中\n{% mafold/generating started=1 beat=1 beatAt=1 tokens=0 shells=0 /%}\n",
        });
        let stopped = serde_json::json!({
            "sender": { "username": "opsdu:claude-code", "kind": "bot" },
            "created_at": "2026-10-06T02:00:00Z",
            "finalized_at": "2026-10-06T02:01:00Z",
            "content": "查日志中\n\n⏹ Stopped.",
        });
        assert_eq!(after_tap(&writing, &stopped, 0), "已停下(不再生成)");
        assert!(after_tap(&writing, &writing, 0).starts_with("仍在进行 —— "), "a refused stop shows as still running");

        let card = serde_json::json!({ "content": "{% mafold/ask answered=\"Cloudflare\" %}\nq|部署|0|去哪?\no|Cloudflare|x\n{% /mafold/ask %}" });
        assert_eq!(after_tap(&card, &card, 0), "卡片已回答:「Cloudflare」");
        assert_eq!(answered_of("{% mafold/ask %}"), None);
    }
}

/// `mafold send --attach` / `--client-id` against a stand-in api: what goes
/// over the wire, in what order, and what never goes at all.
#[cfg(test)]
mod send_attach_tests {
    use super::*;
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const CHAT: &str = "72355ef4-c43f-44ba-a0d5-b2c061026cd6";

    /// What the stand-in api does with one request.
    enum Answer {
        /// This status and body.
        Reply(u16, &'static str),
        /// Read the whole request, then hang up without a word — a proxy that
        /// swallowed the reply after the server had it.
        HangUp,
    }

    /// Every request the stand-in saw, in order: path and body.
    type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    /// A stand-in api. `answer` picks each reply from the path and how many
    /// requests to that same path came before it.
    async fn fake_api(answer: fn(&str, usize) -> Answer) -> (String, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let Some((path, body)) = read_request(&mut sock).await else { continue };
                let before = {
                    let mut log = log.lock().unwrap();
                    let n = log.iter().filter(|(p, _)| *p == path).count();
                    log.push((path.clone(), body));
                    n
                };
                match answer(&path, before) {
                    Answer::HangUp => drop(sock),
                    Answer::Reply(status, body) => {
                        let head = format!(
                            "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
                            if status == 200 { "OK" } else { "Error" },
                            body.len()
                        );
                        let _ = sock.write_all(format!("{head}{body}").as_bytes()).await;
                    }
                }
            }
        });
        (base, seen)
    }

    async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            bytes.extend_from_slice(&chunk[..n]);
            let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&bytes[..end]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") { v.trim().parse().ok() } else { None }
                })
                .unwrap_or(0);
            if bytes.len() < end + 4 + len {
                continue;
            }
            let path = head.split_whitespace().nth(1)?.to_string();
            return Some((path, bytes[end + 4..end + 4 + len].to_vec()));
        }
    }

    /// The api as a send with files meets it: no flags to give (the refresh
    /// keeps what it holds), uploads answered F1, F2, …, the send answered M1.
    fn healthy(path: &str, before: usize) -> Answer {
        match (path, before) {
            ("/api/getFlags", _) => Answer::Reply(200, r#"{"ok":false,"error_code":404,"description":"not here"}"#),
            ("/api/uploadFile", 0) => Answer::Reply(200, r#"{"id":"F1","unique_id":"U1","mime":"image/png"}"#),
            ("/api/uploadFile", _) => Answer::Reply(200, r#"{"id":"F2","unique_id":"U2","mime":"application/pdf"}"#),
            ("/api/sendMessage", _) => Answer::Reply(200, r#"{"ok":true,"result":{"id":"M1"}}"#),
            _ => Answer::Reply(200, r#"{"ok":true,"result":{}}"#),
        }
    }

    fn paths(seen: &Seen) -> Vec<String> {
        seen.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }

    fn sent_bodies(seen: &Seen) -> Vec<Value> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/api/sendMessage")
            .map(|(_, b)| serde_json::from_slice(b).unwrap())
            .collect()
    }

    /// A png header (the bytes, not the name, make it a photo) and a pdf.
    fn two_files() -> (std::path::PathBuf, String, String) {
        let dir = std::env::temp_dir().join(format!("mf-send-attach-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&4u32.to_be_bytes());
        png.extend_from_slice(&4u32.to_be_bytes());
        let shot = dir.join("shot.png");
        std::fs::write(&shot, png).unwrap();
        let paper = dir.join("paper.pdf");
        std::fs::write(&paper, b"%PDF-1.7").unwrap();
        (dir, shot.to_string_lossy().into_owned(), paper.to_string_lossy().into_owned())
    }

    async fn run_send(base: String, out: Outgoing<'_>) -> Result<()> {
        let client = Client::new(base, "test".into());
        tokio::time::timeout(std::time::Duration::from_secs(30), send(&client, CHAT, Target::Main, None, out, true))
            .await
            .expect("the send finished")
    }

    /// THE FEATURE: every file is up before the one `sendMessage`, and that
    /// one request carries the text, the attachments (in the order given,
    /// classified by `mafold attach`'s own door) and the client id.
    #[tokio::test]
    async fn files_go_up_first_then_one_send_carries_text_files_and_id() {
        let (base, seen) = fake_api(healthy).await;
        let (dir, shot, paper) = two_files();
        let files = [shot, paper];
        run_send(base, Outgoing { text: "看这两个", files: &files, original: false, client_id: Some("desk-1") }).await.unwrap();

        assert_eq!(
            paths(&seen),
            ["/api/getFlags", "/api/uploadFile", "/api/uploadFile", "/api/sendMessage"],
            "uploads first, then ONE send — no botAttach afterwards"
        );
        let sent = sent_bodies(&seen);
        assert_eq!(sent[0]["chat_id"], CHAT);
        assert_eq!(sent[0]["text"], "看这两个");
        assert_eq!(
            sent[0]["attachments"],
            json!([
                { "kind": "photo", "id": "F1", "file": "F1" },
                { "kind": "file", "id": "F2", "file": "F2" }
            ])
        );
        assert_eq!(sent[0]["client_msg_id"], "desk-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--original` sends the untouched picture beside the smaller view, as
    /// `mafold attach --original` does; it means nothing without a file.
    #[test]
    fn original_goes_with_an_attached_file() {
        let parse = |args: &[&str]| Cli::try_parse_from(["mafold", "send", CHAT].iter().chain(args));
        for (args, want) in [(&["--attach", "a.png", "--original", "hi"][..], true), (&["--attach", "a.png", "hi"], false)] {
            match parse(args).unwrap().cmd {
                Cmd::Send { original, .. } => assert_eq!(original, want, "{args:?}"),
                _ => unreachable!(),
            }
        }
        assert!(parse(&["--original", "hi"]).is_err());
    }

    /// Files and no words: a message all the same, its text empty.
    #[tokio::test]
    async fn files_alone_are_a_message() {
        let (base, seen) = fake_api(healthy).await;
        let (dir, shot, _) = two_files();
        let files = [shot];
        run_send(base, Outgoing { text: "", files: &files, original: false, client_id: None }).await.unwrap();
        let sent = sent_bodies(&seen);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["text"], "");
        assert_eq!(sent[0]["attachments"], json!([{ "kind": "photo", "id": "F1", "file": "F1" }]));
        assert!(sent[0].get("client_msg_id").is_none(), "no id given, none sent: {}", sent[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An upload that fails sends NOTHING — not the text without its picture.
    #[tokio::test]
    async fn a_failed_upload_sends_nothing() {
        fn second_upload_fails(path: &str, before: usize) -> Answer {
            match (path, before) {
                ("/api/uploadFile", 1) => Answer::Reply(500, "boom"),
                _ => healthy(path, before),
            }
        }
        let (base, seen) = fake_api(second_upload_fails).await;
        let (dir, shot, paper) = two_files();
        let files = [shot, paper.clone()];
        let err = run_send(base, Outgoing { text: "看这两个", files: &files, original: false, client_id: Some("desk-1") })
            .await
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains(&paper) && err.contains("nothing was sent"), "{err}");
        assert!(!paths(&seen).iter().any(|p| p == "/api/sendMessage"), "sent anyway: {:?}", paths(&seen));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path that isn't there is refused before a single byte goes out — the
    /// files that do exist are not uploaded for a message that won't be sent.
    #[tokio::test]
    async fn a_missing_file_is_refused_before_any_upload() {
        let (base, seen) = fake_api(healthy).await;
        let (dir, shot, _) = two_files();
        let missing = dir.join("not-here.png").to_string_lossy().into_owned();
        let files = [shot, missing.clone()];
        let err = run_send(base, Outgoing { text: "hi", files: &files, original: false, client_id: None }).await.unwrap_err();
        assert!(format!("{err:#}").contains(&missing), "{err:#}");
        assert!(paths(&seen).is_empty(), "nothing may reach the api: {:?}", paths(&seen));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a client id, a send whose reply was swallowed is sent again with
    /// the SAME id — the server answers the repeat with the message it already
    /// stored. Without one it is not retried: a repeat would post twice.
    #[tokio::test]
    async fn a_lost_reply_is_retried_only_under_a_client_id() {
        fn first_reply_lost(path: &str, before: usize) -> Answer {
            match (path, before) {
                ("/api/sendMessage", 0) => Answer::HangUp,
                _ => healthy(path, before),
            }
        }
        let (base, seen) = fake_api(first_reply_lost).await;
        let client = Client::new(base, "test".into());
        let sent = client.send_message(Dest::chat(CHAT), "hi", &[], Some("desk-2")).await.unwrap();
        assert_eq!(sent["id"], "M1");
        let bodies = sent_bodies(&seen);
        assert_eq!(bodies.len(), 2, "one retry after the lost reply");
        assert_eq!(bodies[0]["client_msg_id"], "desk-2");
        assert_eq!(bodies[0], bodies[1], "the retry is the same send, same id");

        let (base, seen) = fake_api(first_reply_lost).await;
        let client = Client::new(base, "test".into());
        assert!(client.send_message(Dest::chat(CHAT), "hi", &[], None).await.is_err());
        assert_eq!(sent_bodies(&seen).len(), 1, "no id, no retry");
    }

    /// No files and no id: the body every send always had.
    #[tokio::test]
    async fn a_plain_send_is_the_body_it_always_was() {
        let (base, seen) = fake_api(healthy).await;
        let client = Client::new(base, "test".into());
        client.send_to(Dest::chat(CHAT), "hi").await.unwrap();
        let sent = sent_bodies(&seen);
        assert_eq!(sent[0]["text"], "hi");
        assert!(sent[0].get("attachments").is_none(), "{}", sent[0]);
        assert!(sent[0].get("client_msg_id").is_none(), "{}", sent[0]);
    }
}

/// `mafold docs` as lines: an article in full, search hits with their
/// excerpts, or the topic list.
fn docs_lines(v: &serde_json::Value) -> String {
    let mut out = String::new();
    if let Some(e) = v["error"].as_str() {
        out.push_str(&format!("✗ {e}\n"));
    }
    if let Some(content) = v["content"].as_str() {
        out.push_str(&format!("# {}\n\n{}\n", v["title"].as_str().unwrap_or_default(), content.trim_end()));
        return out;
    }
    if let Some(hits) = v["results"].as_array() {
        if hits.is_empty() {
            out.push_str("No match. That means unverified, not unsupported: say what needs checking.\n");
        }
        for h in hits {
            out.push_str(&format!(
                "{} — {}\n  {}\n",
                h["topic"].as_str().unwrap_or_default(),
                h["title"].as_str().unwrap_or_default(),
                h["excerpt"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
        if !hits.is_empty() {
            out.push_str("Read one in full: mafold docs --topic <topic>\n");
        }
    }
    if let Some(topics) = v["topics"].as_array() {
        for t in topics {
            out.push_str(&format!("{} — {}\n", t["topic"].as_str().unwrap_or_default(), t["title"].as_str().unwrap_or_default()));
        }
    }
    out
}

/// `mafold unfurl`'s readable form: one fact per line, images numbered with
/// their alt text and declared size — what an agent needs to pick one.
fn unfurl_lines(v: &serde_json::Value) -> String {
    let mut out = String::new();
    for (key, label) in [
        ("url", "url"),
        ("title", "title"),
        ("site_name", "site"),
        ("description", "description"),
        ("image", "image"),
        ("touch_icon", "icon"),
        ("favicon", "favicon"),
    ] {
        if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
            out.push_str(&format!("{label}: {s}\n"));
        }
    }
    let images = v.get("images").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    if !images.is_empty() {
        out.push_str("images:\n");
        for (i, img) in images.iter().enumerate() {
            let src = img.get("src").and_then(|x| x.as_str()).unwrap_or_default();
            out.push_str(&format!("  {}. {src}", i + 1));
            if let Some(alt) = img.get("alt").and_then(|x| x.as_str()) {
                out.push_str(&format!(" — \"{alt}\""));
            }
            if let (Some(w), Some(h)) = (img.get("width").and_then(|x| x.as_u64()), img.get("height").and_then(|x| x.as_u64())) {
                out.push_str(&format!(" ({w}×{h})"));
            }
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod unfurl_lines_tests {
    use super::unfurl_lines;

    #[test]
    fn lists_facts_then_numbered_images() {
        let v = serde_json::json!({
            "url": "https://fuse.energy/technology",
            "title": "Technology",
            "site_name": "Fuse",
            "image": "https://fuse.energy/og.jpg",
            "images": [
                {"src": "https://fuse.energy/titan.jpg", "alt": "TITAN", "width": 1600, "height": 1200},
                {"src": "https://fuse.energy/zstar.jpg"}
            ]
        });
        let s = unfurl_lines(&v);
        assert!(s.starts_with("url: https://fuse.energy/technology\ntitle: Technology\nsite: Fuse\nimage: https://fuse.energy/og.jpg\n"));
        assert!(s.contains("  1. https://fuse.energy/titan.jpg — \"TITAN\" (1600×1200)\n"));
        assert!(s.contains("  2. https://fuse.energy/zstar.jpg\n"));
    }
}
