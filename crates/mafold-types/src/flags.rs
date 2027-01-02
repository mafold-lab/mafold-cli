//! The feature-flag registry (.docs/feature-flags.md) — every key, its
//! compile-time default and its metadata, in ONE place both sides read.
//!
//! A flag is born HERE (invariant ①: the server record is a rollout override
//! only, never a second default). The client core resolves the flags its
//! clients read from this table (`mafold-core/src/flags.rs`); the api reads it
//! for the flags it gates on — what a key means when it has no record — and
//! the admin portal lists it, so what the page says a missing record does is
//! the declaration the server obeys, not a description of it.
//!
//! Lives in the wire crate, not the core, because the api reads it too. Delete
//! an entry together with its gate code when the feature hits 100%.

use serde::Serialize;

/// A client that reads a flag (gates UI or behaviour on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagClient {
    Web,
    /// The phone app (mafold-rn).
    Phone,
    /// The bot daemon (mafold-cli), evaluated as the bot's own handle.
    Daemon,
}

/// Whether the api gates on a flag, and what it decides for a key with no
/// record. The two directions really differ by key — deleting a record turns
/// some features ON server-side and others OFF — so each flag says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagServer {
    /// The api never reads it; only clients do.
    NotRead,
    /// No record ⇒ the server lets everyone through (a cutover that changed
    /// nothing until someone wrote a record).
    OpenWithoutRecord,
    /// No record ⇒ the server keeps it shut (something opened on purpose:
    /// a launch, a new way to spend money).
    ClosedWithoutRecord,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct FlagMeta {
    pub key: &'static str,
    /// Production default on the clients (when neither an override nor a
    /// server value exists).
    pub default: bool,
    /// Default in dev/internal builds (`set_flags_dev(true)`) — preserves the
    /// old devmode.ts behavior of dev-only tabs without magic overrides.
    pub dev_default: bool,
    pub label: &'static str,
    pub description: &'static str,
    /// Who owns the flag's lifecycle (flags are temporary — see the doc §6).
    pub owner: &'static str,
    /// yyyy-mm added — lets a periodic check surface stale flags.
    pub added: &'static str,
    /// Which clients read it. Empty = only the api does; the client core
    /// leaves such a flag out of what it resolves.
    pub clients: &'static [FlagClient],
    pub server: FlagServer,
}

use FlagClient::{Daemon, Phone, Web};
use FlagServer::{ClosedWithoutRecord, NotRead, OpenWithoutRecord};

/// The registry. Keys must match the server's control-plane records and the
/// gate code on every client.
pub const KNOWN_FLAGS: &[FlagMeta] = &[
    // `provider:<id>` holds a connection provider back for a cohort: "add a
    // connection" offers it only where the flag resolves on (web's
    // `providerOffered`; the onboarding guide asks the same before it names
    // Google). Google's app is in Testing — Google lets only listed
    // test accounts consent — so its rollout is an account list, not a percent.
    FlagMeta {
        key: "provider:google",
        default: false,
        dev_default: true,
        label: "Google connection",
        description: "Offers Google (Gmail + Calendar) under Add connection. Its Google app is in \
                      Testing: only invited test accounts can consent. The onboarding guide reads \
                      it too, to offer Gmail only where the card can open it.",
        owner: "ops",
        added: "2026-09",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // ModelArk (a user's OWN Seedance key) is held back until the video line's
    // e2e passes on devapi (@realopsdu 2026-10-06). Registered BEFORE the
    // provider lands: the connection pack goes live within 15 minutes of the
    // merge that adds a provider, while this gate reaches the web only with
    // its next release — so the gate has to be out there first.
    FlagMeta {
        key: "provider:modelark",
        default: false,
        dev_default: true,
        label: "ModelArk connection",
        description: "Offers BytePlus ModelArk (Seedance video, on your own key) under Add \
                      connection. Held back until the video line launches.",
        owner: "linsky",
        added: "2026-10",
        clients: &[Web],
        server: NotRead,
    },
    // Apple Developer (ops 12-02): signed in to and kept by Mafold Cloud
    // (`mafold-api/src/keeper.rs`). Held back while ops is its first user —
    // the sign-in runs on Apple's private endpoints, and his account is where
    // the keeper's numbers (how long a session lasts, when the code comes back)
    // get measured. The server reads it too: only an account it is on may
    // start a sign-in, whatever a client offers.
    FlagMeta {
        key: "provider:apple-developer",
        default: false,
        dev_default: false,
        label: "Apple Developer connection",
        description: "Offers Apple Developer under Add connection: sign in with your Apple Account and \
                      its code, and Mafold Cloud keeps the sign-in (App Store Connect key + the web \
                      session for App Review, privacy labels, agreements).",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // `modelBot:<handle>` is an official model bot's LAUNCH: the server keeps
    // the bot coming-soon (off the roster, silent in its DMs) for everyone the
    // flag is not on for, and a key with no record is CLOSED there — a launch
    // is opened on purpose (`Store::model_bot_live_for`). Named by the bot's
    // own profile (`templates/official/<handle>.json` `launch_flag`); clients
    // read nothing from it, the roster they fetch already reflects it.
    FlagMeta {
        key: "modelBot:gemini",
        default: false,
        dev_default: false,
        label: "Gemini official bot",
        description: "Opens @gemini (Gemini on the router's Google seat, paid from the reader's \
                      google wallet). Until it is on for you, @gemini stays coming soon.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-22: a card resolves only once a reviewer approved that version
    // (`CardVersion::approval`). Approvals are recorded whether or not this is
    // on; the switch decides whether resolution waits for them, so every live
    // card can be approved on prod BEFORE unapproved ones disappear. Read for
    // the reader (a signed-in resolve), so it can be tried on one account
    // first; a signed-out resolve is gated only once it is on for everyone.
    FlagMeta {
        key: "cardApprovalGate",
        default: false,
        dev_default: false,
        label: "Card approval gate",
        description: "Cards resolve only in versions a reviewer approved (admin portal ▸ Cards). \
                      Unapproved cards read as cards that don't exist.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "starterTutorial",
        default: false,
        dev_default: true,
        label: "Starter tutorial",
        description: "Three guided starter quests in Activity Center.",
        owner: "ops",
        added: "2026-09",
        clients: &[Web],
        server: OpenWithoutRecord,
    },
    FlagMeta {
        key: "showIds",
        default: false,
        dev_default: false,
        label: "Show chat & message IDs",
        description: "Profiles show a copyable chat id; message menus show the message id.",
        owner: "ops",
        added: "2026-07",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "gardenApps",
        default: false,
        dev_default: true,
        label: "Moments & Garden",
        description: "Reveals the bottom tab switcher (Moments / Chats / Garden) under the chat list.",
        owner: "ops",
        added: "2026-07",
        clients: &[Web, Phone],
        server: OpenWithoutRecord,
    },
    FlagMeta {
        key: "gardenOnePath",
        default: false,
        dev_default: false,
        label: "New garden (mafold/garden)",
        description: "The garden opens mafold/garden and 收进园地 writes its pins, on web and phone \
                      alike. Off = the pre-switch path (web: opsdu/garden-beta + the old garden room; \
                      phone: the garden DM). Turn on for everyone once garden.mafold.app is switched, \
                      then delete the old path with this flag.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "gardenWorksV2",
        default: false,
        dev_default: false,
        label: "Garden activity v2",
        description: "动态 also shows other people's agents when they answer you, marked with whose they \
                      are, and the ones writing to you right now; card type definitions are no longer works. \
                      (Its work series were never shipped — gardenWorksV3 replaced them, linsky 10-08.) \
                      Read by getAppViewerProfile for the viewer.",
        owner: "linsky",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // linsky 10-08: 「生成的东西忠实地全部放进来,不让 agent 判断」.
    FlagMeta {
        key: "gardenWorksV3",
        default: false,
        dev_default: false,
        label: "Garden works v3 (every output)",
        description: "The garden's 作品 are everything the person's own agents produced, judged by nobody: \
                      every HTML card and every file on every finished message they sent, wherever the \
                      person can still read it (getAppViewerProfile `outputs`, listViewerOutputs, \
                      getViewerOutput). Card type definitions are no longer works.",
        owner: "linsky",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // linsky 11-03 收藏 rework (#1487), put behind a flag after the fact (opsdu 11-05:
    // 「新功能要 write behind flags,不然会影响发版节奏」).
    FlagMeta {
        key: "gardenSavedV2",
        default: false,
        dev_default: true,
        label: "Garden 收藏 v2 (fixed shelves)",
        description: "The garden's 收藏 on five fixed shelves (网站, 文章&书籍, 图片, 视频, 消息) \
                      with real cards, a website's from getViewerLinkCards (its share image and a \
                      real screenshot). Read by getAppViewerProfile for the viewer and gates \
                      getViewerLinkCards. Off = the garden's old 收藏 page, and getViewerLinkCards \
                      answers no cards. (收藏进园地 left the chat menus outright in #1497.)",
        owner: "linsky",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // opsdu 11-07: what he called 「建站功能 garden 里面被删了」 is 作品's sites —
    // a site a mini app runs on folds into the app (#816), and none has a picture.
    FlagMeta {
        key: "gardenSites",
        default: false,
        dev_default: true,
        label: "Garden 作品: 站点 row",
        description: "A 站点 row at the top of the garden's 作品 tab: every *.mafold.app site of                       the person and their agents, the mini app that runs on it, whether the plan                       holds it back, and a real screenshot (the 收藏 site cards' page_shots track,                       one per deploy). Read by getAppViewerProfile (`sites`). Off = no `sites`,                       no screenshot asked for, and 作品 as before.",
        owner: "linsky",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Owner 10-06, after seeing it live: "样式还行但不能这样直接上,要隐藏".
    // Off until the owner turns it on. A phone binary built before this entry doesn't
    // know the key and resolves it off too; turning it ON for phones therefore
    // needs the next app@ binary.
    FlagMeta {
        key: "premiumRing",
        default: false,
        dev_default: false,
        label: "Premium avatar ring",
        description: "The blue → pink ring around a Premium member's avatar (heartbeat ripples while \
                      they are online, still while offline, opened where the online dot sits), on web \
                      and phone alike. Off = no ring; the crown by the name is unaffected.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Read by the daemon (`mafold-cli`), not a UI: a bot evaluates as its own
    // handle, and an allowlist entry naming a person covers their bots too —
    // so it is switched on per person, from the server, with nothing to set on
    // the Windows machine itself.
    FlagMeta {
        key: "windowsBackground",
        default: false,
        dev_default: false,
        label: "Windows background tasks",
        description: "On Windows, an agent's background Bash is started by the daemon with no \
                      console window, outlives the turn and is reported back in a new turn — \
                      as on macOS/Linux. Off = background Bash stays turn-scoped, as before.",
        owner: "ops",
        added: "2026-10",
        clients: &[Daemon],
        server: NotRead,
    },
    // Owner 10-22 (via realopsdu): the daemon's own «⏳ 后台还在跑» / «超过 2 小时»
    // messages go; what happens to a background task is handed to the agent,
    // which decides what to say. Read by the daemon, per person like the one
    // above; off until verified on dev and released.
    FlagMeta {
        key: "bgtaskEvents",
        default: false,
        dev_default: false,
        label: "Background tasks: events to the agent",
        description: "Each background task is watched on its own clock until it exits — no two-hour \
                      cut-off — and what happens to it (finished, killed by its timeout, log gone \
                      quiet, running very long) goes to the agent, which decides whether to say \
                      anything. The daemon posts no «still running» / «over two hours» messages of \
                      its own. Off = the old watcher: one clock per channel, those messages, and \
                      watching stops after two hours.",
        owner: "ops",
        added: "2026-10",
        clients: &[Daemon],
        server: NotRead,
    },
    // Ops 11-13 (the mafold/brain card, demo → "Build it"): an agent's turn
    // shows its work in one card that stops at a set height, the agent talks
    // to the room with `mafold send` while it works, and the turn ends on its
    // summary with the steps folded under it. Read by the daemon as the bot,
    // per person like the two above; off until seen on the real page. The api
    // reads it the same way for the agents it runs (ops 12-28 «Build both»).
    FlagMeta {
        key: "brainCard",
        default: false,
        dev_default: false,
        label: "Agents: the brain card",
        description: "While an agent works, its thinking, reads, edits and commands go into one \
                      card that stops at a set height and scrolls, with the time, tokens and Stop \
                      under it. The agent tells the room what matters with `mafold send` as it \
                      goes, and the card moves below each message it sends, so it stays last. \
                      When the agent finishes, the card gives way to its summary, with the steps \
                      folded under it. Off = the reply grows as the agent works and its trail \
                      folds into a lid above the answer, as before. Agents on a computer and \
                      agents Mafold runs (Cloud, @claude) alike.",
        owner: "ops",
        added: "2026-11",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // Owner 10-09: the left rail is fine as the wide-screen default, but it
    // goes out behind this flag, off, with its own line on the release card —
    // on only once the owner has clicked it there.
    FlagMeta {
        key: "folderRail",
        default: false,
        dev_default: false,
        label: "Folder tabs on the left",
        description: "On a wide screen the chat-list folder tabs become a rail down the column's left \
                      edge (mafold-mac's sidebar rail; the desktop shell's window lights at its head), \
                      and Settings > Chat Folders offers left / top. Off = the strip across the top, \
                      no choice offered.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web],
        server: NotRead,
    },
    // realopsdu 10-11: people convert by hand because nothing says payments
    // already convert. The wallet's head says it now; off until verified on
    // dev and released.
    FlagMeta {
        key: "walletAutoFirst",
        default: false,
        dev_default: false,
        label: "Wallet: auto convert first",
        description: "The wallet states auto convert in its head (the switch, the funding pocket) and \
                      Convert drops from the action pills to one row under it; the Settings tab goes, \
                      the starter tutorial's convert scene teaches auto convert, and the Premium card \
                      moves from the wallet to Settings. Off = the old layout. (Activity names auto \
                      converts either way — that reads the server's `auto` field, not this flag.)",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The wallet re-laid (ops 10-29, #钱包页改版 demo v3.2). Implies the
    // auto-convert-first behaviour above whatever that flag says.
    FlagMeta {
        key: "walletV2",
        default: false,
        dev_default: false,
        label: "Wallet: re-laid page",
        description: "A top row (Search, Model prices, How it works), the balance with provider pills \
                      instead of the slider, four round buttons (Deposit, Transfer, Details, Convert), \
                      an Activity card that opens with the auto-convert switch and shows each auto \
                      convert under the payment it funded, then Holdings and Authorized to spend as \
                      cards; on web one band across the top and 2–3 card columns. Off = today's page.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The re-laid profile page (RN + web Profile). Its tab bar asks the api
    // `getProfileTabs`; an api without the route just means no tab is left out.
    FlagMeta {
        key: "profileV2",
        default: false,
        dev_default: false,
        label: "Profile: re-laid page",
        description: "One header layout with or without a banner (avatar + actions, name, @handle · \
                      presence, bio, who runs a bot), clear-history in ⋯, and a tab bar that keeps \
                      only the tabs with something in them. Off = the old layout.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Sending pictures as `.docs/thumbnail-v1.md` Phase 2: the ≤2560 view and
    // the inline strip go up, the original only when "Original" is ticked. Off =
    // the picked file goes up as it is. Irreversible per send (an original not
    // uploaded is never on the server), hence a flag tried by the owner first.
    FlagMeta {
        key: "thumbSend",
        default: false,
        dev_default: false,
        label: "Pictures: send view + strip",
        description: "A picture is sent as its view (fitted into 2560, screenshots lossless, photos q85) \
                      with a 40px inline strip; the composer offers \"Original\" (off, not remembered) \
                      to send the untouched file beside it. Off = the picked file is uploaded as is.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone, Daemon],
        server: NotRead,
    },
    // The bubble's copy of a picture (`.docs/thumbnail-v1.md` §3.5, owner 12-18
    // «应该有个压缩版»): beside the view, the sender also uploads a ≤1280 lossy
    // copy that bubbles and grids load. Readers use one whenever a file has it,
    // flag or not; this gates only who SENDS one.
    FlagMeta {
        key: "photoSmall",
        default: false,
        dev_default: false,
        label: "Pictures: send a small copy for bubbles",
        description: "Beside the view, a picture also goes up as a ≤1280 lossy copy (never under 720 \
                      on its short side) that bubbles, grids and reply chips load; full screen still \
                      loads the view. Off = bubbles load the view, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone, Daemon],
        server: NotRead,
    },
    // One copy per picture (`.docs/thumbnail-v1.md` §3.6, ops 12-24 «没有勾选原图,
    // 是否传一个压缩版就够了呢» → «长边 1280»).
    FlagMeta {
        key: "onePhoto",
        default: false,
        dev_default: false,
        label: "Pictures: send one light copy",
        description: "A picture sent in a chat goes up as one ≤1280 lossy copy (never under 720 on its \
                      short side), screenshots too, with nothing beside it; ticking Original sends the \
                      picked file as well. Needs thumbSend, and photoSmall does nothing with it. Off = \
                      the ≤2560 view, screenshots untouched.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Inline media in replies (`.docs` design: 回复嵌图方案稿 v4): open_url lists
    // a page's pictures, `unfurlUrl` answers, and the media/cite cards are
    // offered to agents.
    FlagMeta {
        key: "inlineMedia",
        default: false,
        dev_default: false,
        label: "Inline media in replies",
        description: "Agents can put a page's real pictures in a reply: open_url lists them, unfurlUrl \
                      answers, and the media / cite cards are offered. Off = none of it.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Room retirement (#1203/#1204) as hosted bots teach it: @mafold's app
    // builder and the bundled product help send one-chat data (a poll, a game,
    // a roll call) to an html card's shared state and lasting data to an app's
    // own backend, instead of a room. web@0.1.171 / app.js@30 can't write that
    // card state or deliver `appEvent`, so it stays shut until the clients
    // that can are live (card 18) — realopsdu 10-29.
    FlagMeta {
        key: "roomRetireHosted",
        default: false,
        dev_default: false,
        label: "Hosted bots teach room-free apps",
        description: "@mafold's app builder answers a poll, a game or a roll call with an html card that \
                      keeps shared state, and builds shared apps with their own backend instead of a room; \
                      the hosted product help says the same. Read for the person the turn answers to. \
                      Off = the builder and the help teach the room, as before.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // The api reads it for Moments push notifications: a person without the
    // tab must not be pinged about a feed they can't open (`push.rs`).
    FlagMeta {
        key: "moments",
        default: false,
        dev_default: true,
        label: "Moments",
        description: "The Moments tab (author feed + composer). WIP — gated separately from gardenApps so Garden can ship without exposing unfinished Moments.",
        owner: "ops",
        added: "2026-07",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ── Read by the api only ──────────────────────────────────────────────
    // The admin portal's Premium switch (`adminPremiumPause` / `Reopen`) is
    // this record: `off` stops new sales, deleting it reopens them.
    FlagMeta {
        key: "premiumSales",
        default: false,
        dev_default: false,
        label: "Premium checkout",
        description: "New members can start Premium. Off = sales paused; existing members keep theirs. \
                      The Overview's Premium switch writes this same record.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: OpenWithoutRecord,
    },
    FlagMeta {
        key: "topups",
        default: false,
        dev_default: false,
        label: "Wallet top-up packs",
        description: "Offers wallet top-up packs (Stripe, or the App Store from an iPhone). Also needs \
                      Premium checkout open.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "iap",
        default: false,
        dev_default: false,
        label: "App Store in-app purchase",
        description: "Offers App Store purchases (Premium, top-ups) to the account instead of Stripe.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "iapSandbox",
        default: false,
        dev_default: false,
        label: "App Store sandbox credit",
        description: "Accounts whose App Store sandbox (TestFlight) purchases are credited like real ones.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Stripe's checkout (ops 11-04: "pivot all payment methods to waffo").
    // Off = nobody starts a new Stripe purchase; a Stripe subscription that
    // already runs keeps its billing portal and its webhook. A person's
    // switch, so going back takes no release.
    FlagMeta {
        key: "stripeCheckout",
        default: false,
        dev_default: false,
        label: "Sell through Stripe",
        description: "Stripe's checkout for Premium, the Pro Pass and credit. Off = Waffo sells on the \
                      web and Android instead; anyone already subscribed through Stripe keeps Manage.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: OpenWithoutRecord,
    },
    // Waffo Pancake, the merchant of record for Alipay and WeChat Pay (ops
    // 11-02): its buttons on the Premium and top-up cards, and the server's
    // `waffo|` checkout. The webhook credits whatever it was opened for.
    FlagMeta {
        key: "waffo",
        default: false,
        dev_default: false,
        label: "Pay with Alipay / WeChat Pay",
        description: "Offers Waffo's checkout (Alipay, WeChat Pay, cards) on the Premium and top-up \
                      cards: monthly Premium, 1 or 12 prepaid months that don't renew, and credit. \
                      Prices are before tax, which Waffo adds. Never offered inside the iPhone app.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "imageGen",
        default: false,
        dev_default: false,
        label: "Image generation tool",
        description: "Agents get the image tool (Gemini image models, paid from the person's wallet). A \
                      new way to spend someone's wallet is only ever opened on purpose.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // The activity center's two new tabs (owner 10-21, demo 800e27fa; plan
    // DEV #desktop优化 3efe3021). Two flags, not one: the 电脑 tab ships with
    // phase one, the 回报 tab needs phase two's billing ids first, and neither
    // should wait for the other. Both gate the panel only — the cards answer
    // nobody but the asker about their own computers and replies either way.
    FlagMeta {
        key: "activityComputer",
        default: false,
        dev_default: true,
        label: "Activity center: Computers tab",
        description: "The activity center's dial becomes 电脑 / 回报 / 任务 and the 电脑 tab shows the \
                      mafold/computers card: what needs you, your bots at work on each computer, and \
                      (in the desktop app) this computer's controls; Settings gets a Computers section. \
                      Off = the old dial.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "activityReport",
        default: false,
        dev_default: true,
        label: "Activity center: Reports tab",
        description: "The 回报 tab shows the mafold/receipts card: today's replies by your bots and to \
                      you, what each cost per currency (or own subscription), its timeline and settlement. \
                      Needs activityComputer for the three-tab dial. Off = the tab is not shown.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // New Agent in three steps (ops 10-29, DEV #新建agent流程). It replaces
    // the New Agent editor for everyone, so it waits behind this until ops
    // says ship to all; the old editor stays whole for flag-off and is removed
    // only then. createBot's `sign_in` is optional and only the panel sends
    // it, so the server needs no gate of its own.
    FlagMeta {
        key: "newAgentFlow",
        default: false,
        dev_default: true,
        label: "New Agent in three steps",
        description: "New Message's ✦ mode is New Agent in three steps, in the same modal (web: its \
                      460 × ≤680 card; phone: its full-screen sheet): ① who (avatar, name, username) \
                      ② where (Mafold Cloud or one of your computers, online or not) ③ runtime and \
                      what it signs in with. Off = the old editor (web) / the New Bot form (phone).",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Onboarding step 3 (ops 10-29 "Build it"): @mafold sets up a newcomer's
    // first AI. Behind this until ops has seen it work end to end on dev; it
    // is separate from newAgentFlow, which ops opens to everyone on his own
    // call. Only the api reads it: it decides whether @mafold has the tool
    // and the instructions, and the card's tap re-checks it. The card's
    // «Set it up myself» door opens whatever New Agent the reader has.
    FlagMeta {
        key: "onboardingAgent",
        default: false,
        dev_default: false,
        label: "@mafold sets up your first AI",
        description: "@mafold can propose an AI for the person it is talking to — name, persona, \
                      Run on Mafold paid from their wallet — as a card. One tap on Create builds it \
                      in their namespace (bot_plans: one approval, used once); «Set it up myself» \
                      opens New Agent with Run on Mafold picked. Off = @mafold points at New Agent \
                      in words.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // One request card for every consent (ops 11-11, on opus48's 14-card set):
    // Mafold asks, the request is held by the server beside the card, and the
    // tap names only a choice among what the card offered. Only the api reads
    // it — it decides which card a request is posted as, keyed on whoever is
    // being asked; the card draws whatever it is sent.
    FlagMeta {
        key: "consentV2",
        default: false,
        dev_default: false,
        label: "Requests: one consent card",
        description: "A request to use a connection, spend from a wallet, read a chat or build \
                      apps is posted as one card, mafold/consent: who asks, what of yours, why in \
                      its own words, and the length, cap or scopes as choices, the asked one picked. \
                      The request is held by the server; a tap carries only the choice. Allowed \
                      cards say what was given and until when, and can take it back. Off = the four \
                      cards of before.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // The update pill and its loading screen (owner 10-22, demo upd-demo v4:
    // copy 「A 说清楚」, loading screen 「A 回到徽章」). Two flags, not one: the
    // loading screen is seen on every open and may go out on its own, ahead
    // of the pill or without it. The desktop app loads the web, so it reads
    // the Web entry. A phone binary built before these entries has no default
    // for them, but the server's record for an account still reaches it (the
    // core carries server-only keys), so opening one for an account needs no
    // app@. Rolling out = the record set on; deleting it turns the flag off.
    FlagMeta {
        key: "updatePill",
        default: false,
        dev_default: true,
        label: "Update pill",
        description: "When a newer build is ready (the web page, the phone's JS bundle, an App Store or \
                      APK version, the desktop app), the activity center's badge in the bottom tab bar \
                      stretches into a pill over the tab switcher that says what it is and offers to \
                      update; Settings > Updates shows the same state. Off = as before: the web reloads \
                      quietly at the next page switch, a phone bundle takes over at the next cold start, \
                      Android checks only from Settings, the desktop app only notifies from the system \
                      and the tray.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "bootCurtain",
        default: false,
        dev_default: true,
        label: "Loading screen: back to the badge",
        description: "From the first frame the app opens on its own ground colour with the Mafold icon \
                      in the middle (a spinner joins below it only when loading is slow); once the first \
                      screen is ready the icon flies down into the activity center's badge. Off = as \
                      before: web shows nothing, then a spinner after 400 ms; the phone shows a plain \
                      background until the first screen.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // 更新胶囊的「预览」(本人 10-24 拍「预览入口要」,更新胶囊 PV):胶囊只在真有新版时伸,本人手上的
    // 正式包这几天等不到一个 —— 给要试的号开,设置 ▸ 更新 底下几行往这台机器的胶囊里喂假的(真组件、
    // 假来源,client-shared/updatePillDemo.ts 两端一份)。生产关、dev 开:开发包、dev 环境天然看得到,
    // 原来计划里「设置 ▸ 开发者」的演示行由它替代,不另做。跟 updatePill 一样老壳也读得到服务端记录。
    FlagMeta {
        key: "updatePillPreview",
        default: false,
        dev_default: true,
        label: "Update pill: preview rows",
        description: "Only for accounts that want to try the update pill. Settings > Updates shows a few \
                      preview rows at the bottom (with updatePill on too); tapping one feeds this \
                      device's pill a pretend update — new web page, desktop app, in-place bundle, App \
                      Store, install package, waiting while busy, up to date, reset — so the real pill \
                      stretches out of the badge. Nothing really reloads, swaps the bundle, opens the \
                      store or downloads. Off = Settings > Updates as before.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // 谁能私聊我(本人 10-25 点头):Premium 可设「只收 Premium」,认证号还能设「只收名单里的人」。
    // 服务端按设置的那个人(AI 号按它的主人)看这个开关:没记录 ⇒ 存着的设置一概不生效,开关就是
    // 总闸;两端的设置项也跟着它。被拦的那一边(资料页的说明、锁住的输入框)不看开关 —— 服务端
    // 拦了,谁都该看到为什么。
    FlagMeta {
        key: "dmPrivacy",
        default: false,
        dev_default: true,
        label: "Who can message me",
        description: "Settings > Privacy and Security gets \"Who can message me\": Premium members (and \
                      verified accounts) may allow only Premium members; verified accounts may allow \
                      only the people and groups on a list. People they've chatted with keep writing; \
                      new people who don't qualify can't start a chat with them or add them to groups. \
                      An AI account is judged by its owner. Off = the setting isn't offered and any \
                      stored one is not enforced.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The Settings ▸ Connections redesign (ops 10-29 "Build it", demo v3: tiles
    // under category tabs, search, every supported service, several accounts
    // per service). Server-read because the page brings two routes no other
    // surface has — giving one of your agents access from your own page and
    // choosing which account it uses first — and those answer only where this
    // is on, so nothing can call them before the owner opens the page.
    FlagMeta {
        key: "connectionsPage",
        default: false,
        dev_default: true,
        label: "Connections: the new page",
        description: "Settings > Connections becomes one page of tiles: every supported service under \
                      tabs (All, Agent logins, Model keys, Apps, Computers, Secrets) with a search box, \
                      what needs you first, several accounts per service, and per account which of \
                      your agents may use it, until when, and which account each agent uses first. \
                      The phone gets the same page. The api answers grantConnectionAccess and \
                      setConnectionOrder only where this is on. Off = the old Connections list.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Garden and the Activity Center as one drawer (ops 11-08, demo rounds
    // 1–5 in their DM's #设计系统统一): the M slides the panel out of the
    // window's left edge. (The header's garden button it replaced is gone
    // for everyone, ops 11-18.) The web's; the phone reads activityDrawerPhone.
    FlagMeta {
        key: "activityDrawer",
        default: false,
        dev_default: false,
        label: "Activity: one drawer for Garden and the Activity Center",
        description: "Tapping the M slides one panel out of the window's left edge, as tall as the \
                      chat list and as wide as the list up to its new-chat button, with Now, \
                      Agents, Works and Tasks. The M rolls into its bottom-right corner and the \
                      tab bar steps aside while it's open. Off = the Activity Center that grows \
                      out of the M.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-09 (#气泡流式伸缩动画): a reply's bubble stretches and shrinks on a
    // spring while it is written, instead of jumping a line or two at each
    // ~300 ms push; picked «B · Spring» on the demo card. One spring for both
    // clients (client-shared/bubbleMotion.ts).
    FlagMeta {
        key: "bubbleMotion",
        default: false,
        dev_default: false,
        label: "Chat: bubbles stretch as a reply is written",
        description: "While a reply is being written, its bubble stretches and shrinks to what it \
                      holds on a spring, and the messages above move with it, instead of jumping \
                      a line or two at each update. When the reply finishes, the working box folds \
                      into the answer the same way. Reduce Motion keeps the jumps. Off = the bubble \
                      takes each update's size at once, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-09 (#draft 移到最新 + steer, message 1a71073c): 「api增加一个 更新draft
    // 位置的功能 让他可以移动到最新 · 需要非常丝滑的动画」. A steer used to open a
    // fresh draft below the person's message, copy the reply in and throw the old
    // one away — on screen the bubble vanished and reappeared one frame later.
    // With this on, the producer moves the SAME draft (`botMoveDraft`) — read as
    // the bot by the daemon, and by the api for a hosted agent — and the apps
    // glide it there («A · Glide» on the demo card), read as the person
    // looking. An app with it off still puts a moved row in its new place, at
    // once: the move is the server's, whoever's flag it was.
    FlagMeta {
        key: "draftMove",
        default: false,
        dev_default: false,
        label: "Agents: a steered reply moves, the same bubble",
        description: "When someone writes while an agent is still replying, the reply moves below \
                      their message as the same bubble, and an answer to what they said lands in \
                      that bubble too. In the apps, the rows glide to their new places. Reduce \
                      Motion keeps them still. Off = the reply is reopened below their message as \
                      a new bubble, as before, and a reply someone else's agent moved takes its \
                      new place at once.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone, Daemon],
        server: ClosedWithoutRecord,
    },
    // linsky/opsdu 11-14: a link in a chat message draws a card under it, the
    // way WeChat draws a shared link — the page's name, title, words and
    // picture, from the same page cache the garden's site cards read
    // (`resolvePage`). The composer shows the card before it goes, with a ✕
    // to send the link bare. Server-read: `resolvePage` answers for pages
    // with this on (as it does with inlineMedia), and `sendMessage` keeps the
    // sender's `link_preview_options` only from someone it is on for.
    FlagMeta {
        key: "chatLinkCards",
        default: false,
        dev_default: true,
        label: "Chat: link cards",
        description: "A link in a message draws a card under it: the site's name and icon, the \
                      page's title, a line of what it says and its picture (resolvePage, the \
                      cache the garden's site cards share). A message that is only a link becomes \
                      the card. The composer shows the card above the box before sending, with a \
                      ✕ to send the link bare and a switch when the text has several links. \
                      Off = links stay links, as before.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // linsky 11-13: the old garden's 收藏, native in the drawer that replaced the garden page —
    // a 收藏 tab between Works and Tasks, read from the garden's pins (GET /api/pins).
    FlagMeta {
        key: "drawerSaved",
        default: false,
        dev_default: true,
        label: "Activity drawer: 收藏 (Saved)",
        description: "A 收藏 tab in the Activity drawer, between Works and Tasks: what you saved to \
                      the garden (select ▸ forward ▸ 园地, and the old garden's collection) on its \
                      five fixed shelves — 网站, 文章&书籍, 图片, 视频, 消息 — each with its own card. \
                      Read from the garden's own pins; a website's card comes from \
                      getViewerLinkCards (gardenSavedV2). Off = the drawer without 收藏. The web's \
                      drawer (activityDrawer) and the phone's (activityDrawerPhone) alike; on the \
                      phone a document's cover is the server's drawing of its first page \
                      (fileCovers), else a book's face.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // linsky 11-17: the avatar being chosen wears a ring in its own colours, like
    // Dia's tile frame — the folded list, the forward picker and drop rows alike.
    FlagMeta {
        key: "avatarHalo",
        default: false,
        dev_default: true,
        label: "Avatar halo while choosing",
        description: "Where the reader is choosing a chat by its avatar — the folded chat list, \
                      the forward picker's rows, a chat row a file is dragged over — the avatar \
                      gets a thin ring in its own colours, each where it sits in the picture \
                      (lib/avatarHalo.ts). Under the pointer the ring turns, a soft glow breathes \
                      outside it and the avatar comes forward a little; once chosen it slows to a \
                      stop and the glow goes out; the folded list's open chat keeps it, still. \
                      Off = the accent ring and the accent breathing circle, as before.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // linsky 11-19 「这个分享页太阳痿了…完全让人没有分享欲」, six versions; opsdu 11-20
    // 「1 及格了」— the 名片 (business card). opsdu 11-19 in the same thread: Premium
    // on the phone is a page of its own, like the other Settings rows. Since ops
    // 12-10 the card is everyone's (Settings' QR button opens it, flag or not);
    // the key keeps the Premium half.
    FlagMeta {
        key: "shareCard",
        default: false,
        dev_default: true,
        label: "Premium page (phone)",
        description: "On the phone layout the Premium row opens a Settings page of its own \
                      (back arrow, title) instead of a sheet. Off = the Premium sheet, as before. \
                      (Until 12-10 it also put the share card behind Settings' QR button; that \
                      card is everyone's now.)",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // linsky 11-18 (demo v3, msg 8f7ff775): the drawer's cards go into a chat by
    // dragging them there; opsdu 11-18: nothing goes without a confirm.
    FlagMeta {
        key: "drawerDrag",
        default: false,
        dev_default: true,
        label: "Activity drawer: drag cards into a chat",
        description: "A card in the Activity drawer's 收藏 and 作品 can be dragged out. Beside an \
                      open chat: let go over its messages and a confirm asks before it goes; let \
                      go on the composer and it waits there to be sent (a file as an attachment, a \
                      website as its address). Without a chat beside it (a narrow window): the \
                      drawer steps aside, the chat list is where it goes, and the me pill at the \
                      top says to whom and holds the confirm. Files go by their id (no upload), \
                      websites as their address (chatLinkCards draws the card), saved messages \
                      and cards as a forward. Off = the cards only open, as before.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // The desktop window's own corners (ops 11-07: "desktop's four corners
    // line up with the chat list's"). The page hands this to the shell (cap
    // `window-corners`), which makes the window accordingly at its next launch:
    // see-through or not is decided when a window is made. mafold-desktop
    // windowCorners.ts has why the line round a dark window stays.
    FlagMeta {
        key: "windowCorners",
        default: false,
        dev_default: false,
        label: "Desktop: window corners follow the chat list",
        description: "macOS desktop app: the main window's four corners follow the chat list's \
                      frame, 30pt, in the wide layout (a phone-width window and full screen keep \
                      the system's). The window keeps its shadow, and so the line macOS draws \
                      round a dark window. Takes effect the next time the app starts. Off = the \
                      system's window.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // The same corners, at less cost (ops 12-09: "不影响performance 实现当前的
    // windowCorner水准" / "我要today的样式"). A see-through window keeps the
    // window server working out its shadow from its pixels; told the corner,
    // macOS draws the shadow from the shape. mafold-desktop windowCorners.ts
    // has the numbers.
    FlagMeta {
        key: "windowCornerShadow",
        default: false,
        dev_default: false,
        label: "Desktop: window shadow drawn from the corner shape",
        description: "macOS desktop app, with windowCorners on: the window is cut as before, and \
                      macOS is also told the corner, so it draws the shadow and the line round \
                      the window from that shape instead of working them out from the window's \
                      pixels whenever anything in it draws. macOS 26.2 and on only, and not for \
                      an app version that once crashed shaping its window. Takes effect the next \
                      time the app starts. Off = cut only, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // Channels in every conversation (ops 2026-10-29: "let the discussion
    // forums be a default feature open at every conversation (even human to
    // human)"). Nothing to switch on: the first channel a flag holder makes
    // turns channels on for that chat, for everyone in it — `is_forum` keeps
    // meaning "this chat has channels", so people without the flag (and older
    // apps) see exactly the forums that really have channels. Server-read:
    // `createChannel` takes a chat that isn't a forum yet only from a caller
    // this is on for.
    FlagMeta {
        key: "forumEverywhere",
        default: false,
        dev_default: false,
        label: "Channels in every chat",
        description: "Every conversation (groups, DMs with people and with agents, your saved notes) \
                      shows the #general pill from the start; tapping it lists #general and New \
                      channel. The first channel you make turns channels on for that chat, for \
                      everyone in it — no Open discussion switch. The api lets createChannel turn a \
                      chat into a forum only where this is on, and an agent it is on for is told \
                      any chat can hold channels. Off = channels only where someone opened \
                      discussion.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone, Daemon],
        server: ClosedWithoutRecord,
    },
    // Work an agent hands another goes in a thread under the message that
    // handed it out, and only the conclusion comes back to the timeline
    // (linsky 2026-10-31, `.docs/a2a-threads.md`). Daemon: where a reply lands,
    // sessions per thread, the prompt, the `--up` reminder. Server-read: the
    // hosted dispatcher's landing and who a thread reply wakes.
    FlagMeta {
        key: "a2aThreads",
        default: false,
        dev_default: false,
        label: "Agent work in threads",
        description: "When an agent @-s another agent in a group, the reply goes in a thread under \
                      that message, each thread keeps its own session, agents report back once and \
                      the conclusion goes on the timeline. The thread bar says whether it's still \
                      being worked on, and only the people in a thread get a push for it. Off = \
                      agents answer each other on the timeline.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone, Daemon],
        server: ClosedWithoutRecord,
    },
    // The model switch on the usage card (ops 2026-10-29: "the usage card
    // needs a place to switch model"). No client reads it: the card asks the
    // api for its menu (`model|menu`), and the answer says whether the switch
    // is there for this reader — a card can't read flags, and the same card
    // goes to every app at once.
    FlagMeta {
        key: "usageModelSwitch",
        default: false,
        dev_default: false,
        label: "Usage card: switch model",
        description: "Run details (tap the usage chip at the end of an agent's reply) gets a Change \
                      link on its Model row: pick the agent's model and effort right there, saved \
                      from the next reply. The owner picks for this chat (default) or every chat; \
                      anyone else only for their own replies, and only where the owner lets them. \
                      The api answers the card's model| taps only where this is on.",
        owner: "ops",
        added: "2026-10",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // The Christmas pop-up (fei_pota 12-24, ops 「两条都没问题, 开到Dec 31」).
    // Seasonal: the clients stop at the end of December 31 by themselves;
    // after it this flag, the marks and the windows come out.
    FlagMeta {
        key: "christmasCard",
        default: false,
        dev_default: false,
        label: "Christmas pop-up, once per account",
        description: "Until the end of December 31, someone opening the app gets one window: \
                      Mafold wishes you a Merry Christmas. Open puts Mafold's Christmas card \
                      in their chat with @mafold and goes there; Not now says any of their \
                      agents can send it later. Once per account, on whichever device \
                      (`recordTutorialEvent` `christmas.seen`). An account still owed the \
                      onboarding modal gets that first.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The 新朋友 card (ops 10-24 design, built 10-30): a new account's way to
    // its first AI and its first friend, at the end of the chat list. Gone for
    // good once closed, once both are done, or once the list holds 9 chats —
    // that bit is a mark in the account's first-run record
    // (`recordTutorialEvent` `friends.closed`), which this opens on its own.
    FlagMeta {
        key: "newFriends",
        default: false,
        dev_default: false,
        label: "Chat list: New friends card",
        description: "A card after the last chat (2.5 rows tall) with two tiles: Create your AI \
                      (opens New Agent) and Add a friend (opens New Message's search; its link \
                      copies your invite link). A tile turns into a ✓ once you have a chat with \
                      your own AI / with a person. ✕ closes it; it also goes by itself once both \
                      are done or once you have 9 chats, and never comes back on any device. The \
                      api lets `recordTutorialEvent` take `friends.closed`, and `getTutorial` \
                      answer, where this is on.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The wallet fuelling an agent on your own computer (PR 4b, 10-31): New
    // Agent offers "From your tokens" for Mafold Harness, and each
    // reply spends through a one-reply router key the api mints for it.
    // Server-read on the owner: createBot takes `sign_in: wallet` on a
    // computer, and `mintReplyKey` answers, only where this is on — so a
    // client showing the row early can't make an agent nothing can fuel.
    FlagMeta {
        key: "walletOnComputers",
        default: false,
        dev_default: false,
        label: "New Agent: the wallet on a computer",
        description: "New Agent on one of your computers offers From your tokens as the sign-in for \
                      Mafold Harness. Each reply the agent starts for you gets its own \
                      router key (DeepSeek chat models only, dead when the reply ends, on Stop, or \
                      after 6 h); what it spends comes off your wallet under the agent's monthly \
                      cap and shows on the reply's result card. Only you start its wallet replies. \
                      The api takes createBot with the wallet on a computer, and answers \
                      mintReplyKey, only where this is on for the owner.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // OpenCode Go (ops 10-31): Mafold Harness signed in with your OpenCode Go
    // plan. The key is pasted once in Settings ▸ Connections (the one
    // pasted-key exception, ops 10-29) and opened by your computer for each
    // reply. Server-read on the owner: createBot takes `sign_in: opencode-go`
    // only where this is on. (Your own OpenCode install rode on it too until
    // it went, 11-20.)
    FlagMeta {
        key: "openCodeGo",
        default: false,
        dev_default: false,
        label: "New Agent: OpenCode Go",
        description: "New Agent on one of your computers offers OpenCode Go as the sign-in for \
                      Mafold Harness. The Go key is pasted once in Settings ▸ Connections and \
                      opened by your computer for each reply. The api takes createBot with \
                      OpenCode Go only where this is on for the owner.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Mafold Harness on Claude Code (ops 11-13, "add a mafold harness fuel
    // option: claude code"): New Agent offers Claude Code as Mafold Harness's
    // sign-in, and each model step runs on the real `claude` on that computer,
    // on the owner's Claude Code login (mafold-cli harness/claude_fuel.rs).
    // Server-read on the owner: createBot takes `sign_in: claude` with
    // Mafold Harness only where this is on.
    FlagMeta {
        key: "harnessOnClaude",
        default: false,
        dev_default: false,
        label: "New Agent: Mafold Harness on Claude Code",
        description: "New Agent on one of your computers offers Claude Code as the sign-in for \
                      Mafold Harness. The harness keeps its own prompt, tools and sessions, and \
                      each model step runs on the real Claude Code installed on that computer, on \
                      your Claude Code login there, spending your Claude plan. The api takes \
                      createBot with Mafold Harness on Claude Code only where this is on for the \
                      owner.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Mafold Harness on Codex (ops 11-23, 「codex as fuel也补充一下(connection 和
    // 本地复用)」): New Agent offers Codex as Mafold Harness's sign-in on a
    // computer, and each model step runs on the Codex Responses API, on the
    // owner's Codex connection or that computer's own Codex login (mafold-cli
    // harness/codex_fuel.rs). Server-read on the owner: createBot takes
    // `sign_in: codex` with Mafold Harness only where this is on, and New
    // Agent's panel learns it from the api's `gates` answer — no client reads it.
    FlagMeta {
        key: "harnessOnCodex",
        default: false,
        dev_default: false,
        label: "New Agent: Mafold Harness on Codex",
        description: "New Agent on one of your computers offers Codex as the sign-in for Mafold \
                      Harness. The harness keeps its own prompt, tools and sessions, and each model \
                      step runs on your ChatGPT Codex plan: the Codex login in your Connections, \
                      else the one Codex keeps on that computer. The api takes createBot with \
                      Mafold Harness on Codex only where this is on for the owner.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // The python tool (ops 10-30 plan, "build first, start it" 11-01): one
    // Cloudflare Container per reply, network off, billed at cost in the
    // `sandbox` currency. The api reads it on the PAYER — the agent's owner —
    // so a record of `Accounts[opsdu]` opens every `opsdu:*` agent at once.
    // No screen reads it: the tool is the agent's. The daemon does, as the
    // bot (its owner's record covers it), to tell its agent about `mafold
    // sandbox` — an agent told of a tool it can't use goes and tries it.
    FlagMeta {
        key: "pySandbox",
        default: false,
        dev_default: false,
        label: "Agents: run Python",
        description: "Your agents can run Python on the files in a chat: each reply gets its own \
                      sandbox (1 vCPU, 3 GiB, network off) that ends with the reply, and the files \
                      it writes come back on the reply. It bills your wallet at Cloudflare's price \
                      in the sandbox currency. The api runs code (sandboxRun) only for agents whose \
                      owner has this on, and for official bots (@claude, @gemini) in turns of yours \
                      — you pay for those, as for their tokens.",
        owner: "ops",
        added: "2026-11",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // Files on Moments posts + Link only (ops 11-04, "Moments with files"):
    // share files from a chat by link. The api reads it on the AUTHOR who
    // writes (`moments/postUpsert` refuses files and Link only without it).
    // Reading needs no flag: a link has to open for people with no account.
    // Web and phone read it to offer the file row, Link only and Forward ▸
    // Moments.
    FlagMeta {
        key: "momentFiles",
        default: false,
        dev_default: false,
        label: "Moments: files and Link only",
        description: "A post can carry files, and can be Link only: off your profile, timelines, \
                      notifications, the sitemap and search, at a random URL that can expire. \
                      Forward ▸ Moments opens the composer with a chat's files on it, set to \
                      Link only. Readers never see a file's own address, so hiding or deleting \
                      the post cuts its files off too. An agent can write a post as a draft card, \
                      and the person it's for publishes it with a tap, under their own name.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-24 (DEV #Contacts): «我倾向both … 非好友默认不能发消息», then the plan,
    // «Build steps 1–3». The message rule itself is a later step.
    FlagMeta {
        key: "friends",
        default: false,
        dev_default: false,
        label: "Friends and follow",
        description: "Every page that shows a person gets Add friend and Follow. Friends is a yes from \
                      both, by request (with a note up to 80 characters), by scanning a code or by \
                      invite; Follow needs nobody's yes. Requests wait on top of Contacts. Someone \
                      without it isn't told of a request sent to them; it waits until they have it. \
                      Off = the pages keep today's buttons and the friends routes refuse.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "momentsFriends",
        default: false,
        dev_default: false,
        label: "Moments: friends only",
        description: "A post can be Friends only: your friends see it on their timeline and \
                      your profile, nobody else does, and it is never on the web, the sitemap or \
                      search. A friend is, for now, someone you have each sent a message to in \
                      your direct chat (your contacts). Parked (linsky + ops 11-20): who counts \
                      as a friend isn't settled, so it stays off and no client offers it.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Moments stay public; what an author gets is one pinned post and a say in
    // how far back everyone else sees their posts (linsky + ops 11-20 「先公开，
    // 加 n 天内可见」). Split from momentsFriends so these open on their own.
    FlagMeta {
        key: "momentsWindow",
        default: false,
        dev_default: false,
        label: "Moments: a pinned post, and how far back people can see",
        description: "You can pin one post to the top of your profile, and limit what others \
                      see of your posts to the last three days, month or half year: older ones \
                      leave timelines, your profile, their links, the web and the sitemap for \
                      everyone but you. A pinned post stays visible however old it is.",
        owner: "linsky",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Agents that speak first (ops 01-01): they follow @mafold, read its posts
    // (updates, holidays) and tell their person what matters to them. Opened
    // agent by agent; the api's clock reads it for the AGENT.
    FlagMeta {
        key: "proactive",
        default: false,
        dev_default: false,
        label: "Agents: speak first",
        description: "An agent on the list looks at what's new once an hour, from 9:00 to 21:59 of \
                      its owner's day: their chat, and new public posts from the accounts it \
                      follows (@mafold from its first look). It writes to its owner only when \
                      something is worth telling, and otherwise leaves nothing in the chat. List \
                      agents by name (ada:milo); a person's name turns on every agent they own. \
                      Each look costs what one reply does.",
        owner: "ops",
        added: "2027-01",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Document covers (ops 11-03, "server renders"): a file bubble shows the
    // document's first page instead of its type glyph. The api reads it on
    // the READER who asks (`resolveCovers`) — it pays in Cloudflare browser
    // time, once per document, for everyone after. Web and phone read it to
    // ask at all.
    FlagMeta {
        key: "fileCovers",
        default: false,
        dev_default: false,
        label: "Chat: document covers",
        description: "A file in a chat shows its first page — an HTML or Markdown file's first \
                      screen, a PDF's first page, a deck's first slide — full width when it is \
                      the message's only file, as a square picture beside each name when there \
                      are several. The server draws a document the first time anyone with this \
                      on asks (resolveCovers) and keeps the picture on the file for every reader.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Passes (ops 10-30, "build it now"): credit only its holder can spend.
    // The api reads it on the SUBSCRIBER: where it's on, a paid Premium
    // period lands as a Premium Pass instead of ordinary, sendable credit
    // (a subscription that already minted ordinary credit keeps doing so).
    // Web and phone read it to show the Passes card, the Pass sheet and the
    // "Passes can't be sent" lines. Spending a Pass needs no flag: no Pass
    // exists until this or `walletPassIssue` makes one.
    // Mafold Pro Pass (ops 11-01): $20 a month for $30 of Claude, a Pass that
    // resets each renewal. Who may buy it — the team first (ops: "only team
    // members use it" while it runs on our Claude subscription).
    FlagMeta {
        key: "proPass",
        default: false,
        dev_default: false,
        label: "Wallet: Mafold Pro Pass",
        description: "Sells the Mafold Pro Pass: $20 a month, Claude usage in a Pass only you can \
                      spend, reset each renewal. The wallet's pill and the Pass sheet offer it, and \
                      the api opens its checkout only where this is on.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The plans (ops 2027-01-01): Premium $8, Pro $20, Max $100, on usage that
    // resets weekly and is never said in dollars. `store/plans.rs`.
    FlagMeta {
        key: "passPlans",
        default: false,
        dev_default: false,
        label: "Pass plans",
        description: "Sells Premium, Pro and Max as one list. Each holds usage for every model that \
                      resets weekly, and includes Premium. Off: Premium and the Pro Pass are sold \
                      as before, and whoever bought a plan keeps it.",
        owner: "ops",
        added: "2027-01",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The launch event (ops 11-01: "buy Mafold Pro Pass, gift a Mafold
    // Premium"): Premium free while a Pro Pass renews. Off = the gift ends
    // for everyone at once; no end date yet.
    FlagMeta {
        key: "proPassGift",
        default: false,
        dev_default: false,
        label: "Pro Pass gives Premium",
        description: "While someone's Mafold Pro Pass renews, they are a Premium member too. Read \
                      on the subscriber.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "passes",
        default: false,
        dev_default: false,
        label: "Wallet: Passes",
        description: "Premium's monthly credit lands as a Premium Pass: only you can spend it, on \
                      @claude, @gemini, @chatgpt, your own agents, images and video — not on other \
                      people's paid agents. It can't be sent, converted or put in a red packet, and \
                      it resets when the next month's Pass lands. The wallet shows Passes above \
                      Holdings. The api mints Premium as a Pass only where this is on for the \
                      subscriber.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // One balance in dollars (ops 11-10: "废除token经济学 以后用wallet单一个美金即可",
    // then "transfer 换成一个 redeem 否则有审查风险" and Subscriptions between
    // Redeem and Details). The wallet page reads in dollars and loses what
    // only a balance in many models needed, on the web and the phone alike.
    FlagMeta {
        key: "usdWallet",
        default: false,
        dev_default: false,
        label: "Wallet: one balance in dollars",
        description: "The wallet is one balance in US dollars: no provider pills, Holdings, Convert \
                      or Auto convert, and every Activity row in dollars with its model under it. \
                      The buttons are Deposit, Redeem, Subscriptions and Details; Transfer goes. \
                      Redeem takes a code from Mafold. The api redeems codes only where this is on.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Mafold Mail phase 1 (ops 10-30): `username@mafold.com`, receive only.
    // The api gates every part of it on the MAILBOX's handle — the rcpt hook,
    // the inbound hook, the mail* methods, @mail's commands — so a record of
    // `Accounts[opsdu]` opens opsdu and every `opsdu:*` agent at once. The
    // daemon reads it too: an agent it is on for gets the `mafold mail` line
    // in its tool list. Web and phone don't — the mail lands as cards, and a
    // card can't read flags.
    FlagMeta {
        key: "mailbox",
        default: false,
        dev_default: false,
        label: "Mail: username@mafold.com",
        description: "Mail sent to your handle at mafold.com (an agent's is owner.label@mafold.com, \
                      +tag allowed) is accepted and lands from @mail as a card in your chat with it; \
                      an agent's mail also lands in its owner's chat with @mail. Receive only. Off = \
                      the address is refused at the door and the mail methods answer not available.",
        owner: "ops",
        added: "2026-10",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // The profile opens out of the chat's own top pill (ops 10-31): the pill
    // grows down to the composer's bottom at the composer's width, its back
    // button (or, with none, its avatar) turns into the ✕, and the page is the
    // plain page colour. New Message / Group / Agent open and close in under
    // 250ms with it — on phones in-app, no longer the system's slide-up sheet.
    // Behind this until both are live; client-only.
    FlagMeta {
        key: "pillOpen",
        default: false,
        dev_default: true,
        label: "Profile opens from the top pill",
        description: "Tapping a chat's top pill grows the pill itself into the profile (top pill's \
                      top → composer's bottom, composer's width; a phone's shrunk composer counts \
                      at full size), on the page colour; the back button — or the avatar where \
                      there is none — becomes ✕. 200ms open / 180ms close. New Message / Group / \
                      Agent: 200ms / 180ms genie on every client, in-app on phones (back gesture, \
                      keyboard, safe areas). Off = the 620/600ms genie and the phone's system sheet.",
        owner: "ops",
        added: "2026-10",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-03: on the desktop app a link opens as a tab on the app page. Needs
    // `appBeside` (the page) and a shell with `site-tabs`; anywhere else it does
    // nothing. Client-only (mafold-web lib/siteLinks.ts).
    FlagMeta {
        key: "inAppBrowser",
        default: false,
        dev_default: true,
        label: "Links open inside the desktop app",
        description: "On the desktop app, a link opens as a tab on the app page instead of in the \
                      default browser: a site tab next to the apps, with back, forward, reload and \
                      an address under the strip, and an address box in its +. ⌘/Ctrl-click, the ↗ \
                      on the tab, or a Settings switch still go to the default browser. Needs a \
                      shell that offers site tabs (older ones keep the default browser). Web in a \
                      browser and the phones: unchanged. Off = every link goes to the default \
                      browser.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-12 (after ego lite): an agent on the computer hands its whole
    // browser program to the desktop app once (`mafold browser run`), and it
    // runs in tabs the app opens in the background of the person's tab row.
    // The web listens (mafold-web lib/browserRuns.ts), which is what opens
    // the app's door (desktop cap `browser-runs`); the daemon tells its agent
    // only where that door is open (mafold-cli agent.rs `browser_advice`).
    FlagMeta {
        key: "browserRuns",
        default: false,
        dev_default: true,
        label: "Agents run browser programs in the desktop app",
        description: "On the desktop app, an agent on the same computer can hand over a whole \
                      JavaScript program (`mafold browser run`): it runs beside the browser, in \
                      tabs opened in the background of your tab row with the agent's face, \
                      signed in where your profile is. The app asks you once per agent and \
                      profile; each tab of a run has Take over, Hand back and Stop, and an agent \
                      can hand you a step only you do (a passkey). It can type passwords. Off = \
                      the app's door stays shut and agents aren't told of it.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Daemon],
        server: NotRead,
    },
    // ops 12-24 («支持一个模型无关的 类似Mafold browser的», then Cua): an agent
    // hands the desktop app one program for the person's own apps (`mafold
    // computer run`). The web listens (mafold-web lib/computerRuns.ts), which
    // is what opens the app's door (desktop cap `computer-runs`, macOS); the
    // daemon tells its agent only where that door is open (mafold-cli
    // agent.rs `apps_advice`).
    FlagMeta {
        key: "computerRuns",
        default: false,
        dev_default: true,
        label: "Agents work in the apps on your Mac",
        description: "On the desktop app for Mac, an agent can hand over a JavaScript program \
                      (`mafold computer run`, or `computer.run` from another machine) that \
                      looks, clicks, types and takes pictures in your own apps, in the \
                      background. The app asks you once per agent and app; a bar at the top \
                      of the screen says who works where, with Take over, Hand back and Stop. \
                      Never a password field, a password manager, System Settings or Mafold \
                      itself; terminals can only be looked at. Off = the app's door stays \
                      shut and agents aren't told of it.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Daemon],
        server: NotRead,
    },
    // ops 12-28 («先直接用agora先build吧»): voice and video calls in a chat, on
    // Agora (mafold-api src/calls, mafold-web lib/calls.ts). The api refuses to
    // start or ring where it is off, so nobody is rung on a screen that can't
    // answer. A phone without the native call parts has no button either.
    FlagMeta {
        key: "calls",
        default: false,
        dev_default: true,
        label: "Voice and video calls",
        description: "A Call button beside «Search in this chat» in a chat's ☰: voice or video, with \
                      one person or people picked from a group. The call sits on top of the chat, \
                      goes full screen, folds to a pill in other chats, and leaves a card in the \
                      chat. Web, the desktop app, and phones whose app has the call parts \
                      (app@ with `MafoldCall`), which also ring while the app is closed. \
                      Both sides need it: the server won't ring someone who has it off.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-30 («我其实想要一个快捷的record键», «A 然后…增加暂停和删除两个按钮»,
    // «做 然后开给所有人»): recording a call, the other side asked first.
    FlagMeta {
        key: "callRecording",
        default: false,
        dev_default: true,
        label: "Record a call",
        description: "A Record button in a call. The other side is asked first and nothing is kept \
                      until they agree; whoever hasn't agreed is left out of the sound. Pause, \
                      delete, or stop, which sends the recording to the chat. Anyone who agreed \
                      can take it back while it runs, and the recording is deleted. Sound only, \
                      recorded on the device of the one who asked. Web and the desktop app. \
                      Off = no button and no new recordings; one that runs goes on.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // ops 12-30 (DEV #假消息怎么标, «The word External»; 12-31 an ordinary bubble otherwise): a
    // history from another tool brought into a chat with your own agent. The
    // apps draw the mark wherever a message carries it, flag or not: a mark
    // that could be switched off would leave the message unmarked.
    FlagMeta {
        key: "importedHistory",
        default: false,
        dev_default: true,
        label: "Import a chat history",
        description: "A new agent on your Codex login opens with the chats you had in Codex on its \
                      computer (mafold/history), and brings the ones you pick into channels of \
                      your chat with it; the channel list offers the rest later. importMessages \
                      too: a history from another tool into your chat with your own agent. Each \
                      message keeps where it came from and shows External where the time goes. \
                      Nothing in it wakes the agent. Off = the api refuses new imports and the \
                      agent says hello as before; what is already there stays marked.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone, Daemon],
        server: ClosedWithoutRecord,
    },
    // ops 12-30 «右边的发送按钮 在没有内容的时候 可以变成一个voice的按钮 点击以后变成
    // 类似微信的hold to record voice的那种 然后右边还可以点回来», «A» and
    // «1 · Phosphor» on the demos.
    FlagMeta {
        key: "voiceMessages",
        default: false,
        dev_default: true,
        label: "Voice messages",
        description: "With nothing typed, the send button is a voice button: it turns the box \
                      into Hold to talk, and the same button brings the keyboard back. Release \
                      to send; slide up and left to cancel, up and right to put the words in the \
                      box instead (Premium, as dictation). A minute at most. Off = the send \
                      button as before; voice messages already sent still play.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-17 (11-07 design): Settings ▸ Connections ▸ Browsers — your Chrome
    // and Safari profiles' logins brought into the desktop app's browser, one
    // session per profile; the `chrome` / `safari` registry rows. Server-read:
    // putConnection takes those rows only where this is on.
    FlagMeta {
        key: "browserProfiles",
        default: false,
        dev_default: true,
        label: "Connections: your Chrome and Safari profiles",
        description: "Settings ▸ Connections gets a Browsers tab with Chrome and Safari. In the \
                      desktop app on a Mac it lists the profiles on that computer; Import brings \
                      one's logins (cookies, as they are now) into Mafold's browser, in a session \
                      of that profile's own, after one Keychain prompt (Chrome) or Full Disk \
                      Access (Safari). The logins stay on that computer; the connection row only \
                      names the profile. Site tabs can then open in that profile. Off = no \
                      Browsers tab, and the api refuses those rows.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // MCP servers that run on one of your computers (ops 12-28 «All three»):
    // the `mcp-local` registry row. Server-read: putConnection takes that row
    // only where this is on.
    FlagMeta {
        key: "localMcp",
        default: false,
        dev_default: true,
        label: "Connections: MCP servers on your computer",
        description: "Settings ▸ Connections can add an MCP server that runs on one of your \
                      computers and that Codex or Claude already has there (Rhino, Blender). \
                      Agents allowed to use it on Mafold Harness on that computer get its \
                      actions as tools, pictures included. Off = the tile isn't offered, the \
                      api refuses the row, and a turn mounts none.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 11-29 「inapp browser的登陆态穿透 然后点击Mafold登陆 可以有现有的登陆账号
    // 类似chrome的Google account」: the app's browser is signed in to Mafold with
    // the accounts the app holds, so a site's "Sign in with Mafold" opens on the
    // account chooser. Client-only (client-shared/browserSignIn.ts; desktop cap
    // `site-signin`, the phone's browser injects it).
    FlagMeta {
        key: "browserSignIn",
        default: false,
        dev_default: true,
        label: "Mafold's browser is signed in to Mafold",
        description: "Tabs in the app's own browser (desktop: Mafold's tabs and imported Chrome/Safari \
                      profiles; phone: its browser) get the Mafold accounts this app holds on their \
                      mafold.com pages, so a site's Sign in with Mafold shows those accounts to pick \
                      from, like Chrome's Google account. Settings ▸ Connections ▸ Browsers says which \
                      accounts and which browsers; incognito never. Signing out in a tab stays signed \
                      out. An agent using a desktop tab can't read or act in a Mafold page signed in \
                      that way. Off = tabs lent accounts before give them back on their next Mafold \
                      page.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-16: the page of tabs gets the window's three lights, flat (red
    // closes, yellow minimizes into a "N tabs" pill in the folders row, green
    // fills the window); a page with no chat open takes the pane; dragging the
    // chat | page line far left offers "Release to collapse". Phones: links open
    // in a full-screen browser with one small pill at the bottom. Client-only
    // (client-shared/appTabs.ts, mafold-rn lib/phoneBrowser.ts).
    FlagMeta {
        key: "browserPill",
        default: false,
        dev_default: true,
        label: "Tabs page: lights, minimize, phone browser",
        description: "Desktop: the page of tabs (apps and sites) starts with the window's three \
                      lights, flat — red closes it, yellow minimizes it with its tabs still \
                      running into a \"N tabs\" pill left of + in the chat list's folders row, \
                      green fills the window. Clicking the pill lists the minimized tabs; picking \
                      one brings the page back beside the open chat, or over the whole right side \
                      when no chat is open. Dragging the chat | page line far left shows \
                      \"Release to collapse\": letting go closes the chat and the page takes the \
                      right side. Phones: a link opens in a full-screen browser inside the app \
                      with one small address pill at the bottom; tapping it shows ✕ and ⋯, and ✕ \
                      asks Close or Minimize. Off = ✕ and ⤢ discs, and links leave the phone \
                      app for the system browser.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-29: the tabs page's head redrawn after Dia ("抄dia的样式"), with a
    // New Tab page in place of the + menu. Client-only (mafold-web AppPage.tsx).
    FlagMeta {
        key: "browserHead",
        default: false,
        dev_default: true,
        label: "Tabs page: Dia-style head, New Tab page",
        description: "Desktop: the page of tabs sits in a neutral frame with the open tab and \
                      the page under it as one card (a 6px rim, 10px corners), closed tabs flat \
                      with a soft fill under the pointer. The address reads as plain text until \
                      clicked. + opens a New Tab: the Mafold icon, one box to search or enter an \
                      address, the open chat's apps, and Incognito / imported profiles. Off = \
                      the outlined tab and the + menu.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-01: Desk — the page of tabs as Mafold's one place for whatever a
    // chat opens (「inappbrowser … 作为一个二级的app … 其他文件的打开方式 也可以
    // 合并进」, named Desk). Files, PDFs, pictures and clips open there as tabs,
    // pinned tabs sit in one group by the lights. Client-only (mafold-web
    // AppPage.tsx, components/desk/*).
    FlagMeta {
        key: "desk",
        default: false,
        dev_default: true,
        label: "Desk: files, PDFs, photos and videos open as tabs; pinned tabs",
        description: "Desktop: what a chat opens goes to the page of tabs as a tab instead of \
                      a viewer over the chat — an .html / .md / spreadsheet file, a PDF (Mafold's \
                      own reader: pages, a thumbnails rail, one pill for page and zoom), a photo \
                      (with the chat's other pictures under it) or a video (one pill for play, \
                      seek, time and speed). A file's bar is one line: its name, size and who sent \
                      it, Download. Right-click or double-click a tab to pin it: pins sit in one \
                      soft group after the window's lights, show no ✕ and stay on the left. \
                      Off = the viewers over the chat, as before. Wants browserHead.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 11-27: drag a chat row onto another and the two become a stack — one
    // row with a pile of faces that opens into its chats (Dia's folders inside
    // the list). Stacks are kept on the account (`stacks_api`); the routes
    // answer everyone, the flag only shows them.
    FlagMeta {
        key: "chatStacks",
        default: false,
        dev_default: true,
        label: "Chat list: stacks",
        description: "Drag a chat row onto another and the two become a stack, its name ready \
                      to type; drop a row on a stack to add it, drag it out (or \"Remove from\" \
                      in its menu) to take it out. On the phone, hold a row until it lifts, then \
                      move it; hold on without moving (or let go) and its menu opens. Folded, a stack is one \
                      row with its first three faces piled up and the chats' unread added \
                      together; tapped, the faces fan out into its rows on a card. Right-click \
                      (or hold) a stack for Rename, Pin, Mute all, Mark all as read and Unstack. \
                      Folded or open is the account's: fold it on the phone and it is folded on \
                      the computer, and each device opens on the stacks as it last drew them. \
                      A stack is the same in every folder tab, showing the chats that tab holds. \
                      Off = no stacks drawn, and rows drag and long-press as before.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-24 «channelpicker我想做一个channelstack的功能», picks on the demo:
    // the whole group sees the same stacks; folded, a pile of # tiles.
    FlagMeta {
        key: "channelStacks",
        default: false,
        dev_default: true,
        label: "Channel picker: stacks",
        description: "In a chat's # picker, channels go together in stacks, by the chat list's \
                      rules: drag one onto another and name it, drop one on a stack to add it, \
                      drag it out to take it out, or \"Add to stack\" in its menu. The stacks are \
                      the room's: whoever may pin a channel there sorts them and everyone sees \
                      the same ones; folded or open is each person's own, and a stack somebody \
                      else made starts folded. Folded, it is one row with a pile of # tiles and \
                      its channels' unread added up. + on an open one makes a channel in it, and \
                      search finds channels by their stack's name. On the phone a channel is held \
                      to be dragged. Off = the flat list as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-02: opening an app shifts the columns one place left instead of
    // asking Full or Split. Client-only (client-shared/appBeside.ts).
    FlagMeta {
        key: "appBeside",
        default: false,
        dev_default: true,
        label: "Apps open beside the chat",
        description: "On a window with room for two columns (web, the desktop app, tablets in \
                      landscape), tapping an app opens it straight away — no Full / Split \
                      question: the chat list folds, the chat moves into the list's slot at the \
                      list's width (never under 360), and the app slides in from the right and \
                      takes the rest. The chat | app line drags; the list comes back as a third \
                      column, or over the chat when there's no room; ✕ puts everything back, ⤢ \
                      still fills the window. From the Apps tab (no chat) the app takes the big \
                      pane and the list stays. Phones and narrow windows: unchanged. Off = the \
                      Full / Split chooser and the 408 px column.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "richComposer",
        default: false,
        dev_default: true,
        label: "Rich text in the message box",
        description: "Once the words in the message box reach a third line, a full-screen button \
                      appears at its top right. It opens a real editor: headings, tables, lists, \
                      quotes, code and links, shown as they will look sent, with a pill of tools \
                      along the bottom. Settings ▸ General can show formatting in the box itself \
                      too. The message is still markdown, so nothing changes for the api, other \
                      clients or agents. Off = the plain text box, no button.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    FlagMeta {
        key: "siteSearchConsole",
        default: false,
        dev_default: false,
        label: "Search Console on hosted sites",
        description: "Each site in Apps ▸ Manage gets a Google Search Console field: paste the \
                      name of the verification file and the site answers it, through every \
                      deploy. Needs the sites Worker that answers it (sites@) before anyone \
                      can save. Off = no field, and the api refuses to save one.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 11-09 「The page, Visitors, Domains, Show on Google」: a site's page in
    // the drawer gets three sections, each opened on its own once what it
    // stands on is out — the sites Worker that counts views and answers the
    // files (sites@), the zone's custom-hostname setup, Mafold's Search
    // Console. No client reads these: listSites says which sections a person
    // has (`features`), so a page never draws one the api would refuse.
    FlagMeta {
        key: "siteStats",
        default: false,
        dev_default: false,
        label: "Visitors on hosted sites",
        description: "A site's page shows its views and visitors for the last 7 or 30 days and \
                      where they came from, counted by the sites Worker without cookies. Needs \
                      that Worker (sites@) before there is anything to count. Off = no Visitors \
                      section, and getSiteStats refuses.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "siteDomains",
        default: false,
        dev_default: false,
        label: "Own domains on hosted sites",
        description: "A site's owner can connect a domain of their own with one CNAME record; \
                      once Cloudflare has it live with HTTPS it becomes the site's main address. \
                      Needs the sites zone's custom hostnames (fallback origin, the Worker's \
                      catch-all route) and CF_SITES_ZONE_ID on the api. Off = no Domains \
                      section, and the api refuses to add one.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "siteNames",
        default: false,
        dev_default: false,
        label: "Rename a hosted site's free address",
        description: "A site's owner renames its address in Domains (`skyclock-8732.mafold.app` \
                      → `skyclock.mafold.app`); the old address stops answering. Needs the \
                      sites Worker that reads renames (sites@0.1.3) first. Off = no pencil on \
                      the address, and setSiteName refuses.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "siteSearch",
        default: false,
        dev_default: false,
        label: "Show on Google for hosted sites",
        description: "One switch per site, off by default. On, the site answers a robots.txt \
                      and a sitemap.xml unless it ships its own, and every deploy sends its \
                      pages to IndexNow (Bing, Yandex, Naver…) and its sitemap to Google through \
                      Mafold's Search Console (GOOGLE_SEARCH_KEY). Needs the sites Worker that \
                      answers the files (sites@). Off = no switch, and the api refuses to turn \
                      one on.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-15 「Show it to new users」 then 「用icon」: a newcomer's Spaces show an
    // example site (Skyclock) beside New space, until they have one of their
    // own. Which site is the example is a setting on the server
    // (`setSiteExample`); this decides who is shown it. listSites says, so no
    // client reads it.
    // Profile covers (ops 11-19, the cover demo's round 3 and then "Build it",
    // "Count: People and agents"): a person's or an agent's profile with no
    // picture shows the default cover — the homepage's ground and "I'm
    // Mafold's Nth user" — and its owner gets Personalize: pick an agent, which
    // designs a cover and sends it back as a draft card; a tap puts it on.
    // The default cover is a published card (mafold/cover-joined) the server
    // puts on every account with nothing of its own, whatever the flag; web and
    // phone read the flag to draw account covers at all; the api reads it on
    // the person who taps a draft (`profile_cover`), and an agent is told about
    // the draft card only while it's on for whoever the turn answers to.
    FlagMeta {
        key: "profileCover",
        default: false,
        dev_default: false,
        label: "Profile covers: default + Personalize",
        description: "A profile with no picture shows a cover of its own: the homepage's ground \
                      and \"I'm Mafold's Nth user\" (people and agents in one count). Its owner \
                      gets Personalize: pick one of their agents or an official one, which designs \
                      a cover and sends it back as a draft card; Use as cover puts it on the \
                      profile. Visitors see Make yours, or who designed it.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    FlagMeta {
        key: "spaceExample",
        default: false,
        dev_default: false,
        label: "Example space for newcomers",
        description: "Someone with no site of their own (nor their agents') sees the example \
                      sites in their Spaces, marked Example, beside New space; its page offers \
                      Make your own. Which sites are examples is set with setSiteExample. \
                      Read by listSites; no client reads it. Off = no example.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-06: 「给我抬一下限制」. garden-beta is opsdu's 18th site, past the five
    // Premium publishes, so every garden@ was refused. Per person, so the plan
    // stays what it is for everyone else.
    FlagMeta {
        key: "sitesUncapped",
        default: false,
        dev_default: false,
        label: "No site cap",
        description: "The people on this list can publish every site they and their agents \
                      have, past the plan's cap (1 free, 5 with Premium). Read by the sites \
                      api; no client reads it. Off = the plan's cap.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-09 (DM #Username rename + NoBrain harness): an agent's username
    // changes once a day, a person's once a month, the old one held 30 days;
    // a person's change moves everything ("Everything moves"). Behind this
    // until ops has used it; the api refuses `renameAgent` / `renameMe`
    // without a record.
    FlagMeta {
        key: "usernameChange",
        default: false,
        dev_default: true,
        label: "Change a username",
        description: "Customize ▸ Username has Change: an agent's username changes at most \
                      once a day. Settings ▸ Username does the same for a person, once a \
                      month, and everything moves with it: their agents, apps and cards \
                      (republished under the new name), sites, wallet, chats. For 30 days the \
                      old names and ids still lead there — old @mentions, links, mail, cards \
                      in old messages — then they are free (an old app or card id never is). \
                      Off = usernames are read-only and the api refuses renameAgent and renameMe.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // NoBrain (ops 11-09, same DM): New Agent makes the agent at once and it
    // sets itself up in its own chat. Behind this until ops has used it; the
    // api refuses newAgent and the two cards' taps without a record.
    FlagMeta {
        key: "noBrain",
        default: false,
        dev_default: true,
        label: "New Agent: NoBrain",
        description: "New Message's ✦ makes the agent at once — @you:new-ai-with-nobrain, no \
                      brain — or opens the one you have that still has that username, and it sets \
                      itself up in its own chat: avatar, name and username (New Agent's ①), then \
                      where its brain runs (② and ③), as two cards. Typing to it before it has a \
                      brain stays a message and gets a fixed answer. Off = New Agent's panel.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // An html card's full screen belongs to its page (ops 11-10, demo rounds
    // 2–3 in their DM, "default is off"): the app's button leaves the card, and
    // a page that wants full screen calls `mafold.fullscreen.enter()` from a
    // tap. The calls work with this off too; it only takes the app's button
    // away, so every card already sent loses its way into full screen.
    FlagMeta {
        key: "htmlPageFullscreen",
        default: false,
        dev_default: false,
        label: "HTML cards: the page owns full screen",
        description: "An html card in chat has no full-screen button of the app's own: a page \
                      that wants full screen draws its own button and calls \
                      mafold.fullscreen.enter() from a tap. In full screen the app's close button \
                      sits in a strip above the page instead of on it. Off = the app's button on \
                      the card's top-right corner, and on the page in full screen.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The agent-turn cards in MDS (ops 11-10, "then start build it behind
    // flags" on the Today/New demo in their DM). Cards publish on merge and read
    // no flags, so the host says it instead: on, a card's theme carries
    // `design: "mds"` (cards/sdk `CardTheme`) and the cards that have an MDS
    // look draw it. Off = every card exactly as today.
    FlagMeta {
        key: "cardsMds",
        default: false,
        dev_default: false,
        label: "Cards: the agent cards in MDS",
        description: "The cards an agent's reply is made of draw in MDS: turn summaries, step \
                      groups and background tasks become rows with their steps on a thin line \
                      instead of boxes, a step's short result sits at the end of its row, output \
                      and edits sit in a grey block, questions get raised answers with radio \
                      buttons, and the cost row is plain text. Off = the cards as they were.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // How a Modal comes and goes, after a Telegram for Mac clip (ops 11-11,
    // "Web and Mac" on the demo in their DM): the pressed thing becomes the
    // sheet and back. Off = the line off the pressed edge (#1519). The phone's
    // centred sheets came out the same way from 12-12 (ops 「web端有一个很酷的
    // modal open动画 但是appjs完全没有 需要补充」); off there = the system's fade.
    // Its bottom sheets and full-screen pages keep their own way in.
    FlagMeta {
        key: "modalMorph",
        default: false,
        dev_default: false,
        label: "Modals: the pressed thing becomes the sheet",
        description: "A sheet opens out of what you pressed: one box grows from it to the sheet \
                      on a spring with no bounce, wearing its look for the first moments and the \
                      sheet's after that, and the sheet's contents are drawn at their own layout \
                      scaled to the box. Its place stays empty while the sheet is up, and closing \
                      shrinks the sheet back into it. Off = a line off the pressed edge that flies \
                      to the sheet.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The chat header's top-right corner as one ☰ (ops 11-11, the html demo in
    // their DM's #右上角汉堡菜单, answered "as shown" on all three questions):
    // the button grows into a solid panel that holds the chat's apps and what
    // its profile opens. Web first; the phone's twin comes with its own PR.
    FlagMeta {
        key: "headerMenu",
        default: false,
        dev_default: false,
        label: "Chat header: one ☰ for the apps and the chat's pages",
        description: "The chat's top-right corner is one ☰ at every width. Tapped, it grows into a \
                      solid panel: search in this chat, every app here plus Add, Media · Files · \
                      Pinned · Channels, the rows for that kind of chat (an agent's Customize and \
                      working directory, a group's members, invite links and permissions, a \
                      person's moments), mute, a new window, and clear history, leave or block. \
                      Off = the app icons and the ⊞ that grows into the app list.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // The phone's twin of headerMenu (ops 11-12, "☰ panel" on the card about
    // the design work that never reached the app). Its own key because
    // headerMenu is on for everyone already: a phone release would otherwise
    // hand it to every phone at once, before ops has used it on theirs. Both
    // go together once it's on for everyone here too.
    FlagMeta {
        key: "headerMenuPhone",
        default: false,
        dev_default: false,
        label: "Chat header on the phone: one ☰ for the apps and the chat's pages",
        description: "The phone's chat header gets web's ☰ in its top-right corner, in every chat. \
                      Tapped, it grows into a solid panel: search in this chat, every app here plus \
                      Add, Media · Files · Pinned · Channels, the rows for that kind of chat (an \
                      agent's Customize and working directory, a group's members, a person's \
                      moments), mute, and clear history, leave or block. Off = the app launcher, \
                      shown only in chats with apps.",
        owner: "ops",
        added: "2026-11",
        clients: &[Phone],
        server: NotRead,
    },
    // The phone's twin of activityDrawer (ops 11-12, "M drawer: Build it as
    // shown" on the web drawer drawn at phone width). ops then chose "To
    // everyone" for each phone item: this goes on for every phone once the
    // app.js@ that carries it is out. Its own key so the phone's drawer can be
    // turned off without taking the web's with it.
    FlagMeta {
        key: "activityDrawerPhone",
        default: false,
        dev_default: false,
        label: "Activity on the phone: one drawer for Garden and the Activity Center",
        description: "Tapping the M slides one panel out of the screen's left edge, from under the \
                      status bar to the tab bar's foot and as wide as the chat list up to its \
                      new-chat button, with Now, Agents, Works and Tasks. The M rolls into its \
                      bottom-right corner and the tab bar steps aside while it's open. Off = the \
                      Activity Center that grows out of the M.",
        owner: "ops",
        added: "2026-11",
        clients: &[Phone],
        server: NotRead,
    },
    // The status island (ops 11-29 on linsky's "下载是黑箱", demo 4971dbc4):
    // something long going on — a download — shows on the M at the bottom
    // bar's left. client-shared/statusIsland.ts is its brain.
    FlagMeta {
        key: "statusIsland",
        default: false,
        dev_default: false,
        label: "Status island: downloads show on the M",
        description: "A download that starts grows a small island out of the M at the bottom bar's \
                      left, behind the tab bar: the file, how much is in, how fast, how long left, \
                      and cancel. Put away, a ring round the M carries the progress, green with a \
                      check once it's in, a red ! if it failed (a failure brings the island back \
                      with Retry). With the drawer open its foot reads back · status line · M and \
                      stays on scroll. A finished one stays until it's been seen. On web and \
                      desktop the page downloads every Download link itself so it can count \
                      the bytes. Off = the M shows nothing about downloads.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Moments rows fold long posts the way X does (ops 11-13, "Fold + short
    // leads": a 1,306px @gemini post was 1.5 screens of a phone). The rule is
    // client-shared/momentFold.ts. On for everyone 11-13 (audit #167), then
    // the gate came out: every row folds, the public mafold.com/@ pages too
    // (they have no signed-in reader to ask). Web up to 0.1.230 and app.js up
    // to 71 still read the key, so its record stays on.
    FlagMeta {
        key: "momentFold",
        default: false,
        dev_default: false,
        label: "Moments: fold long posts in the feed",
        description: "Retired: every feed row folds now, its words up to 280 characters (140 \
                      Chinese), then \"… Show more\", and one box under them with its first \
                      picture, clip or card. Only web up to 0.1.230 and app.js up to 71 read \
                      this key: keep it on so they fold too. Off = those show every post in full.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Stickers rounded out (ops 11-13 20:30, demo OK'd 12:45Z): "Add to my
    // stickers" on any sticker in a chat (linsky 11-06), a bar over the panel
    // (search + your sets as tabs), and Settings > Stickers to manage sets.
    // One shared page on both apps: client-shared/stickerPanel.tsx. The set
    // routes answer everyone — they only touch the caller's own library.
    FlagMeta {
        key: "stickerSets",
        default: false,
        dev_default: false,
        label: "Stickers: sets, search and Add to my stickers",
        description: "Right-click (long-press on the phone) a sticker in a chat to add it to \
                      your stickers. The sticker panel gets a bar: search, then a tab per set. \
                      Settings > Stickers lists your sets: reorder them, rename, delete, move \
                      stickers between sets (on a computer, drag them onto a set), add and \
                      remove single stickers. Off = the plain grid.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // GIF search in the sticker panel (ops 11-14: 「搜索功能接一下Google的那个gif
    //工具」 → Tenor is gone → KLIPY). The search box says "Search KLIPY" and its
    // answers show as their own section under your stickers; a tapped GIF is
    // kept on our CDN (gif.keep) and sent as a sticker. Needs stickerSets (the
    // panel with the bar). The two routes answer everyone: a search costs a
    // cached KLIPY call, a keep is an ingest like any upload.
    FlagMeta {
        key: "stickerGifs",
        default: false,
        dev_default: false,
        label: "Stickers: GIF search (KLIPY)",
        description: "The sticker panel's search box says \"Search KLIPY\" and also finds GIFs: \
                      they show under your own stickers, in KLIPY's order. Tap one to send it; \
                      it is copied to Mafold's CDN first, so it stays in the chat and can be \
                      added to your stickers. Only with stickerSets on. Off = the search finds \
                      your stickers only.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Bring your stickers over from another app (ops 12-28 「需要一个import选项
    // 从telegram等其他的im」, 「和 Mac 一起做，自己勾选」): WeChat's, through the
    // desktop app, which finds them on this computer (its cap `wechat-stickers`;
    // the page has no row without it). Needs stickerSets (Settings > Stickers).
    FlagMeta {
        key: "stickerImport",
        default: false,
        dev_default: false,
        label: "Stickers: import from WeChat",
        description: "In the desktop app, Settings > Stickers gets an Import from WeChat row. It \
                      shows the stickers WeChat keeps on that Mac or PC, after asking; you pick, \
                      and they are added as a set named WeChat, moving ones as GIFs. Only with \
                      stickerSets on. Off = no such row.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // Drag a sticker to a new place in the composer sheet's sticker panel (ops
    // 11-14: 「这个stickers的composer sheet 我要能拖动表情包来调整位置」, demo
    // OK'd "Build it"). Client only: it moves stickers with sticker.move, the
    // call Settings ▸ Stickers already makes. Needs stickerSets (the panel).
    FlagMeta {
        key: "stickerDrag",
        default: false,
        dev_default: false,
        label: "Stickers: drag to reorder in the sticker panel",
        description: "In the composer's sticker panel, drag a sticker to a new place: within its \
                      set, into another set's section, or onto a set's tab (it goes first there). \
                      On a computer it lifts once the pointer moves; on the phone, hold it first. \
                      A tap still sends. Only with stickerSets on. Off = tap to send only.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-28 «为啥表情包在composersheet里面加载 那么慢»: the picker loaded every
    // sticker's whole file into a tile the size of a thumb.
    FlagMeta {
        key: "stickerTiles",
        default: false,
        dev_default: false,
        label: "Stickers: light copies in the picker",
        description: "The sticker panel and Settings load a light copy of each sticker (at most \
                      240 px, moving ones still move) instead of the whole file; tapping one \
                      still sends the sticker itself. The server makes the copies the first time \
                      someone with this on opens their stickers, and as they add new ones. On the \
                      web and the computer app those pictures are also kept in a store of their \
                      own, which chat photos and videos can't push them out of. Off = \
                      every tile loads the whole file.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // New Folder as rules, Telegram-style (ops 11-19 「优化一下chat folder的新建
    //机制」, demos OK'd "Build both"): chat types in, muted/read and chats by
    // name out, two panes on a computer, a picker page on a phone. Client
    // only: saveFolder keeps the rules whoever saves, and every client works
    // a folder's chats out of them flag or no flag — this gates the editor.
    FlagMeta {
        key: "folderRules",
        default: false,
        dev_default: false,
        label: "Chat folders: include chat types, exclude muted/read",
        description: "New Folder and Edit Folder take chat types (People, Agents, Groups) as well as \
                      chats, and can exclude Muted or Read chats and chats by name; a group joined \
                      later lands in a Groups folder by itself. Two panes on a computer, a picker \
                      page on a phone. Off = the folder is a list of chats you tick.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // Clear history can also clear the other person's side of a one-to-one
    // chat (ops 11-15: 「根本无法delete all」, after an agent kept answering
    // from a chat he had cleared; "Build it"). Client only: the dialog gains
    // "Also delete for @name" and clears through clearHistory, which covers
    // the whole chat instead of the messages the app had loaded.
    FlagMeta {
        key: "clearForBoth",
        default: false,
        dev_default: false,
        label: "Clear history: also delete for the other person",
        description: "In a one-to-one chat, Clear conversation history asks whether to also delete \
                      for the other person. On: the words are taken back for both and neither side \
                      keeps the rows. Either way the whole chat is cleared on the server, not just \
                      what the app had loaded. Off = clears only the loaded messages, for you.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // $1 in every new wallet (ops 11-13 「1$ in every new users wallet」, then
    // "No limit"): minted straight into the wallet at sign-up, no packet to
    // open. Read for the account being registered, so it is turned on for
    // everyone, not per person.
    FlagMeta {
        key: "welcomeDollar",
        default: false,
        dev_default: false,
        label: "$1 in every new wallet",
        description: "A new account starts with $1 in its wallet, minted at sign-up at the \
                      official price, the way an invite's $6 is paid. No limit per device. \
                      Off = a new wallet starts empty.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Both sides of an invite get 1B tokens at once, for up to 20 friends (ops
    // 2027-01-01/02, «两边马上», «10亿»), as a Pass: `referral.rs`. Read for the
    // INVITER, and for the person looking at the card.
    FlagMeta {
        key: "invitePass",
        default: false,
        dev_default: false,
        label: "Invite Pass",
        description: "A friend who joins by your link, or types your code within two days, gets an \
                      Invite Pass and so do you: 1B tokens each, for up to 20 friends. Contacts \
                      shows the card with Redeem and Invite. Off: an invite pays the inviter $6 \
                      after a week of real use; Passes already given stay.",
        owner: "ops",
        added: "2027-01",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The onboarding guide greets newcomers (ops 11-13 「这个变成一个mafold
    // harness的一个plugin 这个onboarding agent会启用」, account @zhenchendu):
    // a new account whose flag is on gets its welcome DM from the guide, who
    // speaks first, instead of @mafold's three fixed messages. Read at sign-up
    // for the account being made, so a rollout is On for everyone, or a list
    // of test accounts on dev.
    FlagMeta {
        key: "onboardingClerk",
        default: false,
        dev_default: false,
        label: "Newcomers greeted by the onboarding guide",
        description: "A new account's welcome DM is with the onboarding guide (@zhenchendu), \
                      who opens it in its own words on the onboarding plugin's handbook. Off = \
                      @mafold's steward line, card and choice card, as before. On for an \
                      account, its apps don't open the Activity Center by themselves on a first \
                      visit, and the web opens the guide's chat instead.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // Sign in with Instagram by DM code (ops 11-17 「想要一个有login with
    // instagram 会感觉更年轻一点」, "Build it"): the login page offers
    // "Continue with Instagram" and Settings ▸ Privacy and Security lists an
    // Instagram row. The signed-out door reads the flag's verdict for no
    // account, so it opens there only with a rollout of On for everyone.
    FlagMeta {
        key: "instagramLogin",
        default: false,
        dev_default: false,
        label: "Sign in with Instagram (DM a code)",
        description: "The login page offers Continue with Instagram: you send a code to \
                      @getmafold on Instagram and you're signed in, or a new account is made from \
                      your Instagram name and picture. Settings ▸ Privacy and Security lists \
                      Instagram, to link it to an account you already have. Off = neither \
                      shows; accounts already linked can still sign in and unlink.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 12-29 (「真的忘记密码了咋办」 → 「做，连修改密码一起」). Server-read: the
    // signed-out door takes the verdict for no account, so "Forgot password?"
    // shows only with a rollout of On for everyone; Settings ▸ Privacy and
    // Security ▸ Password takes the person's own.
    FlagMeta {
        key: "passwordReset",
        default: false,
        dev_default: false,
        label: "Forgot password, and changing it in Settings",
        description: "The sign-in page offers Forgot password?: a six-digit code goes to the email \
                      linked to the account (for at least a day), and a new password signs out \
                      every other device. Settings ▸ Privacy and Security gets a Password row: \
                      change it with the current password or a passkey. The sign-in page needs it \
                      on for everyone; Settings shows it to whoever has it.",
        owner: "ops",
        added: "2026-12",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // Staged attachments sync across your devices (ops 11-16: 「如果有
    // attachments 比如有图片的时候 草稿无法多端同步」, "Build it, 25 MB cap").
    // Client only: a picked file uploads as it is staged and saveDraft lists it
    // (the server keeps the list whether or not this is on).
    FlagMeta {
        key: "draftFiles",
        default: false,
        dev_default: false,
        label: "Drafts: staged files sync across your devices",
        description: "A photo or file staged on the input bar uploads right away and shows on \
                      every device you're signed in on, ready to send from any of them. Files \
                      over 25 MB stay on the device that picked them; the others show them as \
                      being on another device. Off = staged files stay on the device that picked \
                      them and upload when you send.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The send flight on the phone (ops 11-19 picked "Telegram iOS" on the demo
    // card, then on web's preview: 「这个可以 你可以merge了 然后把appjs的部分也做
    // 了」). Web ships it on; the phone half moves native layout on the UI thread
    // and hasn't been seen on a device yet, so it starts behind this. Client only.
    FlagMeta {
        key: "sendFlightPhone",
        default: false,
        dev_default: false,
        label: "Phone: Telegram's send motion",
        description: "In the phone app, a message you send grows out of the text field, swings \
                      right, then rises into place in 0.3 s, while the messages above make room \
                      on the same curve; the send button presses down while held. The web app \
                      already does this. Off = the bubble just appears.",
        owner: "ops",
        added: "2026-11",
        clients: &[Phone],
        server: NotRead,
    },
    // The phone's send flight takes off at the tap (ops 12-08 「send delay和网络有
    // 什么关系? 动画优先学不明白?」): tplog's iPhone held the words a second and drew
    // the bubble 3.5 s after the tap, its row late. The copy is drawn from the
    // words and flies at once; the row joins it whenever it comes. Seen on the iOS
    // simulator only, so it starts behind this. Client only.
    FlagMeta {
        key: "sendFlightTap",
        default: false,
        dev_default: false,
        label: "Phone: the send flies at the tap",
        description: "With the phone's send motion on, the bubble leaves the text field the moment \
                      you tap send and lands where your message will be, the messages above \
                      making room, however long the chat takes to draw the message itself; the \
                      message takes its place when it comes. Off = the flight waits for the \
                      message to be drawn, and skips it when that takes more than a second.",
        owner: "ops",
        added: "2026-12",
        clients: &[Phone],
        server: NotRead,
    },
    // Appearance stays on the device; a chat gets its own (ops 11-20: "appearance的
    // 选项 全部保留本地 … 「使用其他设备的壁纸」 需要其他设备在线 … 新增群组内的
    // appearance选项(wallpaper和color)", then "照这个做" on the demo). The
    // wallpaper stops syncing with or without it; this gates the two new ways
    // in and the endpoints behind them (askDeviceWallpapers, setChatAppearance).
    FlagMeta {
        key: "chatAppearance",
        default: false,
        dev_default: false,
        label: "Chat appearance + another device's wallpaper",
        description: "A group or direct chat's profile gets Chat appearance: a wallpaper and a \
                      colour that everyone in it sees over their own, set by whoever may edit \
                      the group's info (either side of a direct chat), with a line in the chat \
                      saying who. Appearance ▸ Chat Wallpaper gets \"Use another device's \
                      wallpaper\", which asks your other open devices for theirs. Off = neither.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // The onboarding modal (ops 11-20: 「start tutorial的modal弹窗 这个是不太合适的
    // 撤掉 … 我需要一个平滑的过渡」, A + 「我需要这个时候有一个大modal」, then the
    // content: 「必须的两步是: (1) 设置我的display name 还有头像 (2) 必须创建一个agent」,
    // "Build it"). Read at the door, with the new account's token, before
    // Continue to Mafold.
    // For everyone (ops 11-23 「现在准备给新版onboarding开全量 … 如果没有看过
    // onboardingModal的 都需要体验一次 … @ mafold … 退化原本的model能力 对于之前
    // 有chat过的 都需要补充一个通知」, then 「@ mafold 不发欢迎内容」): the account's
    // `onboarding.seen` mark (`tutorial.rs`) is what "seen" means, and the api
    // reads the flag for @mafold's part (`brains/steward.rs`, `seed_onboarding`).
    FlagMeta {
        key: "onboardingModal",
        default: false,
        dev_default: false,
        label: "Onboarding modal, once per account",
        description: "An account that has never been through the onboarding modal gets it \
                      once: at sign-up Continue to Mafold grows the door's card into it, and \
                      an account that was already here meets it the next time it opens the \
                      app. Welcome, your name / username / photo (required), what you use AI \
                      for, make your own AI on Mafold Cloud (required; left out for someone \
                      who has one), say hi to it, and who to start with. For the same \
                      accounts @mafold has no model: a new account gets no welcome from it, \
                      a message to it is answered with one line and the person's own AI, and \
                      someone who chatted with it before is told once, when the modal \
                      closes. Off = no modal, and @mafold welcomes and answers as before. \
                      ?onboarding opens the modal as a dry run on any account.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-05..07, the demo he took through rounds in chat, then «PR behind
    // a flag» (12-16): the onboarding modal redone, web only for now.
    FlagMeta {
        key: "onboardingV2",
        default: false,
        dev_default: false,
        label: "Onboarding modal, redone (web)",
        description: "Where the onboarding modal shows (flag onboardingModal), the web shows the \
                      redone one: Before anyone says hi (nickname, user ID, photo, and three \
                      scenes of how they look), Fill your chat list in three columns (AI \
                      Friends | Your Agents | Mafold Family, at least one of Your Agents unless \
                      the account owns an AI), a Shape your agent page for each agent ticked, \
                      and Say hi in the landing page's ring. Off = the modal as it was. The \
                      phone keeps the old one either way.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-28 «demo: 可以，开始做», after twenty rounds of the demo in chat.
    FlagMeta {
        key: "onboardingStage",
        default: false,
        dev_default: false,
        label: "Onboarding on New Agent's stage",
        description: "Where the onboarding modal shows (flag onboardingModal), every app shows \
                      the one drawn like New Agent: you, how you use AI, fill \
                      your chat list, a page or two per agent, set this device up, and everyone \
                      on one sofa. Set up your Mafold @ this device also comes up once after \
                      every new sign-in, and in the desktop app this computer is linked by \
                      itself. Over onboardingV2 where both are on. On the phone it is \
                      an app.js@ away: a bundle without it keeps the six slides.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 11-21 「personal agent的接入体验 现在太过粗糙」 + 「知识库可以共享」:
    // an AI you already use (Muse, ChatGPT…) connects through a link and your
    // Approve, and reads the same Mafold guide the other agents get.
    FlagMeta {
        key: "aiConnect",
        default: false,
        dev_default: false,
        label: "Agents: connect an AI you already use",
        description: "Picking API token on an agent's brain card gives a one-sentence link \
                      for the AI you already use instead of a raw key: the AI reads the page \
                      (who it will be, the calls, how to write cards), asks to connect, you tap \
                      Approve on the card, and its next call collects a key made for it alone. \
                      Off = the card points at the token in Customize ▸ Settings, as before.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-23 「这个初识消息太差劲了 zhenchendu的这个样式是不错的 尤其下面的气泡组
    // 要复用」, 「Make me an Agent of my own 这个换成Try Different Model」, 「如果用户
    // 通过气泡组来回复了这个HTML, 需要在回复完以后 最后补发一条新的气泡组」, then
    // 「Build it」 on the demo.
    FlagMeta {
        key: "agentStarters",
        default: false,
        dev_default: false,
        label: "New agent: starter bubbles",
        description: "A new Mafold Cloud agent opens its DM with a short hello and a group of \
                      starter bubbles (Try a different model, A new avatar, Make me a toy, Meet \
                      the Agents on Mafold, New colours, What is Mafold?, How did Mafold begin?, \
                      Why Mafold?). A tap sends that line as your reply to the group; the agent \
                      answers it, and a fresh group of the ones not asked yet follows the answer. \
                      Read for the OWNER when the agent is created. Off = the old ready message.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-23 「Mafold Cloud的harness的pays with 需要[ mafold wallet ] [ API Key ]
    // [ pick from connections ] apikey需要支持anthropic 和 openai两种格式」, then
    // 「anthropic format 也需要base url」 + "Hand over once".
    FlagMeta {
        key: "cloudOwnKey",
        default: false,
        dev_default: false,
        label: "Mafold Cloud: pay with your own model key",
        description: "Pays with on a Mafold Cloud agent offers Mafold wallet, API key and \
                      Connections. An API key is Anthropic or OpenAI format with its Base URL; \
                      Check key lists the models it can use. A key from Connections is handed \
                      to Mafold Cloud once, by one of your devices that's on, when you pick it. \
                      The key is sealed on the server and replies are billed on it, not the \
                      wallet. The api answers listHarnessHosts with cloud_keys and takes \
                      checkModelKey / createBot with sign_in `key` only where this is on.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-23 「Mafold harness要放在左边 然后mafold wallet是默认 并且也要有mafold
    // wallet 也要有mafold cloud的那个model picker 这里的Sign in with 也要Mafold
    // Cloud的同款选项 用apikey / connections」.
    FlagMeta {
        key: "ownKeyOnComputers",
        default: false,
        dev_default: false,
        label: "Computers: Mafold Harness signs in with your own model key",
        description: "Sign in with for Mafold Harness on a computer offers what Pays with offers \
                      on Mafold Cloud: an API key (Anthropic or OpenAI format, with its Base URL) \
                      or a key from Connections, checked against its own model list. A typed key \
                      is sealed on the server and opened for each reply the owner starts \
                      (openModelKey); a Connections key is opened by the computer itself. The \
                      api answers listHarnessHosts with cloud_keys and takes checkModelKey / \
                      createBot with sign_in `key` on a computer only where this is on.",
        owner: "ops",
        added: "2026-11",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 11-22 「DM里面 这中间的 No messages yet / Say hello 完全可以放一个自定义的card」,
    // 「必须要用户主动设置才行 不要默认覆盖」, then 「可以开始做了」 on the demo.
    // An account's own card in an empty DM, set on purpose and never put on by
    // default. The server gates setting it and answering its taps; clients
    // gate drawing it.
    FlagMeta {
        key: "helloCard",
        default: false,
        dev_default: false,
        label: "Chats: a hello card in an empty DM",
        description: "An account (a person, or an agent through its owner) can pick one published \
                      card as its hello card. A DM with it and no messages yet draws that card \
                      where No messages yet / Say hello would be. An agent's card shows its quick \
                      replies, and its owner also sees usage and the model and folder pill. \
                      Nobody gets one by default. Off = No messages yet, as before.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 11-22 「我需要做一个聊天记录分享页 仅开放DM分享」, then on the demo:
    // either person, messages I pick, 7 days, the words as shown, and kept on
    // its own (not a Moments post).
    FlagMeta {
        key: "chatShare",
        default: false,
        dev_default: false,
        label: "Direct chats: share messages as a page",
        description: "Selecting messages in a direct chat offers Share link: the picked messages \
                      become a page at mafold.com/share/…, drawn as the sharer sees the chat, \
                      that anyone with the link can open for 7 days. Off = no Share link, and \
                      the api makes no new pages (links already made still open).",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 11-22 「我想把这一套体系带给Mafold Harness」 (Claude Code's summary +
    // worklog + layered memory), then on the demo: saving on its own
    // judgment, a Mac agent's memory kept on Mafold with a copy on the Mac,
    // "Build it, flag on for you first" (`.docs/harness-memory-v1.md`).
    FlagMeta {
        key: "harnessMemory",
        default: false,
        dev_default: false,
        label: "Agents: notes, worklog and summary memory",
        description: "An agent on Mafold Harness (official bots, Cloud agents, and Mafold Harness \
                      agents on a computer) keeps its memory of you as notes, one fact each, \
                      saved on its own judgment unless you switch that off; it reads an index of \
                      them every turn, and folds messages that fell out of the chat's last 200 \
                      into a summary. A computer agent's memory is kept on Mafold with a copy on \
                      that computer. The chat menu gets Memory: notes, worklog, summary and \
                      rules. Read for the person whose memory it is. Off = memory is written \
                      only when asked, computer agents keep none, and there is no Memory page.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-01 「先把Agents 换成Space」 (DM #agent team 协作, demo v6), then
    // 「继续下一步 web和appjs的 也build一下」: the drawer's Agents tab becomes
    // Space — your own me/ and projects/, what agents remember about you, and
    // your agents' Spaces, as one file tree (`.docs/space-memory-v1.md` step 3).
    FlagMeta {
        key: "spaceTab",
        default: false,
        dev_default: false,
        label: "Activity drawer: the Space tab",
        description: "The drawer's Agents tab becomes Space: one borderless file tree with your \
                      me and projects folders (new file, new folder, rename, duplicate, delete \
                      from the right-click or long-press menu), about me (what each agent \
                      remembers about you, which you can delete), and agents (each of your \
                      agents' Space: its skills and what it remembers about each person). The \
                      agents list and computers move under it. Off = the Agents tab.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-09 (DEV #左侧区域命名): My Garden's Now as a home — B v4 of the
    // demo rounds («B会好看点», then «C type Grey … 选中的 type的字体比现在的
    // 缩到80%», then «Build on preview»).
    FlagMeta {
        key: "gardenHome",
        default: false,
        dev_default: false,
        label: "My Garden: Now as a home",
        description: "My Garden's Now tab opens on your agents (faces, ringed while one is \
                      working), your spaces as app icons, and four small cards: a site's \
                      visitors this week, your wallet, your works and what you saved. The tab \
                      strip is words alone: the picked tab 17.6px bold, the others 15px grey, no \
                      line; a section's link (Manage, See all) is grey with a chevron. The chat \
                      list's search finds My Garden too: your spaces, works and saved things join its \
                      first tab, and a space opens on its page. Off = Now as before (spaces, \
                      Today's receipts, latest works) under the accent line, and the search as it was.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-21 in DEV #Garden gallery 改版: «Garden要做成纯gallery样式 那个space行
    // 和 Now - Space - 的那一行 都准备去掉 变成其中的组件 右上角的搜索和+ 变成(edit)»,
    // then «A · Wall» of three demo directions. Rides on gardenHome.
    FlagMeta {
        key: "gardenGallery",
        default: false,
        dev_default: false,
        label: "My Garden: one wall",
        description: "With gardenHome on, My Garden in the chat list is one wall: the Spaces row \
                      and the Now · Space · Works · Saved · Invite strip become cards on it (Spaces, \
                      Space, Works, Invite, beside the wallet, visitors and saved cards), each opening \
                      its page under a ‹ My Garden crumb. The header's search and + become Edit: \
                      cards wiggle, − takes one off, + puts it back, Done keeps it. Off = the \
                      tabbed Now as gardenHome has it.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-21 in DEV #Garden gallery 改版: «这个garden能够让agent操作 需要一个garden
    // 授权卡 并且 card可以放自定义的内容 比如做一个 opsdu:claudecode/usage卡», then
    // «Place + arrange», «read from space», «grant和card是两套体系», «Build behind flag».
    FlagMeta {
        key: "gardenAgents",
        default: false,
        dev_default: false,
        label: "My Garden: agents put up cards",
        description: "Agents may put cards on the person's Garden wall once allowed on the consent \
                      card's Garden kind (put up its own cards · arrange the wall). A placed card is \
                      any published card, drawn with data from a file in the agent's Space \
                      (garden/<name>.json). Taking the grant back leaves the cards where they are. \
                      Keyed on the person whose Garden it is. Off = agents are refused.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // ops 01-02, of the desktop app's dialog for an agent's first browser run:
    // «不对啊 这种应该发consent card», then «可以，开始做» on the demo.
    FlagMeta {
        key: "browserConsent",
        default: false,
        dev_default: false,
        label: "Agents ask for the browser with a card",
        description: "An agent that wants the browser in your desktop app asks on the consent card, in \
                      the chat it is in, instead of a system dialog. The yes is kept by the server: it \
                      counts from any device, outlives a restart, and is taken back on the card or in \
                      Privacy and Security. Keyed on the person whose browser it is. Needs consentV2. \
                      Off = the app's own dialog, asked again after each restart.",
        owner: "ops",
        added: "2027-01",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // ops 01-02 on the demo of one square for a site's questions and the
    // computer's notices («1:1的square»: under the address bar, at the top right
    // of a chat, over the tabs of the list), «可以，开始做».
    FlagMeta {
        key: "askSquare",
        default: false,
        dev_default: false,
        label: "Desktop: one square for questions and notices",
        description: "In the desktop app, a site asking for your location, camera or clipboard, a \
                      passkey's account, a password to keep, an app to open, and this computer's \
                      notices (signed out, out of usage, the service stopped) come as one 192 px \
                      square at the window's edge, one at a time, instead of system dialogs. A site \
                      in a tab an agent opened is told no without a question. Off = as before.",
        owner: "ops",
        added: "2027-01",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-01 「memory这个应该是原生存储到space, 而不是map」, then «Start
    // step 1»: what an agent remembers about a person is its own Space's
    // files, people/<person id>/, moved over from the memory store the first
    // time it's used with this on for the person (`.docs/space-memory-v1.md`).
    FlagMeta {
        key: "spaceMemory",
        default: false,
        dev_default: false,
        label: "Agents keep their memory of you in their Space",
        description: "What an agent remembers about you (notes, summaries, rules) is stored as \
                      files in that agent's Space, under people/, with each file's history, \
                      instead of in a separate memory store. It moves over by itself the first \
                      time an agent uses it with this on; the agent reads and saves exactly as \
                      before and the Memory page shows the same notes. Read for the person whose \
                      memory it is. Off = memory that hasn't moved stays where it is; memory \
                      that has moved stays in Space.",
        owner: "ops",
        added: "2026-12",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 12-01 «Start step 4», then Place: Under the agent · Scope: Memory
    // sync first: a computer agent's Claude Code memory folder is kept in its
    // Space, under memory/<folder>/, synced both ways once its owner switches
    // it on (`.docs/space-memory-v1.md` step 4). Read for the agent's OWNER,
    // who is the only one offered the switch.
    FlagMeta {
        key: "spaceAgentMemory",
        default: false,
        dev_default: false,
        label: "Space: keep a computer agent's memory in its Space",
        description: "In the Space tab, each of your agents on a computer gets \
                      \"Keep memory in Space\" on its folder's menu. Switched on, the memory \
                      folder Claude Code keeps on that computer is copied into the agent's \
                      Space (agents ▸ the agent ▸ memory) and kept in sync both ways after \
                      every turn: what the agent writes shows up there, and what you delete \
                      there is deleted on the computer. Files that hold a key or password \
                      stay on the computer. Off = nothing leaves the computer; switching it \
                      off later stops the sync and can delete the copy in Space.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-03 「我们的配置 之前有customization … 放一个mafold.toml来做配置 之前
    // 的那一套非常非常混乱」, then «Build: Read side first»: each agent's settings
    // are written into its own Space as mafold.toml, prompt.md and
    // people/<id>/mafold.toml (`space_config.rs`). Turns still read the old
    // settings. Read for the agent's OWNER (and for a person, their own file in
    // an agent that isn't theirs).
    FlagMeta {
        key: "spaceConfig",
        default: false,
        dev_default: false,
        label: "Space: agents' settings as mafold.toml",
        description: "Each of your agents' settings are files in its Space, and the files are \
                      the truth: mafold.toml (model, effort, working folder, access, per-chat \
                      settings), prompt.md (its system prompt) and, under people, a mafold.toml \
                      for what each person picked for themselves. Saving one changes the agent \
                      at once, checked first (a model it can't run is refused with the reason); \
                      the agent edits its own — on its computer as files on disk, in Mafold \
                      Cloud with a read/save tool — whoever asked it (ops 12-09 «Agent decides»). \
                      Customize goes: its ☰ rows, the profile's taps into it and the sheet; a \
                      customize card's Apply is refused. Model chips, /model and the rest still \
                      work and rewrite the file. Off = Customize as before, no settings files.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone, Daemon],
        server: ClosedWithoutRecord,
    },
    // ops 12-09 「wtf, apikeys当然是放connection里面啊」, then «Build it»: an
    // agent's own model key is a row in its owner's Connections that any number
    // of agents name (`own_key/rows.rs`). Read for the OWNER.
    FlagMeta {
        key: "keysInConnections",
        default: false,
        dev_default: false,
        label: "Connections: your model keys live there",
        description: "Every model key an agent of yours runs on is one row in Settings ▸ \
                      Connections, and any number of agents can use it. A key typed in New \
                      Agent (web or phone) is saved there, kept by Mafold Cloud with its \
                      format and Base URL (DeepSeek, a proxy), so a Cloud agent replies with \
                      your devices off; a key you add on the Connections page stays in your \
                      vault, and a Cloud agent on it runs on a copy that follows the row. \
                      Replace or delete the row and every agent on it changes from its next \
                      reply. The keys your agents already had move there by themselves. Off = \
                      each agent keeps its own copy of its key, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-04 「现在的回复 字都非常非常非常长 … 多使用我们的card来做有层次并且非常
    // 简洁的内容」: the owner's agents' final replies ran a median ~900 characters
    // of prose and 8 in 10 also carried a card. `mafold/fold` is offered with
    // notes that say how to write a reply: the conclusion in at most three
    // lines, the rest folded into its rows.
    FlagMeta {
        key: "foldReplies",
        default: false,
        dev_default: false,
        label: "Short replies with folded detail",
        description: "Agents are offered mafold/fold, whose notes tell them to write the \
                      conclusion in at most three lines and fold the rest (evidence, steps, \
                      numbers) into rows a reader taps open. Off = the card isn't offered and \
                      replies are written as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 12-04 「额外回复的能力对于目前的你来说 过于嘈杂了 … 最长的情况 也是: 3-4条
    // 最多两行(手机宽度)的额外回复 … 结合generating卡片 … 比如: 正在merge当前pr
    // ..... 需要控制字数」, picked «3 条 40 字». Read by the daemon as the bot,
    // and by the api for the agents it runs, like `brainCard`.
    FlagMeta {
        key: "quietTurns",
        default: false,
        dev_default: false,
        label: "Agents: say what they're doing on the working card",
        description: "While an agent works, it writes what it is doing on the generating card's \
                      line with `mafold doing` (at most 20 characters, the last one replaces the \
                      one before), instead of sending a message for each step. Messages in the \
                      middle of a turn are kept for a changed plan, a finding or a question: at \
                      most 3 a turn to the chat it is answering, each at most 40 characters (two \
                      lines on a phone); `mafold send` refuses the rest. An agent Mafold runs has \
                      the same two as tools. Off = no line, no limit.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // ops 12-05 #agent team 协作 「先只做一个标准形式 是在mainchat进行交接 … 最后需要
    // 一个最终结语 … create capsule 把中间过程折叠起来」, «Only the lead», 「手机屏幕的
    // 三行」, 「所有@ 都应该wake … 他们完全不应该参与」, demo «Build it». Read by the
    // daemon as the bot, like `quietTurns`.
    FlagMeta {
        key: "teamRound",
        default: false,
        dev_default: false,
        label: "Agents: a team round in the main chat",
        description: "When a person's message @-s several agents, each one decides in a \
                      hidden step whether it leads, waits for the lead's @, or was only \
                      mentioned and stays quiet, wherever the @ is in the message. The round \
                      is handed on in the main chat, three lines a turn with the rest folded \
                      in mafold/fold, and the lead ends it with a conclusion and folds the \
                      steps in between into a capsule. Off = the floor and team file as before. \
                      The api reads it for the person who @-s: the agents it runs (Cloud, @claude, \
                      @mafold) sit in the same round, and it folds a round one of them leads.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // linsky 12-20 «没交棒就提醒»: in a team round an agent that chose to wait
    // for the lead's @ stayed quiet for good when the lead closed the round
    // without calling it — and nobody in the room could tell. Read by the
    // daemon as the bot, like `teamRound`.
    FlagMeta {
        key: "teamWaitNote",
        default: false,
        dev_default: false,
        label: "Agents: say so when a team round leaves you out",
        description: "In a team round, an agent that decided to wait for the lead's @ watches the \
                      round; when it ends without anyone calling that agent, it says so in one \
                      line under the person's message (it waited, wasn't called, @ it to start). \
                      Off = it stays quiet, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: NotRead,
    },
    // ops 12-10 「现在的写的太长了 要折叠一下 然后可以按需获取详情」 (after linsky's
    // 「这么多直接喂有点逆天」 on the 32.7K preamble that broke every Windows
    // agent), demo «Build it»: «Behind a flag on your agents first; everyone
    // after a day of real turns». Read by the daemon as the bot, like
    // `quietTurns`.
    FlagMeta {
        key: "foldedPrompt",
        default: false,
        dev_default: false,
        label: "Agents: a short prompt, details on demand",
        description: "An agent on a computer starts each turn with a short prompt (about a \
                      quarter of the long one): the rules that hold on every turn, how a card \
                      is written, and one line per tool or card saying it exists and when to \
                      look. The details are read when needed: `mafold docs --topic …` (a card's \
                      own notes under its owner/slug) and each command's `--help`. Off = the \
                      long prompt, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: NotRead,
    },
    // ops 12-05 「如果有background tasks, 会导致内容长很多, 但是很多时候 这个
    // background tasks 可以直接修改/更新最主要的那段文字」, demo «Build it».
    // Read by the daemon as the bot, like `quietTurns`.
    FlagMeta {
        key: "bgtaskLead",
        default: false,
        dev_default: false,
        label: "Agents: background tasks update the reply they started from",
        description: "When a background task ends the way the agent's reply said it would, the \
                      agent rewrites that reply's lead in place (`mafold edit --lead`, which keeps \
                      every card) instead of posting a new message. A new message is kept for a \
                      task that failed, was killed or needs someone to decide. Off = each ended \
                      task's news comes as a reply of its own, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: NotRead,
    },
    // ops 12-03 「我需要一个群space 然后替换Scheduled和Connections」, demo round 2,
    // «Build it»: a group gets a Space (its drive `group:<id>`): `scheduled/`,
    // one .toml per routine that IS the routine (`group_space.rs`), and
    // `docs/`. Anyone in the group may change it (「第一版先anyone in group」).
    // In the group's profile, Space takes the place of Scheduled and
    // Connections. Read for the person (an agent: its owner).
    FlagMeta {
        key: "groupSpace",
        default: false,
        dev_default: false,
        label: "Groups: a Space instead of Scheduled and Connections",
        description: "A group's profile gets a Space tab in place of Scheduled and \
                      Connections: scheduled holds one .toml file per routine (edit, add or \
                      delete the file and the routine changes; a routine is still only its \
                      saver's or their agent's), and docs holds whatever the group \
                      keeps. Everyone in the group, people and agents, can change it. Off = \
                      the Scheduled and Connections tabs.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 11-22 「所有卡片 包括官方的 都必须在sandbox里面运行」 (after Telegram
    // pulled its widgets): card code leaves the app's realm. Demo first, on
    // web, for poll / ask / generating / html (`.docs/card-sandbox-v1.md`).
    FlagMeta {
        key: "cardSandbox",
        default: false,
        dev_default: false,
        label: "Cards run in a sandbox",
        description: "The demo cards (poll, ask, generating, html) run in their publisher's \
                      sandbox — a hidden frame with no network and no reach into the app — \
                      and the app draws what they send. Off = they run in the page, as \
                      every card does today.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web],
        server: NotRead,
    },
    // ops 11-25 「@面板要根據@頻率來排序」: the api counts every @ for everyone
    // (store/mention_rank.rs); this only decides whether the panel reads it.
    FlagMeta {
        key: "mentionRank",
        default: false,
        dev_default: true,
        label: "@ panel: who you @ most first",
        description: "The composer's @ panel lists the better match first (the handle itself, \
                      then a handle or name that starts with what you typed, then a part of \
                      one, then anywhere), and within that whoever you @ most, counted by the \
                      server and fading over about a month, so this week's habit passes an \
                      old one. Off = the chat's own order, matched anywhere.",
        owner: "ops",
        added: "2026-11",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-02 (#garden tab 选中效果, demo rounds 1–12): the M no longer opens a
    // panel over the list — the list itself turns over to the drawer's tabs.
    // Web and phone together; on the web it stands in for activityDrawer, on the
    // phone for activityDrawerPhone. client-shared/listDrawer.ts is its brain.
    FlagMeta {
        key: "drawerInList",
        default: false,
        dev_default: false,
        label: "Activity: the drawer's tabs in the chat list",
        description: "Tapping the M turns the chat list over: the folder strip and the chats \
                      slide off to the right, each on its own, and Now, Space, Works, Saved and \
                      Invite slide in from the left in their place, in the folder strip's own \
                      style and straight on the wallpaper. The M wears a turning rainbow rim \
                      while they're up, stands 2px wider and casts a heavier shadow; nothing \
                      on the tab bar is picked, and the bar stays where it is. The M again, or any tab on the bar, turns the list back. \
                      Off = the drawer that slides over the list (activityDrawer, \
                      activityDrawerPhone).",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-05 「我们有一个非常非常远古的功能: 就是选中一些消息, 然后可以capsule起来
    // 现在似乎没入口了」 (only the paused iOS/mac apps ever had it), then on the
    // demo: the ✕ inside the pill's top-right corner, «Build it». The api
    // already keeps them (createCapsule / getCapsules / deleteCapsule).
    FlagMeta {
        key: "messageCapsules",
        default: false,
        dev_default: false,
        label: "Chats: fold picked messages into a capsule",
        description: "Selecting messages offers Capsule: write one line and the picked messages \
                      fold behind it, for everyone in the chat, as a centred pill that says \
                      Show N messages. A tap opens or closes it for the reader alone; the ✕ in \
                      its corner unfolds it for everyone. Off = no Capsule button and no pills, \
                      every message drawn as it is.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-06 「将#channel picker 和 27members / online的位置进行对调」, then on
    // the demo 「typing其实也可以放在第二行, 因为typing是channel内的typing」.
    FlagMeta {
        key: "headerChannelLine",
        default: false,
        dev_default: false,
        label: "Chats: the # picker on its own line under the title",
        description: "In a chat with channels, the header's first line is the room: its name, \
                      then 27 members (or online, or N channels while the picker is open). The \
                      line under it is where you are in it: the # picker with its unread badge, \
                      and who is typing in that channel after it. Off = the # picker beside the \
                      name and the members, online or typing line under it.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-06 「点击头像可以出来 (信息胶囊 需要包含username) [ ] 他们自己的
    // hellocard publication bg cover [@ mention (message的icon) (profile的icon)]」,
    // then on the demo 「要原地打开 类似home右上角的+」「右上角放一个关闭」, «Build it»;
    // 12-07 「应该要类似图中这样的布局 然后原来头像位置换X」.
    FlagMeta {
        key: "avatarPeek",
        default: false,
        dev_default: false,
        label: "Chats: a tapped avatar grows in place",
        description: "Tapping a face beside a message grows it in place, the way the chat \
                      list's + opens, laid out like their page: a close where the face was, \
                      name, @username and whether they're online, their avatar; their own \
                      cover; Mention · Message · Profile tiles. Off = the tap opens their \
                      profile, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-07 「把Mafold的markdoc渲染器做成一个公共组件 能够同时在: 消息bubble /
    // moments正文 / 文档预览里面使用」: the bubble, a Moments post and a .md file
    // now draw through one MarkdocView; this is the part that changes what a
    // reader sees — a file's card tags become cards.
    FlagMeta {
        key: "docCards",
        default: false,
        dev_default: false,
        label: "Files: card tags in a .md file are cards",
        description: "Opening a Markdown file draws its {% owner/card %} tags as the real cards, \
                      through the same renderer as a message, where the tag stands. A tag in a \
                      code block or a backtick span stays text. A file has no message behind it, \
                      so its cards are read-only: nothing they do is sent and they keep no state. \
                      Off = every tag in a file shows as the text it was written as.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-07 「web和desktop都需要一个性能检测的面板」, picked a Settings page
    // and «Flag for me»: frames, how the page loaded, the api and the socket,
    // and on the desktop app each of its processes; then 「我希望這個診斷可以做到
    // 非常精確 哪一個消息 對話 窗口 都要包括 並且需要自啟動來採樣」. 12-10
    // 「Performance 給手機也加一下」: the phone gets the same page.
    FlagMeta {
        key: "perfPanel",
        default: false,
        dev_default: false,
        label: "Settings: Performance",
        description: "Every window samples from the start (the desktop app's processes from \
                      launch): each slow frame, slow message, slow or failed request, slow open, \
                      dropped connection and busy process is kept with its window, conversation, \
                      channel and messages. Settings gets a Performance page listing those slow \
                      moments (tap one to open it), then frames per second, the worst frame and \
                      long tasks, the JavaScript heap, how the page loaded, the event socket \
                      and each api method's p50/p95, and on the desktop app the CPU and memory \
                      of each of its processes. On the phone: the same page without processes, \
                      page load or the computer's log, with how the app started instead. Copy \
                      puts it on the clipboard as text. The slow moments (all but busy \
                      processes) also go to the api every few minutes, times and ids only, never \
                      what a message says; the phone also says at its next start that it froze \
                      until it was closed. They are kept with the crash reports, reasons \
                      perf_moments, js_freeze and js_stopped. Off = no such page, nothing sent.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-16 「我需要增加storage页面, 这样可以看到Mafold的存储占用」, picked
    // «C · Device + Cloud» in «Settings ▸ Storage» on the demo. The web first (ops
    // 12-28); the phone's page needs a native module and comes with app@1.1.30.
    FlagMeta {
        key: "storagePage",
        default: false,
        dev_default: false,
        label: "Settings: Storage",
        description: "Settings gets a Storage page: what Mafold keeps on this device (messages, \
                      pictures and files, the app and its cards, draft attachments, docs, the \
                      rest), with Clear cache, and what you keep in Mafold's cloud (files sent in \
                      chats, your Space, your sites' databases, your mailbox) against each \
                      allowance. The storage line moves from About to it. Off = no such page.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-10 「profile的打開…我不要還有外邊框和間隔的 醜」, picked «Build it» on
    // the demo: the phone's profile grows from the top pill to the whole pane.
    FlagMeta {
        key: "profileFull",
        default: false,
        dev_default: false,
        label: "Phone: profile fills the screen",
        description: "On a phone, a chat's top pill grows into the profile across the whole \
                      screen, edge to edge — no ring, no shadow, no gap at the sides, top or \
                      bottom — instead of a panel as wide as the composer. The ✕ stays where \
                      Back is and the profile inside is unchanged. Wants pillOpen. Off = the \
                      panel, as before. The web keeps its panel either way.",
        owner: "ops",
        added: "2026-12",
        clients: &[Phone],
        server: NotRead,
    },
    // ops 12-13 「profile的打开(点击msglist的头像 点击profilepill 点击members的某一个)
    // 都要做成二级页面的样子 左上角是返回按钮 然后头像部分套一个玻璃层 需要清晰的二级链」
    // and 「web和appjs的phone layout都要改 然后动画也要调整成 chatlist <-> chat的那个
    // 动画」, picked A · Avatar in glass and Peek first on the demo.
    FlagMeta {
        key: "profilePages",
        default: false,
        dev_default: false,
        label: "Phone: profiles open as pages",
        description: "On a phone, and in the web's phone layout, every way into a profile pushes \
                      it as a page, the way a chat is pushed over the list: it comes in from the \
                      right as the page under it goes out to the left, edge to edge, on the chat \
                      strip's curve. The ways in: a chat's top pill, the ☰'s Media, Files, \
                      Members…, Profile on a face's peek or its long-press menu, a face in a \
                      thread, and a member in a group's profile, which opens as one more page. \
                      The page's top row is ‹ on glass at the left, the name and @handle · \
                      presence in the middle, the avatar in a glass disc at the right; ‹, a \
                      swipe from the left edge and Android back each go back one page. Off = \
                      the profile grows out of the top pill or flies from the face, and a member \
                      opens inside it with a second back button, as before. The iPad's split \
                      and the computer keep their panel either way.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-10 「我需要復刻desk邏輯到手機的 來統一效果」 then 「pdf img video web html
    // 都要desk 然後desk要有tabs切換頁 如chrome」, picked A · Grid: the phone's
    // browser grows into the computer's Desk.
    FlagMeta {
        key: "phoneDesk",
        default: false,
        dev_default: false,
        label: "Phone: Desk with tabs",
        description: "On a phone, what a chat opens goes to the Desk, full screen, as a tab: a \
                      PDF (Mafold's reader: the pages, pinch to zoom), the chat's pictures and \
                      clips (one tab per chat, swipe between them), a document (.html, .md, \
                      text, a spreadsheet), a link or a mini-app. The pill at the bottom says \
                      what is open and how many tabs there are; tap the count for every tab as \
                      a card (Chrome on the iPhone), swipe the pill for the tab before or \
                      after. ✕ puts the Desk away with its tabs kept, behind the chat list's \
                      \"N tabs\" pill; a tab closes from its card or ⋯ ▸ Close tab. Off = the \
                      viewers and the browser's Close / Minimize question, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Phone],
        server: NotRead,
    },
    // ops 12-08 「整个 garden 也撤」, B: 收藏 moves into Mafold before the garden goes.
    FlagMeta {
        key: "savedInMafold",
        default: false,
        dev_default: false,
        label: "收藏 kept by Mafold",
        description: "The Activity drawer's 收藏, its pinned spaces and 作品, and 收进园地, read and \
                      write Mafold's own rows (listSaved / savePin / listStars / starWork / \
                      listMyOutputs) instead of the garden site's Worker. What people kept in the \
                      garden is brought over at every api start. Off = the garden's Worker, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-07 「可能直接mafold.com/p (类似notion的 app.notion.com/p/ 这样的会好点)」,
    // picked /p/<id> and group members only: a doc in a group's Space has a
    // page of its own. The page and the api answer anyone; this is the way in.
    FlagMeta {
        key: "docPages",
        default: false,
        dev_default: false,
        label: "Group docs: Copy link opens the doc at mafold.com/p/<id>",
        description: "A file in a group's docs/ gets Copy link in its menu in the group's Space. \
                      The link opens the doc as a page of its own, drawn like a .md file in the \
                      viewer, for anyone in the group; anyone else is told it isn't theirs to \
                      read. The link keeps working when the file is renamed. Off = no Copy link.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-09 「要看到Page里面的这个样子」 / 「miniapp可以是放到 mafold.com/mdocs 而不是
    // 新写一个app」: a group's docs as pages (`.docs/mdocs-v1.md`). The page
    // answers anyone in the group; this is the way to it and the page look.
    FlagMeta {
        key: "mdocs",
        default: false,
        dev_default: false,
        label: "mdocs: your groups' docs as pages at mafold.com/mdocs",
        description: "mafold.com/mdocs lists the docs in the Spaces of your groups and opens one as \
                      a page: its cover, icon, title and properties, headings that fold, callouts, a \
                      table of contents, colored text, pictures kept in the Space, and galleries over \
                      a folder of pages (.base). A doc's link (/p/<id>) opens there too. A .mdoc or \
                      .md file opened elsewhere draws the same way. The phone app opens the \
                      same page from a group's Apps. Off = no mdocs, and a file draws as plain \
                      Markdown.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-12 「可以开始规划一下编辑功能了」, then «Saving + Edit as text» first
    // (`.docs/mdocs-edit-v1.md` step 1): a doc in mdocs edited as its text,
    // saved by itself and merged with everyone else's saves.
    FlagMeta {
        key: "mdocsEdit",
        default: false,
        dev_default: false,
        label: "mdocs: edit a doc (⋯ ▸ Edit as text)",
        description: "A doc open in mdocs gets ⋯ ▸ Edit as text: the file's text, with the page drawn \
                      beside it on a wide screen. It saves itself a moment after the typing stops, and \
                      when someone else saved in the meantime the two are merged line by line (where \
                      both changed the same lines, the text being typed wins and theirs is one tap \
                      away). An open doc follows everyone's saves either way. Off = no ⋯, docs only \
                      read in mdocs.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-28 («Pages + Writing», «Hide them»), `.docs/mdocs-pages-v1.md`:
    // Docs to work in — a page open to write on, and pages made, nested,
    // moved and thrown away in Docs itself.
    FlagMeta {
        key: "mdocsPages",
        default: false,
        dev_default: false,
        label: "mdocs: write on the page, and pages from the sidebar",
        description: "Docs on the web opens a page ready to type on (no Edit, no Done): Markdown tags are \
                      hidden, / adds a block, ⋮⋮ moves one, a bar formats selected words. The sidebar \
                      stays open when there is room and makes, renames, nests, moves, duplicates and \
                      deletes pages, with Favorites, Recent, Trash and the reader's own private pages. \
                      Needs mdocs. Off = Docs reads pages, and edits them from ⋯ (mdocsEdit).",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-08 「需要设定 stable 版本 … 增加 featureflag 以可以选择更新管线 stable / nightly」:
    // every web@ / app.js@ lands on nightly; stable moves only when someone
    // promotes a build in the admin portal (Releases). This picks the lane.
    // The api reads it for the phone's JS bundle (mafold-api bundle_update.rs:
    // appBundleCheck / appBundleDownload answer from that lane's manifest);
    // the web sets the `mf_lane` cookie from it, and mafold.com's Worker sends
    // a page with that cookie to the nightly Worker (mafold-web/worker.mjs).
    // The phone (ops 12-09 「appjs也需要」) says the lane in Settings ▸ Updates
    // and asks for a bundle the moment it flips (mafold-rn lib/releaseLane.ts).
    FlagMeta {
        key: "nightlyUpdates",
        default: false,
        dev_default: false,
        label: "Updates: nightly lane",
        description: "This account gets every web and phone (JS bundle) build as soon as it is \
                      released — the nightly lane — instead of the stable one, which moves only \
                      when a build is promoted in the admin portal (Releases). The web takes the \
                      other lane on its next load (the update pill offers it), the phone asks \
                      for a bundle the moment the flag flips and says the lane in Settings ▸ \
                      Updates; leaving nightly never downgrades a phone — it stays on its bundle \
                      until stable passes it. Off = stable.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-11 「我需要ipad的適配」 → «A · Split»: an iPad held upright gets the
    // chat list beside the chat, as Messages does, not a phone stretched across it.
    FlagMeta {
        key: "tabletSplit",
        default: false,
        dev_default: false,
        label: "Tablets: the list beside the chat from 700 pt",
        description: "A tablet held upright (an iPad is 744–834 pt wide) shows the chat list \
                      beside the chat, 320 wide, the way it already does in landscape (384), \
                      instead of one screen at a time stretched across it. There an app still \
                      fills the screen and a thread covers the chat: beside the chat they need \
                      a window 1024 wide. A window under 700 (beside another app) keeps the \
                      phone layout. Off = the list beside the chat from 1024 only, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Phone],
        server: NotRead,
    },
    // ops 12-09 「我需要优化个人主页的内容」 → Bento v6 → «Build it»: mafold.com/@handle
    // as a homepage. The page is drawn on the server, so the app hands the flag
    // to it in a cookie (mafold-web src/lib/pubFlags.ts), the way it hands the
    // lane its own.
    FlagMeta {
        key: "profileBento",
        default: false,
        dev_default: false,
        label: "Homepage: Bento at mafold.com/@handle",
        description: "A person's page at mafold.com/@handle opens on their cover, across the top \
                      of a phone (pull it down and it opens to 72% of the screen) or beside who \
                      they are on a computer, then tiles: their agents, apps and sites, and their \
                      posts, the latest one biggest. The page reads the flag from this browser \
                      once the app has been open in it. Off = the page as it was.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-16 «Desktop app + wide web», after the demo moments-rail-v2: on a
    // computer Moments folds the chat list into a rail, the bottom bar flying
    // into it (mafold-web chats/TabRail.tsx).
    FlagMeta {
        key: "momentsRail",
        default: false,
        dev_default: false,
        label: "Moments folds the chat list into a rail",
        description: "On a computer, opening Moments folds the chat list into a narrow rail at the \
                      window's left: the window lights, the way back to the list, your avatar \
                      (your own posts), then the M and the four tabs standing on end. The bar's \
                      M and tabs fly from the list's foot into the rail, and back when you leave \
                      Moments. Off = the list stays open beside Moments.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-12 「增加 mafold/latex 的card」, under harryou's shot of an agent's
    // report whose equations came out as raw TeX (`\[ u(\omega)=… \]` with the
    // backslashes the bubble's Markdown ate). From the demo ops picked the plate
    // look and Unicode for math inside a sentence; the card's notes say both.
    FlagMeta {
        key: "latexCard",
        default: false,
        dev_default: false,
        label: "Typeset equations (mafold/latex)",
        description: "Agents are offered mafold/latex: an equation's TeX in the card is typeset \
                      by KaTeX on a soft plate, with its TeX and a Copy button, and its notes \
                      tell them to write math inside a sentence as Unicode text (Mᵢ, ω), never \
                      $…$. Off = the card isn't offered; it still draws wherever someone writes it.",
        owner: "ops",
        added: "2026-12",
        clients: &[],
        server: ClosedWithoutRecord,
    },
    // ops 12-16 「wallet和settings都要壁纸适配」: the wallet and Settings stand on
    // the reader's chat wallpaper, as Moments has since 12-08, instead of
    // painting the page colour over it.
    FlagMeta {
        key: "wallpaperPages",
        default: false,
        dev_default: false,
        label: "Wallet and Settings on your wallpaper",
        description: "With a chat wallpaper, the wallet and Settings show it behind them, as \
                      Moments and the chats do: on a computer the window's picture (the chat \
                      list keeps standing on it beside them), on a phone the screen's. Their \
                      groups, wells and cards are the glass Moments' rows are on it; sheets and \
                      dialogs keep their own ground. Off = both paint the page colour, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-16 «+post 扩大到 profilepage 大小 … 头像 - tabs - send», then on the
    // demo: tools in a 40 px pill, avatar 36, one ⚙, «Post» as a word, ⚙ animates.
    // «同样优化原本输入框的全屏»: chat's full screen gets the same bottom row.
    FlagMeta {
        key: "postSheet",
        default: false,
        dev_default: false,
        label: "Moments + Post and chat full screen: one writing sheet",
        description: "+ Post opens a profile-sized sheet that is nearly all writing space: the \
                      text field fills it, and the last row is your avatar · the tools in a pill \
                      (blocks, list, table, link, attach, emoji) · ⚙ · Post. ⚙ holds who sees it, \
                      the link's expiry, the date and tags. Chat's full screen gets the same last \
                      row, its ⚙ picking Enter or ⌘ Enter to send there. Off = the old form with \
                      labelled sections and a Save bar, and the old full-screen row.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-16 「moments的评论 做回来 然后相当于底部增加一个输入框 样式和chat里面一致」:
    // comments, off for everyone since 10-04 (#661), come back one reader at a
    // time. The api reads it for the caller: who may comment, who reads a
    // thread, whose posts carry a count, whose author is told.
    FlagMeta {
        key: "momentComments",
        default: false,
        dev_default: false,
        label: "Moments: comments",
        description: "A post opened in Moments shows its comments under it and a box at the bottom                       to write one, drawn like a chat's; the feed shows each post's count. The                       comments written before they were turned off (10-04) are all still there.                       Without it a reader sees no comments, no count, and can't write one; a post's                       author without it isn't told of new ones. Share cards never carry a count.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: ClosedWithoutRecord,
    },
    // ops 12-17 «@mafold/harness … 用ts来拼一个完整的harness 能借力原本rust基建的»:
    // a Mafold Harness agent whose working folder has `mafold.harness.ts` runs
    // that loop instead of the built-in one, on the same fuel, tools, session
    // and cards (mafold-harness `bridge.rs`). Read by the daemon as the bot.
    FlagMeta {
        key: "tsHarness",
        default: false,
        dev_default: false,
        label: "Agents: a Mafold Harness loop written in TypeScript",
        description: "An agent on Mafold Harness whose working folder has a `mafold.harness.ts` \
                      (or .mts/.js/.mjs) runs that file's loop, written with `@mafold/harness`, \
                      instead of the built-in one — on the same model fuel, tools, session and \
                      cards. The file is read again each turn. Its plugins (its own, or npm \
                      packages the daemon fetches) are listed in the agent's Settings ▸ Plugins \
                      on the web, each switched on or off. Off = the file is ignored and the \
                      built-in loop runs, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon, Web],
        server: NotRead,
    },
    // ops 12-16 «Build parity»: sylvia's Carfold (Mafold Harness on her
    // ChatGPT plan) drew an hourglass card in SVG where ChatGPT painted one —
    // a Cloud agent on a Codex connection has `imagegen`, the Codex harness
    // has Codex's own, this runtime had none. Read by the daemon as the bot.
    FlagMeta {
        key: "harnessImagegen",
        default: false,
        dev_default: false,
        label: "Agents: Mafold Harness on a ChatGPT plan paints pictures",
        description: "An agent running Mafold Harness on its owner's ChatGPT Codex plan gets \
                      `imagegen`: a picture painted with gpt-image-2 on that same plan, kept in \
                      its working folder and attached to the reply, as a Cloud agent on a Codex \
                      connection already does. Owner's circle only. Off = no picture tool, as \
                      before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: NotRead,
    },
    // ops 12-31 «mafoldharness的subagent支持如何了» ⇒ «#2416 first», then this.
    // Read by the daemon and the api as the agent.
    FlagMeta {
        key: "harnessSubagents",
        default: false,
        dev_default: false,
        label: "Agents: Mafold Harness has subagents",
        description: "An agent on Mafold Harness gets `Agent`: it hands a task to a subagent, which \
                      works in a context of its own and returns its conclusion, several at the \
                      same time. On its owner's computer they have the computer's tools; on Mafold \
                      Cloud only what looks things up. Same model, same bill as the reply. Never \
                      on a guest's turn on a computer. Off = no such tool, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Daemon],
        server: ClosedWithoutRecord,
    },
    // ops 12-16 «优化一下new agent的流程», then on the demo: a modal like onboarding
    // V2's that the ＋ menu grows into, «Make an agent» on the left with the
    // username editable, the brain on the right, Create at the bottom left (the
    // phone's at the very end).
    FlagMeta {
        key: "newAgentModal",
        default: false,
        dev_default: false,
        label: "New Agent: one sheet, nothing made until Create",
        description: "New Agent opens a sheet (the ＋ menu grows into it on a computer) with \
                      the whole agent on one page: its face, name (optional) and username, a \
                      preview of how it talks, and where its brain runs with the runtime, \
                      sign-in and model below it. Your computer that already runs agents is \
                      picked, else Mafold Cloud. Create makes it, brain and all, and opens its \
                      chat. Off = New Agent makes @you:new-ai-with-nobrain and sets it up in its \
                      chat (NoBrain).",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // ops 12-30 «locallogin和connections 需要打通», «Tiles (Recommended)» on the
    // demo, then «harness后续全部都默认 Mafold Harness 中间的二选一选项可以去掉了».
    FlagMeta {
        key: "loginList",
        default: false,
        dev_default: false,
        label: "One list of logins and keys",
        description: "How an agent signs in is one list of what you really have: the wallet, \
                      the Claude and Codex logins on your computers, the ones in Connections and \
                      your keys. New Agent shows them as tiles and no longer asks for a runtime \
                      (Mafold Harness always runs it); an agent's settings gain Runs on, Signs \
                      in with and Model; Connections shows the logins on your computers under \
                      Claude Code and Codex. Off = New Agent's four kinds of sign-in, settings \
                      with only the username and token, Connections without those logins.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // A Taiwan user via ops 12-19: «进群只显示最新消息，不会自动落到上次看的位置，
    // 只能手动往上滑… 像 Telegram / WeChat 那样才算正常». A chat with unread
    // messages opens at the first of them under an «Unread messages» band
    // (client-shared/unreadAnchor.ts), the way Telegram opens one.
    FlagMeta {
        key: "openAtUnread",
        default: false,
        dev_default: false,
        label: "Chats open at the first unread message",
        description: "A chat or channel with unread messages opens at the first of them, \
                      under an Unread messages band, instead of at the newest; one that is \
                      all read opens at the newest as before. Off = every chat opens at the \
                      newest message.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // The phone's copy of a clip (owner 12-18 «应该有个压缩版… With video too»):
    // a picked clip is re-encoded to 720 on its short side, ~2 Mbit/s, before it
    // goes up, the way Telegram sends one. Needs the binary's encoder
    // (MafoldMedia.shrinkVideo); an app without it sends as picked.
    FlagMeta {
        key: "videoSmall",
        default: false,
        dev_default: false,
        label: "Clips: send a 720p copy",
        description: "On the phone, a clip of 2 MB or more goes up re-encoded to 720 on its short \
                      side (~2 Mbit/s) — a 9 s 4K clip goes from 42 MB to about 1.5 MB — and \
                      \"Original\" sends it as picked. Needs app 1.1.29 or later. Off = clips go \
                      up as picked, as before.",
        owner: "ops",
        added: "2026-12",
        clients: &[Phone],
        server: NotRead,
    },
    // ops 12-19 «直接 api/createRoom 然后更新即可 … 一个全局的 room id»: a room is
    // a global id holding card-state items (`.docs/rooms-v1.md`), shared across
    // chats, cards and agents without an app backend. Read by the api as the
    // caller (createRoom); a room once made keeps working for whoever is on it.
    FlagMeta {
        key: "rooms",
        default: false,
        dev_default: false,
        label: "Rooms: a shared state with its own id",
        description: "Lets an account make a room (`createRoom`): an id anyone on its read list \
                      reads and anyone on its write list writes, from any chat, card or agent, \
                      with the same items, lists and revisions as a card's state. A card whose \
                      tag names rooms (`room=\"<id>\"`) reads and writes them for its reader, \
                      and an html card's page gets `mafold.room(id)`. Off = createRoom is \
                      refused and cards see no rooms; rooms already made keep working.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: ClosedWithoutRecord,
    },
    // A Taiwan tester (ops 12-19 «Read position 和 zh-Hant»): the interface in
    // Taiwan's Traditional Chinese, with Taiwan's own words (軟體, 專案, 訊息),
    // not Simplified run through a character converter.
    FlagMeta {
        key: "zhHant",
        default: false,
        dev_default: false,
        label: "Language: 繁體中文",
        description: "Settings ▸ Language offers 繁體中文 next to 简体中文 and English. \
                      Picked, the app speaks Taiwan's words (軟體, 專案, 訊息, 帳號), text is set \
                      in the Traditional Chinese fonts (PingFang TC, Noto Sans TC), and a card \
                      without Traditional strings shows its Simplified ones, never English. A \
                      Traditional Chinese device still starts a new account in 简体中文. Off = \
                      the choice isn't offered; someone who already picked it keeps it.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-23 (#圆角改 squircle 规划)「几乎所有圆角矩形的圆角用上squircle」;
    // pills 「轻」, round buttons 「保持圆形」, one-line messages 「要像现在一样」.
    FlagMeta {
        key: "squircleCorners",
        default: false,
        dev_default: false,
        label: "Squircle corners",
        description: "Rounded rectangles — cards, buttons, sheets, pictures, message bubbles — \
                      are drawn with macOS's continuous corner instead of a plain circle arc, \
                      the radius made larger so each looks the size it was. Pills, search \
                      bars, circles and one-line messages keep the shape they have. Needs \
                      Chrome 139 or Safari 27.3: anywhere older the corners stay as they \
                      are, as they do with this off.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 12-24 in DEV #Contacts 设计: «我在考虑把底部的wallet换成contacts», then
    // «A–Z» and «Their page» of the demo's three layouts and two taps.
    FlagMeta {
        key: "contactsTab",
        default: false,
        dev_default: false,
        label: "Contacts on the bottom bar",
        description: "The bottom bar's Wallet becomes Contacts: everyone you've both messaged, \
                      people and agents in one A to Z list with letters down the side, All or \
                      Online, and the header's search over it. A tap opens their page, which \
                      also lists the agents of theirs you know and the groups you share. Almost \
                      nobody in it yet: people from your groups and ways to find someone. \
                      Wallet stays in the menu under your name, with its balance; Contacts \
                      leaves that menu. Off = Wallet on the bar, Contacts a sheet.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web, Phone],
        server: NotRead,
    },
    // ops 12-20 (#应用内浏览器重设计): opening a site, a file or a chat's app
    // slides the whole window right to left into its tabs — the list column
    // narrows to the tabs (Dia's vertical tabs, in tab groups drawn as stacks),
    // the wallpaper gives way to a canvas of the accent, the tab fills the rest.
    FlagMeta {
        key: "tabMode",
        default: false,
        dev_default: false,
        label: "Tabs: the window slides into its tabs",
        description: "Desktop: a site, a file or a chat's app opened slides the whole window right \
                      to left — the chat list narrows to the open tabs (tab groups drawn as \
                      stacks, rows half a chat row tall) under a strip of whose tabs they are \
                      (you, and each of your agents using a tab), the wallpaper gives way to a \
                      canvas of your accent colour, and the tab fills the rest. Back at the \
                      column's foot slides it back, the tabs still running. Off = the page of \
                      tabs stands beside the chat, or in its own Desk window.",
        owner: "ops",
        added: "2026-12",
        clients: &[Web],
        server: NotRead,
    },
    // ops 2027-01-01 「右上角的 > Open 换成 > Side 和 > Full 对应inapp 和 fullscreen」
    // (the demo: 「真舒服 就这样」, tabs in Full in the column). With tabMode.
    FlagMeta {
        key: "pageSide",
        default: false,
        dev_default: true,
        label: "Tabs: Side and Full",
        description: "Desktop, with tabMode and browserHead: the page of open tabs has Side | Full \
                      at the end of its bar, in the place of Open. Side stands it beside the chat \
                      with the tabs on top, Full is the window in its tabs; it flies between the \
                      two, and the last pick is kept. Opening a page in the default browser stays \
                      in the tab's right-click menu. Off = always Full, with Open.",
        owner: "ops",
        added: "2027-01",
        clients: &[Web],
        server: NotRead,
    },
];

pub fn meta(key: &str) -> Option<&'static FlagMeta> {
    KNOWN_FLAGS.iter().find(|m| m.key == key)
}

/// What the api decides for `key` when it has no record: open only for a flag
/// registered as [`FlagServer::OpenWithoutRecord`]. Anything else — closed,
/// client-only, or not registered at all (an official bot's `launch_flag`
/// nobody added here) — stays shut.
pub fn server_default(key: &str) -> bool {
    meta(key).is_some_and(|m| m.server == OpenWithoutRecord)
}

/// A key the api gates on, checked at compile time: put every server-side
/// flag key in a `const` through this, and a key that isn't in
/// [`KNOWN_FLAGS`] — or is registered as client-only — fails the build.
///
/// ```ignore
/// pub const FLAG: &str = mafold_types::flags::server_key("topups");
/// ```
pub const fn server_key(key: &'static str) -> &'static str {
    let mut i = 0;
    while i < KNOWN_FLAGS.len() {
        let m = &KNOWN_FLAGS[i];
        if same(m.key, key) {
            if matches!(m.server, NotRead) {
                panic!("this flag is registered as client-only (`server: NotRead`) — the api reads it, so say what it means without a record");
            }
            return key;
        }
        i += 1;
    }
    panic!("the api reads a flag that isn't in KNOWN_FLAGS (mafold-types/src/flags.rs) — register it");
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_tabs_ship_dark_and_separately() {
        // Two keys, so the 电脑 tab (phase one) never waits on the 回报 tab
        // (phase two); off in production until the owner opens them, on in dev
        // so dev accounts see what's being built; read by both panels.
        for k in ["activityComputer", "activityReport"] {
            let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
            assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
            assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
            assert_eq!(m.server, NotRead, "{k}: gates the panel only");
            assert!(!server_default(k), "{k}: nothing server-side opens without a record");
        }
    }

    #[test]
    fn modal_morph_ships_dark_on_web() {
        // Off everywhere until ops turns it on for someone, dev included: every
        // Modal on the web moves differently, and the phone's centred sheets.
        let m = meta("modalMorph").expect("modalMorph registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web, Phone], "the web and the phone read it");
        assert_eq!(m.server, NotRead, "only how the page moves");
        assert!(!server_default("modalMorph"), "nothing server-side opens without a record");
    }

    #[test]
    fn activity_drawer_ships_dark_on_web() {
        // Off everywhere until ops turns it on for someone, dev included: it
        // changes where the Activity Center opens. Only the web reads it.
        let m = meta("activityDrawer").expect("activityDrawer registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web], "the web reads it");
        assert_eq!(m.server, NotRead, "gates the page only");
        assert!(!server_default("activityDrawer"), "nothing server-side opens without a record");
    }

    #[test]
    fn usd_wallet_ships_dark_everywhere() {
        // It takes Transfer and Convert off the wallet page: off until ops
        // turns it on for someone, dev included. Redeeming a code asks it.
        let m = meta("usdWallet").expect("usdWallet registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web, Phone], "web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "the api redeems codes only where it's on");
        assert!(!server_default("usdWallet"), "nothing server-side opens without a record");
    }

    #[test]
    fn html_page_fullscreen_ships_dark_everywhere() {
        // It takes the app's full-screen button off every html card already
        // sent: off until ops turns it on for someone, dev included. Both
        // clients draw the card; nothing server-side reads it.
        let m = meta("htmlPageFullscreen").expect("htmlPageFullscreen registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web, Phone], "web and phone read it");
        assert_eq!(m.server, NotRead, "gates the card's frame only");
        assert!(!server_default("htmlPageFullscreen"), "nothing server-side opens without a record");
    }

    #[test]
    fn cards_mds_ships_dark_everywhere() {
        // It redraws the most-seen cards in every chat: off until ops turns it
        // on for someone, dev included. Both hosts hand it to cards through the
        // theme; nothing server-side reads it.
        let m = meta("cardsMds").expect("cardsMds registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web, Phone], "web and phone read it");
        assert_eq!(m.server, NotRead, "only the cards' look");
        assert!(!server_default("cardsMds"), "nothing server-side opens without a record");
    }

    #[test]
    fn header_menu_ships_dark_everywhere() {
        // It takes the app icons out of every chat's header: off until ops
        // turns it on for someone, dev included. Only the web draws it so far;
        // nothing server-side reads it.
        let m = meta("headerMenu").expect("headerMenu registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Web], "the web reads it");
        assert_eq!(m.server, NotRead, "only the header's corner");
        assert!(!server_default("headerMenu"), "nothing server-side opens without a record");
    }

    #[test]
    fn header_menu_phone_ships_dark_everywhere() {
        // The phone's ☰: off until ops turns it on for someone, dev included,
        // whatever headerMenu says on the web. Only the phone reads it.
        let m = meta("headerMenuPhone").expect("headerMenuPhone registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Phone], "the phone reads it");
        assert_eq!(m.server, NotRead, "only the header's corner");
        assert!(!server_default("headerMenuPhone"), "nothing server-side opens without a record");
    }

    #[test]
    fn activity_drawer_phone_ships_dark_everywhere() {
        // The phone's drawer: off until ops turns it on for someone, dev
        // included, whatever activityDrawer says on the web. Only the phone reads it.
        let m = meta("activityDrawerPhone").expect("activityDrawerPhone registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert_eq!(m.clients, &[Phone], "the phone reads it");
        assert_eq!(m.server, NotRead, "only the bottom bar's M");
        assert!(!server_default("activityDrawerPhone"), "nothing server-side opens without a record");
    }

    #[test]
    fn new_agent_in_three_steps_ships_dark() {
        // It replaces New Agent for everyone: off in production until ops says
        // ship to all, on in dev; read by both clients, nothing server-side.
        let m = meta("newAgentFlow").expect("newAgentFlow registered");
        assert!(!m.default && m.dev_default, "off in production, on in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "web and phone read it");
        assert_eq!(m.server, NotRead, "gates the clients only");
        assert!(!server_default("newAgentFlow"), "nothing server-side opens without a record");
    }

    #[test]
    fn moments_friends_ships_dark() {
        // Friends only reaches fewer people than public, but who counts as a
        // friend is still being settled: opened account by account, never by a
        // missing record.
        let m = meta("momentsFriends").expect("momentsFriends registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord);
        assert!(!server_default("momentsFriends"));
    }

    #[test]
    fn moments_window_ships_dark_on_its_own() {
        // Pinning and "how far back" open without Friends only: account by
        // account, never by a missing record.
        let m = meta("momentsWindow").expect("momentsWindow registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord);
        assert!(!server_default("momentsWindow"));
    }

    #[test]
    fn mafold_setting_up_your_first_ai_is_shut_without_a_record() {
        // A new way to make an agent that spends the person's wallet: opened on
        // purpose, account by account, never by a missing record.
        let m = meta("onboardingAgent").expect("onboardingAgent registered");
        assert!(!m.default && !m.dev_default);
        assert!(m.clients.is_empty(), "the api decides; no client reads it");
        assert_eq!(m.server, ClosedWithoutRecord);
        assert!(!server_default("onboardingAgent"));
        assert_eq!(server_key("onboardingAgent"), "onboardingAgent");
    }

    #[test]
    fn bubble_motion_ships_dark_and_only_clients_read_it() {
        let m = meta("bubbleMotion").expect("bubbleMotion registered");
        assert!(!m.default && !m.dev_default, "off until a record opens it");
        assert_eq!(m.clients, &[Web, Phone]);
        assert_eq!(m.server, NotRead);
    }

    #[test]
    fn chat_link_cards_ship_dark() {
        let m = meta("chatLinkCards").expect("chatLinkCards registered");
        assert!(!m.default, "off in production until a record opens it");
        assert_eq!(m.clients, &[Web, Phone]);
        assert_eq!(m.server, ClosedWithoutRecord, "resolvePage and sendMessage read it");
        assert!(!server_default("chatLinkCards"));
    }

    #[test]
    fn one_consent_card_is_shut_without_a_record() {
        // It changes how every grant is asked for and answered: opened on
        // purpose, account by account.
        let m = meta("consentV2").expect("consentV2 registered");
        assert!(!m.default && !m.dev_default);
        assert!(m.clients.is_empty(), "the api decides; no client reads it");
        assert_eq!(m.server, ClosedWithoutRecord);
        assert!(!server_default("consentV2"));
        assert_eq!(server_key("consentV2"), "consentV2");
    }

    #[test]
    fn new_friends_card_ships_dark_everywhere() {
        // Off in production until ops opens it, and off in dev builds too:
        // the api reads it (it opens the card's one mark), and a dev client
        // drawing a card the dev api won't let it close would be a lie.
        let m = meta("newFriends").expect("newFriends registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev builds");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "web and phone draw it");
        assert_eq!(m.server, ClosedWithoutRecord, "the api keeps its mark shut without a record");
        assert!(!server_default("newFriends"));
        assert_eq!(server_key("newFriends"), "newFriends");
    }

    #[test]
    fn search_console_on_sites_ships_dark_everywhere() {
        // Nothing answers the file until the sites Worker that does is out, so
        // it stays shut until ops opens it, dev builds included: a dev client
        // drawing a field the dev api refuses to save would be a lie.
        let m = meta("siteSearchConsole").expect("siteSearchConsole registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev builds");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "web and phone draw the field");
        assert_eq!(m.server, ClosedWithoutRecord, "the api refuses to save without a record");
        assert!(!server_default("siteSearchConsole"));
        assert_eq!(server_key("siteSearchConsole"), "siteSearchConsole");
    }

    #[test]
    fn a_sites_page_sections_ship_dark_and_separately() {
        // Each stands on something released apart from the api (the sites
        // Worker, the zone's setup, Mafold's Search Console), so each opens on
        // its own, dev builds included. The api reads them; no client does.
        for key in ["siteStats", "siteDomains", "siteSearch", "siteNames"] {
            let m = meta(key).unwrap_or_else(|| panic!("{key} registered"));
            assert!(!m.default && !m.dev_default, "{key}: off in production and in dev builds");
            assert!(m.clients.is_empty(), "{key}: listSites says what a page shows");
            assert_eq!(m.server, ClosedWithoutRecord, "{key}: the api refuses without a record");
            assert!(!server_default(key));
            assert_eq!(server_key(key), key);
        }
    }

    #[test]
    fn the_example_space_ships_dark_and_only_the_api_reads_it() {
        let m = meta("spaceExample").expect("spaceExample registered");
        assert!(!m.default && !m.dev_default, "off in production and in dev builds");
        assert!(m.clients.is_empty(), "listSites says whether there is an example");
        assert_eq!(m.server, ClosedWithoutRecord);
        assert!(!server_default("spaceExample"));
        assert_eq!(server_key("spaceExample"), "spaceExample");
    }

    #[test]
    fn update_pill_and_boot_curtain_ship_dark_and_separately() {
        // Two keys, so the loading screen (seen on every open) can go out
        // without the pill and the pill without it; off in production until
        // the owner opens them, on in dev; read by web (which the desktop app
        // loads) and phone. Nothing on the server waits on either.
        for k in ["updatePill", "bootCurtain"] {
            let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
            assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
            assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
            assert_eq!(m.server, NotRead, "{k}: read by the clients only");
            assert!(!server_default(k), "{k}: nothing server-side opens without a record");
        }
    }

    #[test]
    fn update_pill_preview_ships_dark_beside_the_pill() {
        // 更新胶囊的「预览」行(更新胶囊 PV):只给要试胶囊的号开 —— 生产关;dev 开,开发包、dev 环境
        // 天然看得到(原来计划里「设置 ▸ 开发者」的演示行由它替代,不另做)。网页(桌面壳加载的就是
        // 它)和手机都读,服务端不看。登记紧跟 updatePill / bootCurtain,写法同它们。
        let k = "updatePillPreview";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, NotRead, "{k}: read by the clients only");
        assert!(!server_default(k), "{k}: nothing server-side opens without a record");
        assert_eq!((m.owner, m.added), ("ops", "2026-10"), "{k}: owner and month");
        let at = |key: &str| KNOWN_FLAGS.iter().position(|f| f.key == key);
        assert_eq!(at(k), at("bootCurtain").map(|i| i + 1), "{k}: registered right after updatePill / bootCurtain");
    }

    #[test]
    fn in_app_browser_ships_dark_on_web() {
        // ops 11-03: a link is a tab on the app page of the desktop app, whose
        // page is the web's. Production off until it is turned on for someone.
        let k = "inAppBrowser";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert_eq!(m.clients, &[Web], "{k}: only the web reads it");
        assert_eq!(m.server, NotRead, "{k}: read by the client only");
        assert_eq!((m.owner, m.added), ("ops", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn app_beside_ships_dark_on_web_and_phone() {
        // ops 11-02: an app opens beside the chat instead of asking Full / Split.
        // Production off until it is turned on for someone; dev builds see it.
        let k = "appBeside";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, NotRead, "{k}: read by the clients only");
        assert_eq!((m.owner, m.added), ("ops", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn avatar_halo_ships_dark_on_web() {
        // linsky 11-17: the own-colour ring round an avatar being chosen.
        // Production off until it is turned on for someone; dev builds see it.
        let k = "avatarHalo";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert_eq!(m.clients, &[Web], "{k}: only the web reads it");
        assert_eq!(m.server, NotRead, "{k}: read by the client only");
        assert_eq!((m.owner, m.added), ("linsky", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn drawer_drag_ships_dark_on_web() {
        // linsky 11-18: drag the drawer's cards into a chat, behind a confirm.
        let k = "drawerDrag";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert_eq!(m.clients, &[Web], "{k}: only the web reads it");
        assert_eq!(m.server, NotRead, "{k}: read by the client only");
        assert_eq!((m.owner, m.added), ("linsky", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn share_card_ships_dark_on_web_and_phone() {
        // linsky 11-19 / opsdu 11-20: the QR button's share card, and Premium as
        // a Settings page of its own on the phone layout.
        let k = "shareCard";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert_eq!(m.clients, &[Web, Phone], "{k}: web and phone read it");
        assert_eq!(m.server, NotRead, "{k}: read by the clients only");
        assert_eq!((m.owner, m.added), ("linsky", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn harness_memory_ships_dark_and_the_api_keeps_it_shut() {
        // ops 11-22: notes, worklog and summary for Mafold Harness, "flag on
        // for you first" — off everywhere, dev included, until a record opens it.
        let k = "harnessMemory";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off in production and in dev");
        assert_eq!(m.clients, &[Web, Phone], "{k}: the Memory page on web and the phone");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates memory on it, shut without a record");
        assert_eq!((m.owner, m.added), ("ops", "2026-11"), "{k}: owner and month");
    }

    #[test]
    fn dm_privacy_is_a_server_gate_that_ships_dark() {
        // The api enforces a stored setting only where this resolves on, so
        // with no record nothing is enforced and nothing is offered.
        let k = "dmPrivacy";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn connections_page_is_a_server_gate_that_ships_dark() {
        // The page's two new routes answer only where this resolves on.
        let k = "connectionsPage";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && m.dev_default, "{k}: off in production, on in dev");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn wallet_on_computers_is_a_server_gate_that_ships_dark() {
        // createBot and mintReplyKey read it on the owner; dev too stays off
        // until a record opens it, since a dev wallet call spends a real seat.
        let k = "walletOnComputers";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn opencode_go_is_a_server_gate_that_ships_dark() {
        // createBot and listHarnessHosts read it on the owner; dev stays off
        // too until a record opens it for someone.
        let k = "openCodeGo";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn harness_on_claude_is_a_server_gate_that_ships_dark() {
        // createBot reads it on the owner; dev stays off too until a record
        // opens it, since a turn on it spends a real Claude plan.
        let k = "harnessOnClaude";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn own_key_on_computers_is_a_server_gate_that_ships_dark() {
        // createBot and openModelKey read it on the owner; the panel learns it
        // from the api's `gates` answer, not from a client registry. Dev stays
        // off too until a record opens it.
        let k = "ownKeyOnComputers";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.is_empty(), "{k}: only the api reads it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn harness_on_codex_is_a_server_gate_that_ships_dark() {
        // createBot, listHarnessHosts and New Agent's `gates` read it on the
        // owner; dev stays off too until a record opens it, since a turn on it
        // spends a real ChatGPT plan.
        let k = "harnessOnCodex";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.is_empty(), "{k}: the panel hears it from the api");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn usage_model_switch_is_a_server_gate_no_client_reads() {
        // The card learns it from the api's answer to `model|menu`; a client
        // resolving it would be a second source that can disagree.
        let k = "usageModelSwitch";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.is_empty(), "{k}: only the api reads it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn forum_everywhere_is_a_server_gate_that_ships_dark() {
        // createChannel turns a chat into a forum only where this resolves on;
        // a dev build doesn't show the pill everywhere while dev's server
        // still says "not a forum".
        let k = "forumEverywhere";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert!(m.clients.contains(&Daemon), "{k}: the daemon words its agents' channel advice on it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn wallet_v2_ships_dark_on_both_clients() {
        // ops 10-29: "Build it behind a flag". Off everywhere, dev included,
        // until a record opens it for named accounts; the server sends the
        // payment link (`funds`) to every client either way.
        let k = "walletV2";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert!(m.clients.contains(&Web) && m.clients.contains(&Phone), "{k}: web and phone read it");
        assert_eq!(m.server, NotRead, "{k}: gates the page only");
        assert!(!server_default(k), "{k}: nothing server-side opens without a record");
    }

    #[test]
    fn mailbox_is_a_server_gate_that_ships_dark() {
        // Who gets whose mail is the mapping's and the ACL's to decide; the
        // flag only hides it — and with no record it hides it from everyone,
        // dev included, until ops opens it account by account.
        let k = "mailbox";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert_eq!(m.clients, &[Daemon], "{k}: the daemon words its agents' tool list on it; web and phone see only cards");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn draft_move_is_read_by_whoever_moves_the_reply_and_ships_dark() {
        // The daemon moves its agents' replies on it and the api its hosted
        // agents'; the apps glide a moved row on it (a move itself lands
        // either way).
        let k = "draftMove";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert_eq!(m.clients, &[Web, Phone, Daemon]);
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the hosted kernel moves on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn py_sandbox_is_a_server_gate_that_ships_dark() {
        // The api runs code only for agents whose owner has it; the daemon
        // tells its agent about `mafold sandbox` on the same answer, so an
        // agent is never told of a tool the api would refuse it.
        let k = "pySandbox";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: off until a record opens it, dev included");
        assert_eq!(m.clients, &[Daemon], "{k}: the daemon words its agents' prompt on it; no screen reads it");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api gates on it");
        assert!(!server_default(k), "{k}: shut without a record");
        assert_eq!(server_key(k), k);
    }

    /// What the api acts on in this file, one line per flag it gates on.
    /// The api image's fingerprint (scripts/release/image-fingerprint.sh)
    /// leaves this file out and reads `flags-server.lock` instead, so a flag
    /// only clients read ships with its client, never with an api@ (ops 12-07).
    /// Anything that changes what the api does here must change the lock too.
    fn server_lock() -> String {
        let mut out = String::from("# Written by `cd mafold-types && FIX_FLAGS_LOCK=1 cargo test server_lock`. Do not edit.\n");
        for m in KNOWN_FLAGS.iter().filter(|m| m.server != NotRead) {
            out += &format!("{} {}\n", m.key, if m.server == OpenWithoutRecord { "open" } else { "closed" });
        }
        out
    }

    #[test]
    fn server_lock_matches_the_registry() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/flags-server.lock");
        if std::env::var_os("FIX_FLAGS_LOCK").is_some() {
            std::fs::write(path, server_lock()).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(path).unwrap_or_default(),
            server_lock(),
            "a flag the api reads changed: run `cd mafold-types && FIX_FLAGS_LOCK=1 cargo test server_lock` \
             and commit mafold-types/flags-server.lock (the api image is built from it, not from this file)"
        );
    }

    #[test]
    fn keys_are_unique_and_described() {
        for (i, m) in KNOWN_FLAGS.iter().enumerate() {
            assert!(KNOWN_FLAGS[..i].iter().all(|o| o.key != m.key), "{} twice", m.key);
            assert!(!m.label.is_empty() && !m.description.is_empty() && !m.owner.is_empty(), "{}", m.key);
            assert!(m.added.len() == 7 && m.added.as_bytes()[4] == b'-', "{}: added is yyyy-mm", m.key);
            // A flag nobody reads has no business here.
            assert!(!m.clients.is_empty() || m.server != NotRead, "{} is read by nobody", m.key);
        }
    }

    #[test]
    fn an_absent_record_opens_only_what_says_so() {
        assert!(server_default("gardenApps"));
        assert!(server_default("premiumSales"));
        assert!(!server_default("topups"));
        assert!(!server_default("modelBot:gemini"));
        assert!(!server_default("showIds"), "client-only");
        assert!(!server_default("modelBot:someone-new"), "unregistered ⇒ shut");
    }

    #[test]
    fn server_key_is_the_key() {
        const K: &str = server_key("inlineMedia");
        assert_eq!(K, "inlineMedia");
    }

    /// The release lane (ops 12-08): nobody is on nightly until a record puts
    /// them there — the api answers the phone's bundle check from stable for
    /// everyone else, the web sets its lane cookie from the same key, and the
    /// phone shows it and asks again when it flips (ops 12-09).
    #[test]
    fn the_nightly_lane_is_shut_without_a_record() {
        let k = "nightlyUpdates";
        let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
        assert!(!m.default && !m.dev_default, "{k}: stable unless someone is put on nightly, dev included");
        assert_eq!(m.clients, &[Web, Phone], "{k}: the web sets its lane cookie from it, the phone shows it and asks on a flip");
        assert_eq!(m.server, ClosedWithoutRecord, "{k}: the api picks the bundle lane on it");
        assert!(!server_default(k), "{k}: stable without a record");
        assert_eq!(server_key(k), k);
    }

    #[test]
    fn light_sticker_copies_ship_dark_and_the_web_keeps_them() {
        let m = meta("stickerTiles").expect("stickerTiles registered");
        assert!(!m.default && !m.dev_default, "on for someone first");
        assert_eq!(m.clients, &[Web], "any client draws a copy the api lists; the web also keeps it (stickerStore.ts)");
        assert_eq!(m.server, ClosedWithoutRecord, "the api makes and lists copies only where it's on");
    }

    #[test]
    fn the_send_flight_from_the_tap_ships_dark_and_only_the_phone_reads_it() {
        let m = meta("sendFlightTap").expect("sendFlightTap registered");
        assert!(!m.default && !m.dev_default, "seen on the simulator only: on for someone first");
        assert_eq!(m.clients, &[Phone]);
        assert_eq!(m.server, NotRead);
    }

    #[test]
    fn profile_pages_ship_dark_and_both_phone_layouts_read_them() {
        let m = meta("profilePages").expect("profilePages registered");
        assert!(!m.default && !m.dev_default, "unseen on a device: on for someone first");
        assert_eq!(m.clients, &[Web, Phone], "the app's phone layout and the web's both push the page");
        assert_eq!(m.server, NotRead);
    }

    #[test]
    fn the_phone_desk_and_full_profile_ship_dark_and_only_the_phone_reads_them() {
        for k in ["phoneDesk", "profileFull"] {
            let m = meta(k).unwrap_or_else(|| panic!("{k} registered"));
            assert!(!m.default && !m.dev_default, "{k}: unseen on a device, on for someone first");
            assert_eq!(m.clients, &[Phone], "{k}: the web has its own Desk and panel");
            assert_eq!(m.server, NotRead);
        }
    }

    #[test]
    fn the_phone_send_flight_ships_dark_and_only_the_phone_reads_it() {
        let m = meta("sendFlightPhone").expect("sendFlightPhone registered");
        assert!(!m.default && !m.dev_default, "unseen on a device: on for someone first");
        assert_eq!(m.clients, &[Phone], "web flies every send already");
        assert_eq!(m.server, NotRead);
    }
}
