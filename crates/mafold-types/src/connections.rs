//! Connections — the user's own credentials at third-party platforms, synced
//! through Mafold as **ciphertext the server cannot open**.
//!
//! The plaintext is only ever assembled on **your own
//! machines**, because the things that read it — a Claude Code harness, a Codex
//! harness, a local MCP server — run there. The server's whole job is to be a
//! synchronizing box of opaque bytes, so that linking an account once makes it
//! available to every daemon you run without ever making it available to us.
//!
//! Consequently **nothing in this file, and nothing in `mafold-api`, performs
//! encryption**. Sealing and opening live in `mafold-cli`'s vault module, on the
//! device that owns a key. If you ever find yourself needing a `Sealer` here to
//! make a feature work, the feature is asking the server to read a connection
//! and the answer is no.
//!
//! What the server *does* see is stated plainly in [`ConnectionMeta`]: a name, a
//! provider id, and a short human label. That leak is deliberate — it is what
//! makes `mafold connection list` readable — and it is the entire budget.

use serde::{Deserialize, Serialize};

// MARK: - Provider registry

/// How a provider is authenticated. Drives what `mafold connection add` asks
/// for, never how the bytes are stored — every provider's secret ends up in the
/// same sealed blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// A long-lived key the user pastes (or we lift from the environment).
    ApiKey,
    /// A token bag produced by an OAuth login the harness already performed;
    /// we import it rather than re-implementing someone else's login.
    OAuth,
    /// The vendor has no OAuth and no key a person could mint without its
    /// website, only its own sign-in: account, password, then its second
    /// factor (Apple Developer, ops 12-02). Mafold Cloud signs in, holds the
    /// session and keeps it alive (`mafold-api/src/keeper.rs`), so this
    /// credential never sits in the vault — the row a person sees names it
    /// and says where it is kept. A client from before this kind drops the
    /// row (pack 2 leaves out a `kind` it can't read), which is what keeps a
    /// host that can't run the sign-in from offering a form that would seal
    /// the password in the vault instead.
    SignIn,
}

/// Where a provider wants its credential on the wire.
///
/// This is **data, not a branch**, because the two providers that speak MCP
/// disagree and neither is wrong. Notion takes `Authorization: Bearer …`.
/// Figma's MCP server refuses that header outright — probed 2026-08-11, it
/// answers `figd_ tokens must be passed via X-Figma-Token header, not
/// Authorization`. Encoding that as three strings keeps both on one
/// request-building path in the core; encoding it as an `if provider == "figma"`
/// would put a provider name inside the transport, which is exactly the shape
/// §9 of the constitution exists to forbid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthStyle {
    /// Header the credential rides in.
    pub header: &'static str,
    /// What precedes the token in that header. Empty for raw-token headers.
    pub prefix: &'static str,
    /// Which key of the sealed payload holds the credential. Named rather than
    /// assumed, so a provider whose token is not `access_token` cannot silently
    /// send an empty string.
    pub field: &'static str,
}

/// RFC 6750 — the default, and what every OAuth provider expects.
/// Inert, like [`BEARER`] on rows nothing calls — but naming the field a
/// secure-input row actually holds, so the "auth reads a real field" invariant
/// stays true without inventing an `access_token` key.
pub const BEARER_VALUE: AuthStyle = AuthStyle {
    header: "Authorization",
    prefix: "Bearer ",
    field: "value",
};

pub const BEARER: AuthStyle = AuthStyle {
    header: "Authorization",
    prefix: "Bearer ",
    field: "access_token",
};

/// Figma's own header, carrying a personal access token verbatim.
pub const FIGMA_TOKEN_HEADER: AuthStyle = AuthStyle {
    header: "X-Figma-Token",
    prefix: "",
    field: "access_token",
};

/// A bearer token in the standard header, read from an API key rather than an
/// OAuth grant. Same wire shape as [`BEARER`], different field — which is
/// precisely why `field` is spelled out instead of assumed.
pub const BEARER_API_KEY: AuthStyle = AuthStyle {
    header: "Authorization",
    prefix: "Bearer ",
    field: "api_key",
};

/// Anthropic's platform takes its key in `x-api-key`, not `Authorization`.
pub const ANTHROPIC_API_KEY: AuthStyle = AuthStyle {
    header: "x-api-key",
    prefix: "",
    field: "api_key",
};

/// One field inside a connection's sealed payload.
#[derive(Debug, Clone, Copy)]
pub struct SecretField {
    pub key: &'static str,
    pub label: &'static str,
    /// A connection missing a required field is refused at `add` time rather
    /// than failing later inside a harness, where the error surfaces as a
    /// third-party 401 with no hint that Mafold had a half-filled row.
    pub required: bool,
    /// Written by the link flow, never typed by a human.
    ///
    /// These still belong in the sealed payload — `client_id` and
    /// `token_endpoint` are what let a *different* device refresh a token it
    /// did not obtain — but a form that rendered an input for them would be
    /// asking the user to invent an OAuth client. So the two lists diverge:
    /// [`ProviderInfo::fields`] is what to draw, [`ProviderInfo::payload_keys`]
    /// is what to keep.
    pub issued: bool,
    /// Shown as typed: an account's name, not a secret. A host draws every
    /// other field masked.
    pub plain: bool,
}

/// A provider is **data**, not a branch. Adding one is a row here plus, if it
/// can be imported, a path — no changes to the store, the routes, or the CLI's
/// command surface.
#[derive(Debug, Clone, Copy)]
pub struct ProviderSpec {
    pub id: &'static str,
    pub display: &'static str,
    /// One line on what linking this gets you — the row's second line in a UI.
    pub blurb: &'static str,
    /// Brand mark slug, served by the api as `/assets/bot/<badge>.png`. It names
    /// art that ALREADY exists for bots, so every surface that shows a provider
    /// wears the same face and re-cutting a logo is one file.
    /// Empty = no mark; a client draws its own generic placeholder.
    pub badge: &'static str,
    pub kind: ProviderKind,
    pub fields: &'static [SecretField],
    /// A local file this credential can be lifted from, relative to `$HOME`.
    /// This is why `add --import` exists: for OAuth providers the user has
    /// *already* logged in through the vendor's own CLI, and asking them to
    /// paste a refresh token by hand would be both worse UX and worse security
    /// than reading the file the vendor just wrote.
    pub import_path: Option<&'static str>,
    /// Environment variable an API key conventionally arrives in, for
    /// `add --from-env`.
    pub env_var: Option<&'static str>,
    /// How this provider's credential is presented on a request. Only load
    /// bearing for providers we actually CALL (those with an `mcp_url`); the
    /// rest carry [`BEARER`] as an inert default rather than an `Option`
    /// nobody would remember to fill in when they gain a callable surface.
    pub auth: AuthStyle,
    /// A browser can link this with **no operator setup at all** — the
    /// authorization server accepts RFC 7591 dynamic registration *and* issues
    /// public clients, so the code→token exchange stays in the browser.
    ///
    /// Not "has OAuth". Figma has a perfectly good authorization server and is
    /// still `false`: its registration endpoint answers 403 to everyone, and
    /// its token endpoint advertises only `client_secret_basic` /
    /// `client_secret_post` — so linking it from a browser would need a secret
    /// we'd have to ship, which is not a secret. Probed 2026-08-11; re-probe
    /// before flipping this, don't assume the metadata means what it says.
    pub oauth_capable: bool,
    /// Where a human goes to mint the credential this provider wants.
    ///
    /// Data because it is the difference between a usable form and a dead end:
    /// "paste an access token" with no destination is a request the user cannot
    /// act on. Only meaningful for providers that are pasted rather than
    /// consented to — an OAuth flow lands the user in the right place by
    /// construction.
    pub help_url: Option<&'static str>,
    /// The provider's MCP server, when it has one.
    ///
    /// This single field replaces per-provider OAuth configuration entirely.
    /// An MCP server publishes its authorization server via
    /// `/.well-known/oauth-protected-resource`, and that server supports
    /// **dynamic client registration** — so a client registers itself, uses
    /// PKCE, and needs no client id, no client secret, and no operator setup.
    ///
    /// It is also the only OAuth shape that keeps the vault honest: a public
    /// client has no secret to protect, so the code→token exchange runs IN THE
    /// BROWSER and the server never sees a token. Confidential-client OAuth
    /// forces the exchange server-side, which is a real (if brief) hole in
    /// "the server cannot read your credentials". Prefer this wherever it
    /// exists — owner ruling, 2026-08-10.
    pub mcp_url: Option<&'static str>,
    /// A NATIVE driver in the core, for providers whose callable surface is
    /// not MCP. Data, not a branch: the row names its driver ("codex-responses")
    /// and the core keeps one dispatch table — an `if provider == "codex-oauth"`
    /// inside the transport is exactly the shape §9 forbids. `None` for the
    /// majority, whose callable surface is MCP or nothing.
    pub native_api: Option<&'static str>,
    /// This provider IS one of the user's own machines, not an account
    /// somewhere else.
    ///
    /// Compiled-only — deliberately absent from [`ProviderInfo`], because the
    /// served pack's digest is computed by RE-SERIALIZING parsed rows
    /// ([`providers_canonical`]): a field an older client drops on the way in
    /// changes the string it hashes, so its signature check fails and it loses
    /// the whole registry, not just the new row. Every client that needs this
    /// fact can derive it from something already on the wire — `device_link`
    /// for a UI, `native_api` for a caller.
    ///
    /// What it changes: there is nothing to paste, import, or consent to. The
    /// "credential" is a binding to a device id, written by the machine itself,
    /// and the only surface that can ever open it is that same machine.
    pub device_bound: bool,
    /// A FIXED public OAuth client the cli can drive end-to-end (`add --oauth`),
    /// for vendors whose client id is a published constant of their own CLI
    /// rather than dynamically registered. The registered redirect is a
    /// localhost URI, so the dance can only land on a machine the user controls
    /// — which is exactly where the vault wants a credential born. `None` for
    /// providers linked by paste, env, import, or MCP dynamic registration.
    pub oauth_client: Option<OAuthClientSpec>,
    /// A flag that must be on for the account before any surface offers this
    /// provider (`mafold_types::flags`). The pack goes live on every client the
    /// moment it is published — no release in between — so a provider still
    /// behind a flag rides in pack 2 named, and the clients and `putConnection`
    /// hold it back. Pack 1 leaves it out: the clients that read it can't
    /// ([`PACK_V1`]). `None` for everything shipped to all.
    pub flag: Option<&'static str>,
}

/// See [`ProviderSpec::oauth_client`].
#[derive(Debug, Clone, Copy)]
pub struct OAuthClientSpec {
    pub client_id: &'static str,
    pub authorize_url: &'static str,
    /// Where the code→token exchange is POSTed. Normally the vendor's own
    /// endpoint; for a [`broker`](Self::broker)ed provider it is mafold-api,
    /// which is the only party holding the secret the vendor demands.
    pub token_endpoint: &'static str,
    /// The redirect registered at the vendor — a localhost URI the linking
    /// machine must be able to listen on.
    pub redirect_uri: &'static str,
    pub scopes: &'static str,
    /// Vendor-specific extra authorize-URL params, sent verbatim.
    pub extra_params: &'static [(&'static str, &'static str)],
    /// Set when the vendor REFUSES public clients, so the exchange cannot
    /// finish on the device. See [`BrokerSpec`]. `None` for every vendor whose
    /// client id is public — the honest case, and the one to prefer.
    pub broker: Option<BrokerSpec>,
}

/// Where mafold-api forwards a brokered exchange, and which secret it adds.
///
/// This exists because some authorization servers advertise no
/// `token_endpoint_auth_method` of `none`: every exchange and every renewal
/// must present a client secret. A secret shipped to five clients is not a
/// secret, so the only remaining place for it is the server — which means the
/// server briefly sees a token it can otherwise never read. That is the hole
/// `mcp_url`'s doc calls "real (if brief)", and taking it is a LAST RESORT:
/// allowed only once the MCP door is measured shut, never as a shortcut past
/// dynamic registration.
///
/// It is data rather than an `if provider == …` in the route because the next
/// vendor to refuse public clients must cost one row here and no new code.
#[derive(Debug, Clone, Copy)]
pub struct BrokerSpec {
    /// The vendor's real `authorization_code` endpoint.
    pub upstream_token: &'static str,
    /// The vendor's real `refresh_token` endpoint. Named separately because
    /// vendors disagree: Figma splits them (`/v1/oauth/token` vs
    /// `/v1/oauth/refresh`), most reuse one URL — in which case both fields
    /// carry the same string rather than an `Option` the broker must branch on.
    pub upstream_refresh: &'static str,
    /// Environment variable on the api host holding the client secret. Named,
    /// not derived from the provider id, so rotating or sharing a secret is a
    /// config change and never a rename.
    pub secret_env: &'static str,
}

// MARK: - Codex OAuth constants
//
// These are the Codex CLI's own public-client parameters, verbatim. They are
// CONSTANTS of that client, not configuration: the redirect URI is registered
// at OpenAI as `localhost:1455`, which is why the browser leg of this flow can
// only ever land on a machine the user controls — precisely the place the
// vault wants a credential born. The link flows (cli `--oauth` / `--import`)
// copy `client_id` + `token_endpoint` into the sealed payload so the core's
// ONE generic renewal path drives Codex like every other OAuth bag.
pub mod codex {
    /// One model id embedded in the shipping Codex CLI.
    ///
    /// This roster lives beside the rest of the Codex protocol constants so
    /// the daemon's Customize sheet and the server-side @chatgpt market cannot
    /// drift into disagreeing about what the same subscription can run.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SubscriptionModel {
        pub id: &'static str,
        pub label: &'static str,
        /// Whether models.dev has an official price for this id, making it
        /// eligible for wallet-metered resale. Self-use does not need a price.
        pub wallet_metered: bool,
        /// The thinking efforts Codex takes for this model, as its own
        /// `model/list` names them (codex-cli 0.165). Empty = the model keeps
        /// its own and the sheet offers no effort dial.
        pub efforts: &'static [&'static str],
    }

    const FULL: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
    const NO_ULTRA: &[&str] = &["low", "medium", "high", "xhigh", "max"];

    pub const DEFAULT_MODEL: &str = "gpt-5.6-sol";
    /// What a login runs when its own catalog ([`models_url`]) can't be read:
    /// Mafold Harness on a computer asks the catalog and falls back to this.
    pub const SUBSCRIPTION_MODELS: &[SubscriptionModel] = &[
        SubscriptionModel {
            id: "gpt-5.6-sol",
            label: "GPT-5.6 Sol",
            wallet_metered: true,
            efforts: FULL,
        },
        SubscriptionModel {
            id: "gpt-5.6-luna",
            label: "GPT-5.6 Luna",
            wallet_metered: true,
            efforts: NO_ULTRA,
        },
        SubscriptionModel {
            id: "gpt-5.6-terra",
            label: "GPT-5.6 Terra",
            wallet_metered: true,
            efforts: FULL,
        },
        SubscriptionModel {
            id: "gpt-5.6-pro",
            label: "GPT-5.6 Pro",
            wallet_metered: false,
            efforts: &[],
        },
    ];

    /// Codex CLI's official OAuth client id (a public client — no secret exists).
    pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
    pub const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
    pub const TOKEN_ENDPOINT: &str = "https://auth.openai.com/oauth/token";
    /// Registered redirect — the reason a server-side callback is impossible.
    pub const REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
    pub const SCOPES: &str = "openid profile email offline_access";
    /// The ChatGPT-internal endpoint the `codex-responses` native driver calls.
    pub const RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
    /// The images sibling — same backend base, the path the Codex CLI's own
    /// `ImagesClient` posts to (`images/generations` relative to the codex
    /// provider base; gpt-image on the subscription credential).
    pub const IMAGES_URL: &str = "https://chatgpt.com/backend-api/codex/images/generations";

    /// The Codex CLI's own identity, which every call on a ChatGPT login
    /// wears: the endpoint serves exactly that client family and checks that
    /// `originator` matches the User-Agent's first segment. Here once for the
    /// two callers that speak to it — the vault device's relay (mafold-core
    /// `codex`) and Mafold Harness on a computer (mafold-harness `codex`).
    pub const ORIGINATOR: &str = "codex-tui";
    /// Track the shipping Codex CLI. Falling several releases behind moves
    /// every call into the first-to-shed bucket under load (HTTP 200 +
    /// in-stream `server_is_overloaded`), which reads as flakiness rather than
    /// as this line. It also decides the model list: the catalog answers
    /// each version with the models that version runs (ops 11-24: computers
    /// on Codex 0.145 listed GPT-5.6 only, 0.153 added GPT-6, 0.164 GPT-6.1,
    /// 0.171 GPT-6.2), so a version behind is a menu behind.
    pub const CLIENT_VERSION: &str = "0.171.0";

    /// The Codex CLI's User-Agent for this machine's OS and arch.
    pub fn user_agent() -> String {
        let os = match std::env::consts::OS {
            "macos" => "Mac OS 26.0",
            "windows" => "Windows 11",
            _ => "Ubuntu 22.4.0",
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            a => a,
        };
        format!("{ORIGINATOR}/{CLIENT_VERSION} ({os}; {arch}) xterm-256color")
    }

    /// Codex's own model catalog for a login — what the Codex CLI's picker
    /// lists, each model with the efforts it takes. Asked as the client
    /// version we wear: it decides which models come back (an old client
    /// isn't shown new ones).
    pub fn models_url() -> String {
        format!("https://chatgpt.com/backend-api/codex/models?client_version={CLIENT_VERSION}")
    }

    /// What a catalog read ([`models_url`]) sends: the login and the identity.
    pub fn models_headers(access: &str, account: &str) -> Vec<(String, String)> {
        vec![
            ("authorization".into(), format!("Bearer {access}")),
            ("chatgpt-account-id".into(), account.into()),
            ("accept".into(), "application/json".into()),
            ("originator".into(), ORIGINATOR.into()),
            ("version".into(), CLIENT_VERSION.into()),
            ("user-agent".into(), user_agent()),
        ]
    }

    /// Everything a streamed `responses` call sends besides its body: the
    /// login (`access` + the ChatGPT `account`), the identity, and `session`
    /// pinned as both session and conversation (it keys the prompt cache).
    pub fn responses_headers(access: &str, account: &str, session: &str) -> Vec<(String, String)> {
        vec![
            ("authorization".into(), format!("Bearer {access}")),
            ("chatgpt-account-id".into(), account.into()),
            ("content-type".into(), "application/json".into()),
            ("accept".into(), "text/event-stream".into()),
            ("openai-beta".into(), "responses=experimental".into()),
            ("originator".into(), ORIGINATOR.into()),
            ("version".into(), CLIENT_VERSION.into()),
            ("user-agent".into(), user_agent()),
            ("session_id".into(), session.into()),
            ("conversation_id".into(), session.into()),
        ]
    }
}

// MARK: - Figma OAuth constants
//
// Mafold's OWN registered app (figma.com/developers/apps), unlike `codex`
// above, which borrows a vendor CLI's published client. The difference is
// forced: Figma's authorization server advertises only `client_secret_basic` /
// `client_secret_post`, so no public client can exist, and its MCP dynamic
// registration answers 403 to everyone outside the Figma MCP Catalog
// (re-probed 2026-08-15 — still 403; the catalog is a waitlist, so this stays
// true until Mafold is listed and this whole module can be deleted in favour
// of `mcp_url` alone).
//
// The client id is public by construction — it rides in the authorize URL a
// user can read off their own address bar. The SECRET is never here: it lives
// in `FIGMA_OAUTH_CLIENT_SECRET` on the api host, which is why `TOKEN_ENDPOINT`
// points at mafold-api rather than at Figma.
pub mod figma {
    pub const CLIENT_ID: &str = "klmdBw75sIyOeAnlAiKn8e";
    pub const AUTHORIZE_URL: &str = "https://www.figma.com/oauth";
    /// Mafold's broker, NOT Figma — see [`super::BrokerSpec`].
    pub const TOKEN_ENDPOINT: &str = "https://api.mafold.com/api/exchangeConnectionToken";
    pub const UPSTREAM_TOKEN: &str = "https://api.figma.com/v1/oauth/token";
    /// Figma renews at a DIFFERENT path than it mints. Getting this wrong is a
    /// 404 an hour after linking, not at link time.
    pub const UPSTREAM_REFRESH: &str = "https://api.figma.com/v1/oauth/refresh";
    /// A WEB callback, not a loopback one — and that is the whole point.
    ///
    /// Codex's redirect is `localhost:1455` because OpenAI registered it that
    /// way and we cannot change it; that constraint is what forces a machine of
    /// the user's into the loop. This app is OURS, so the redirect is a page we
    /// serve, and the browser finishes the link alone. **The default user has
    /// no mafold-cli**; a provider that can only be linked from a terminal is a
    /// provider most users cannot link at all.
    ///
    /// This is the canonical one. Every ORIGIN that runs the flow must also be
    /// registered in the Figma app (the dev server's included), because Figma
    /// checks the redirect against its own list — an unregistered origin is
    /// refused at the consent screen, which is the correct place to find out.
    pub const REDIRECT_URI: &str = "https://mafold.com/app/link/callback";
    /// Every scope the Figma app is registered for — the granular successors of
    /// the deprecated `files:read`, plus design-system, dev-resource, project
    /// and webhook access.
    ///
    /// The token's scopes are fixed by what the AUTHORIZE URL asks for, not by
    /// what the app is allowed to ask for: ticking a box in the developer
    /// console widens the ceiling and changes nothing about a grant already
    /// minted. Asking for four of fifteen is why a fully-ticked app still came
    /// back able to do almost nothing.
    ///
    /// NOT here, because Figma does not offer it to a registered app at all:
    /// `mcp:connect`, which `mcp.figma.com` names in its 401 challenge. That
    /// scope belongs to Figma's own MCP authorization server, whose clients are
    /// created by dynamic registration — 403 outside the MCP Catalog waitlist
    /// (re-probed 2026-08-15). Until Mafold is listed, MCP is unreachable and
    /// the REST surface below is the whole capability.
    pub const SCOPES: &str = "current_user:read \
        file_content:read file_metadata:read file_versions:read \
        file_comments:read file_comments:write \
        library_assets:read library_content:read team_library_content:read \
        file_dev_resources:read file_dev_resources:write \
        project_metadata:read projects:read \
        webhooks:read webhooks:write";
    pub const SECRET_ENV: &str = "FIGMA_OAUTH_CLIENT_SECRET";
}

// MARK: - GitHub OAuth constants
//
// Mafold's own registered OAuth App, and — like Figma — a brokered one, because
// GitHub leaves a browser no other door. Probed 2026-08-19, both halves:
//
//   GET https://github.com/.well-known/oauth-authorization-server/login/oauth
//     → PKCE S256, authorization_code + refresh_token, and **no
//       `registration_endpoint`** (so no dynamic registration, so no
//       self-registered public client)
//   POST https://github.com/login/oauth/access_token, real client id, no secret
//     → `incorrect_client_credentials` (the same request with the secret
//       answers `bad_verification_code`, i.e. it got past client authentication)
//
// So the exchange cannot finish on the device, and the secret can only live on
// the api host. That is the §9.1 last resort, taken here for the same measured
// reason as Figma and not as a shortcut past dynamic registration.
//
// Everything below except the secret is public by construction — the client id
// rides in an authorize URL the user can read off their own address bar.
pub mod github {
    pub const CLIENT_ID: &str = "Ov23livKmEdbWSlxxz2B";
    pub const AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
    /// Mafold's broker, NOT GitHub — see [`super::BrokerSpec`].
    pub const TOKEN_ENDPOINT: &str = "https://api.mafold.com/api/exchangeConnectionToken";
    /// GitHub mints and renews at the SAME path, unlike Figma. Both fields
    /// carry it rather than making the broker branch on an `Option`.
    pub const UPSTREAM_TOKEN: &str = "https://github.com/login/oauth/access_token";
    pub const UPSTREAM_REFRESH: &str = "https://github.com/login/oauth/access_token";
    /// The page we serve — the browser finishes the link alone, no daemon.
    ///
    /// ⚠️ Unlike Figma, a GitHub **OAuth App holds exactly ONE callback URL**.
    /// There is no list to add a dev origin to, so `localhost:8788` cannot be
    /// registered alongside this one; testing the consent screen against a dev
    /// server needs a second throwaway app. Worth knowing before someone
    /// concludes the flow is broken locally.
    pub const REDIRECT_URI: &str = "https://mafold.com/app/link/callback";
    /// Exactly the scopes GitHub's own MCP server declares it uses, read off
    /// `https://api.githubcopilot.com/.well-known/oauth-protected-resource/mcp/`
    /// (2026-08-19), minus `write:packages` — publishing packages is not
    /// something an agent should acquire just by being connected.
    ///
    /// Taken from the resource's declaration rather than guessed, because the
    /// scopes a grant HAS are the ones the authorize URL asked for; widening
    /// later does nothing for tokens already minted. Under-asking is how the
    /// Figma row shipped able to do almost nothing, and it 403s at call time,
    /// far from this line.
    pub const SCOPES: &str = "repo read:org read:user user:email \
        read:packages read:project project gist notifications workflow codespace";
    pub const SECRET_ENV: &str = "GITHUB_OAUTH_CLIENT_SECRET";
}

// MARK: - Google OAuth constants
//
// Mafold's registered Google app, brokered for the same measured reason as
// GitHub and Figma. Probed 2026-09-29:
//
//   GET https://accounts.google.com/.well-known/openid-configuration
//     → no `registration_endpoint`, and `token_endpoint_auth_methods_supported`
//       is only `client_secret_post` / `client_secret_basic`
//
// So a browser cannot finish the exchange alone and the secret lives on the api
// host. The client is a "Web application" whose authorized redirect is the page
// below (and the dev server's), registered by its owner in Google Cloud.
//
// ⚠️ The project behind this client is, for now, fei's TEST project (publishing
// status "Testing", test users added by hand) — owner ruling 2026-09-29. That
// has two consequences worth knowing before debugging anything:
//   * only listed test users can consent at all; everyone else is stopped at
//     Google's consent screen, which is the correct place for it;
//   * Google expires a Testing app's refresh tokens after 7 days. The renewal
//     is then answered `invalid_grant`, the row is marked "needs reconnecting",
//     and the Connections row offers one click — that is the designed path,
//     not a fault.
// Moving to a Mafold-owned production project is a new `CLIENT_ID` + secret;
// grants minted for this one then fail renewal at the broker (unknown client
// id), get marked, and are reconnected once.
//
// This is NOT the "Sign in with Google" binding (`identity_api.rs`): a
// different project, a different secret, and a different review lifecycle.
pub mod google {
    pub const CLIENT_ID: &str =
        "163267733042-rnrfhj2eo62veu36a6vi31ibt87a9h1g.apps.googleusercontent.com";
    pub const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
    /// Mafold's broker, NOT Google — see [`super::BrokerSpec`].
    pub const TOKEN_ENDPOINT: &str = "https://api.mafold.com/api/exchangeConnectionToken";
    /// Google mints and renews at one URL.
    pub const UPSTREAM_TOKEN: &str = "https://oauth2.googleapis.com/token";
    pub const UPSTREAM_REFRESH: &str = "https://oauth2.googleapis.com/token";
    /// The page we serve; the browser finishes the link alone.
    pub const REDIRECT_URI: &str = "https://mafold.com/app/link/callback";
    /// Read mail, send mail, read the calendar — the owner-agreed set, and the
    /// calendar half read-only AT THE GRANT: a token that could write a
    /// calendar could be made to, whatever tools a catalog lists.
    ///
    /// `gmail.readonly` is a RESTRICTED scope. In Testing that costs nothing;
    /// publishing to everyone means Google's restricted-scope review plus an
    /// annual CASA assessment. `gmail.send` and `calendar.readonly` are only
    /// sensitive.
    pub const SCOPES: &str = "https://www.googleapis.com/auth/gmail.readonly \
        https://www.googleapis.com/auth/gmail.send \
        https://www.googleapis.com/auth/calendar.readonly";
    pub const SECRET_ENV: &str = "GOOGLE_CONNECTION_CLIENT_SECRET";
}

/// What a `computer` connection holds. Nothing here is a secret in the sense
/// the rest of this file means — a device id is not a password, and holding it
/// grants nothing. It is sealed anyway, and that is the point: **the binding is
/// the routing**. `events.connectionCall` fans out to every device the account
/// has online, so the only thing that can decide "this call is for me" is a
/// fact each machine can check locally and the server cannot read. Put the
/// device id in cleartext and the server would be choosing which of your
/// machines runs a shell command.
const COMPUTER_BINDING: &[SecretField] = &[
    SecretField {
        key: "device_id",
        label: "Device id",
        required: true,
        // Written by the machine binding itself. A human typing a device id
        // here would be aiming a shell at a machine by guesswork.
        issued: true,
        plain: false,
    },
    SecretField {
        key: "machine",
        label: "Machine name",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "os",
        label: "Operating system",
        required: false,
        issued: true,
        plain: false,
    },
    // When the binding was made, epoch ms as a string. Not decoration: a
    // re-bound machine (fresh install, new device id) leaves a stale row that
    // nothing will ever answer, and the date is what tells a human which of
    // two same-named rows is the live one.
    SecretField {
        key: "bound_at",
        label: "Bound at",
        required: false,
        issued: true,
        plain: false,
    },
];

/// What an `mcp-local` connection holds: one MCP server that runs as a program
/// on one of your computers (Rhino's, Blender's), as that computer's own
/// settings for Codex or Claude start it. Sealed like `COMPUTER_BINDING`, and
/// for the same reason: which computer it runs on, and the command it runs, are
/// facts the server can neither read nor choose. The computer writes every
/// field; a person only ever picks a server by the name it already has there.
const MCP_LOCAL_BINDING: &[SecretField] = &[
    SecretField { key: "device_id", label: "Device id", required: true, issued: true, plain: false },
    SecretField { key: "machine", label: "Machine name", required: false, issued: true, plain: false },
    SecretField { key: "server", label: "Server", required: true, issued: true, plain: false },
    SecretField { key: "command", label: "Command", required: true, issued: true, plain: false },
    // A JSON array and a JSON object, each as one string: a sealed payload
    // keeps strings (`filter_payload`).
    SecretField { key: "args", label: "Arguments", required: false, issued: true, plain: false },
    SecretField { key: "env", label: "Environment", required: false, issued: true, plain: false },
    SecretField { key: "cwd", label: "Folder", required: false, issued: true, plain: false },
    SecretField { key: "bound_at", label: "Bound at", required: false, issued: true, plain: false },
];

/// The provider id of an MCP server that runs on one of your computers.
pub const MCP_LOCAL: &str = "mcp-local";

/// A browser profile brought into Mafold's browser (`chrome`, `safari`): which
/// profile, on which computer. The logins themselves never come here — they
/// stay in that computer's desktop app, in a session of the profile's own
/// (mafold-desktop `browserProfiles`); this row is what every other surface
/// sees of them, and what an agent is given.
const BROWSER_BINDING: &[SecretField] = &[
    // The browser's own id for it on that computer (`chrome:Profile 1`),
    // written by the desktop app that imported it.
    SecretField {
        key: "profile",
        label: "Profile",
        required: true,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "machine",
        label: "Machine name",
        required: false,
        issued: true,
        plain: false,
    },
    // When its logins were last brought in, epoch seconds as a string.
    SecretField {
        key: "imported_at",
        label: "Imported at",
        required: false,
        issued: true,
        plain: false,
    },
];

const OAUTH_BAG: &[SecretField] = &[
    SecretField {
        key: "access_token",
        label: "Access token",
        required: true,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "refresh_token",
        label: "Refresh token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "expires_at",
        label: "Expires at (unix ms)",
        required: false,
        issued: true,
        plain: false,
    },
];

/// [`OAUTH_BAG`] plus the two things a renewal has to spend the refresh token
/// against.
///
/// The distinction is not cosmetic. `OAUTH_BAG` is for a grant we IMPORT whole
/// and never renew ourselves; this one is for a grant WE minted, which means a
/// daemon on some other machine — one that never saw the consent screen — has
/// to be able to renew it from the sealed payload alone. `client_id` and
/// `token_endpoint` travel with the credential for exactly that reason, and are
/// `issued` so no form ever asks a human for them.
const OAUTH_RENEWABLE_BAG: &[SecretField] = &[
    SecretField {
        key: "access_token",
        label: "Access token",
        required: true,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "refresh_token",
        label: "Refresh token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "expires_at",
        label: "Expires at (unix ms)",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "client_id",
        label: "OAuth client id",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "token_endpoint",
        label: "Token endpoint",
        required: false,
        issued: true,
        plain: false,
    },
];

const CODEX_BAG: &[SecretField] = &[
    SecretField {
        key: "access_token",
        label: "Access token",
        required: true,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "refresh_token",
        label: "Refresh token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "id_token",
        label: "ID token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "account_id",
        label: "Account id",
        required: false,
        issued: false,
        plain: false,
    },
    // The renewal trio (see `TOKEN` for why these live in the payload): a
    // laptop daemon must be able to refresh a grant that another device — or
    // `--import` from the Codex CLI's own file — obtained. Codex's client id
    // is a fixed public constant rather than dynamically registered, but
    // storing it per-connection keeps ONE renewal path in the core instead of
    // a codex branch reading a different source.
    SecretField {
        key: "expires_at",
        label: "Expires at (unix ms)",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "client_id",
        label: "OAuth client id",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "token_endpoint",
        label: "Token endpoint",
        required: false,
        issued: true,
        plain: false,
    },
];

const API_KEY: &[SecretField] = &[SecretField {
    key: "api_key",
    label: "API key",
    required: true,
    issued: false,
    plain: false,
}];

/// An Apple Account's own sign-in: what the card's protected box asks for
/// (`apple-developer`). Both go to the keeper (`ProviderKind::SignIn`), never
/// into a sealed payload.
const APPLE_SIGN_IN: &[SecretField] = &[
    SecretField {
        key: "account",
        label: "Apple Account",
        required: true,
        issued: false,
        plain: true,
    },
    SecretField {
        key: "password",
        label: "Password",
        required: true,
        issued: false,
        plain: false,
    },
];

/// The driver of a row Mafold Cloud keeps ([`ProviderKind::SignIn`]). A device
/// asked to run one hands the call to the server instead (`Runtime::can_serve`
/// says no), because the session lives there and nowhere else.
pub const KEEPER_DRIVER: &str = "keeper";

/// The one value a secure-input card collects. Named `value`, not `api_key`:
/// it is as often a site password as a key, and a bot reads it by the
/// CONNECTION's name (`$DB_PASSWORD`), never by this field's.
const SECRET_VALUE: &[SecretField] = &[SecretField {
    key: "value",
    label: "Value",
    required: true,
    issued: false,
    plain: false,
}];

/// Providers whose credential is a bearer token, however it was obtained: an
/// OAuth grant returns `access_token`, and a hand-pasted integration token is
/// sent in exactly the same header. One field name for both paths — naming it
/// `token` would have made every OAuth grant silently drop its own token when
/// the payload was filtered against this list.
const TOKEN: &[SecretField] = &[
    SecretField {
        key: "access_token",
        label: "Access token",
        required: true,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "refresh_token",
        label: "Refresh token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "expires_at",
        label: "Expires at (unix ms)",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "client_id",
        label: "OAuth client id",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "token_endpoint",
        label: "Token endpoint",
        required: false,
        issued: true,
        plain: false,
    },
];

/// The payload of a connection that DESCRIBES ITS OWN SERVER.
///
/// Every other row above says where a credential goes (`mcp_url`) and how it
/// rides (`auth`) in the registry — data the pack signs and a client trusts.
/// A user's own MCP server cannot be a row in that pack: it is one person's
/// endpoint, and a registry that took per-user rows from the api would let a
/// server that can already rewrite a connection's cleartext `provider` field
/// point any existing credential at a row of its choosing. So the address
/// lives in the ONE place the server provably cannot write: the sealed
/// payload. `endpoint` here is not a secret; it is inside the ciphertext
/// because that is what makes it unforgeable, not because it is private.
///
/// `access_token` is named exactly as [`BEARER`]'s `field` so that the common
/// case — a server wanting `Authorization: Bearer <token>` — needs no auth
/// override at all. `auth_header` / `auth_prefix` exist for the rare server
/// with its own header (Figma's `X-Figma-Token` is the precedent), and are
/// issued by the link flow rather than typed: a form asking "which header?"
/// would be asking most people a question they cannot answer.
///
/// Declaring `endpoint` as a payload key IS the delegation — see
/// [`ProviderInfo::delegates_endpoint`]. A row that does not declare it keeps
/// answering "this provider has no server" no matter what its payload says,
/// which is the whole guarantee.
const MCP_SELF_DESCRIBED: &[SecretField] = &[
    SecretField {
        key: "endpoint",
        label: "Server URL",
        required: true,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "access_token",
        label: "Access token",
        required: false,
        issued: false,
        plain: false,
    },
    SecretField {
        key: "auth_header",
        label: "Credential header",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "auth_prefix",
        label: "Credential prefix",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "refresh_token",
        label: "Refresh token",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "expires_at",
        label: "Expires at (unix ms)",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "client_id",
        label: "OAuth client id",
        required: false,
        issued: true,
        plain: false,
    },
    SecretField {
        key: "token_endpoint",
        label: "Token endpoint",
        required: false,
        issued: true,
        plain: false,
    },
];

/// Every provider Mafold knows how to hold a credential for — in the order
/// Settings ▸ Connections lays them out, most used first (ops 12-02: by
/// popularity, Town's order for the services Town has). A row's place here is
/// its place on the page; the pack carries the order, so moving a row moves
/// its box on every client with the next publish.
pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "claude-code-oauth",
        display: "Claude Code (OAuth)",
        blurb: "Run Claude Code as your agent",
        badge: "claudecode",
        kind: ProviderKind::OAuth,
        fields: OAUTH_BAG,
        import_path: Some(".claude/.credentials.json"),
        env_var: None,
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    ProviderSpec {
        id: "codex-oauth",
        display: "Codex (OAuth)",
        blurb: "Run Codex as your agent",
        badge: "openai",
        kind: ProviderKind::OAuth,
        fields: CODEX_BAG,
        import_path: Some(".codex/auth.json"),
        env_var: Some("CODEX_API_KEY"),
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some("codex-responses"),
        device_bound: false,
        flag: None,
        oauth_client: Some(OAuthClientSpec {
            client_id: codex::CLIENT_ID,
            authorize_url: codex::AUTHORIZE_URL,
            token_endpoint: codex::TOKEN_ENDPOINT,
            redirect_uri: codex::REDIRECT_URI,
            scopes: codex::SCOPES,
            // What the Codex CLI itself sends: organizations in the id_token
            // (that is where chatgpt_account_id rides), and the simplified
            // consent screen built for exactly this dance.
            extra_params: &[
                ("id_token_add_organizations", "true"),
                ("codex_cli_simplified_flow", "true"),
            ],
            // A public client: no secret exists to broker.
            broker: None,
        }),
    },
    // Gmail and Calendar, one consent, one row — see `google` above for why it
    // is brokered, why its project is a TEST project for now, and what the
    // weekly `invalid_grant` means.
    //
    // A native driver rather than `mcp_url`: Google's own MCP servers
    // (`gmailmcp.googleapis.com`, `calendarmcp.googleapis.com`) are Developer
    // Preview only, the Gmail one cannot send (drafts only) and demands the
    // restricted `gmail.compose`, and they are two endpoints — two links for
    // one account. The OAuth half below is exactly what an MCP row would need
    // too; the day those servers can do the job, this row gains an `mcp_url`
    // and drops the driver, and linking does not change.
    ProviderSpec {
        id: "google",
        display: "Google",
        blurb: "Read and send Gmail, read your calendar",
        // Google's own "G", on white at the size the other marks use.
        badge: "google",
        kind: ProviderKind::OAuth,
        fields: OAUTH_RENEWABLE_BAG,
        import_path: None,
        env_var: None,
        auth: BEARER,
        // Brokered, so it must not claim the browser-alone flag — same as
        // `github` and `figma-oauth`.
        oauth_capable: false,
        // Where the person reviews or removes what they granted.
        help_url: Some("https://myaccount.google.com/connections"),
        mcp_url: None,
        native_api: Some("google-workspace"),
        device_bound: false,
        flag: None,
        oauth_client: Some(OAuthClientSpec {
            client_id: google::CLIENT_ID,
            authorize_url: google::AUTHORIZE_URL,
            token_endpoint: google::TOKEN_ENDPOINT,
            redirect_uri: google::REDIRECT_URI,
            scopes: google::SCOPES,
            // Both or no refresh token: `offline` asks for one, `consent`
            // makes Google hand it out again on a RE-connect (it otherwise
            // returns one only on the very first consent).
            extra_params: &[("access_type", "offline"), ("prompt", "consent")],
            broker: Some(BrokerSpec {
                upstream_token: google::UPSTREAM_TOKEN,
                upstream_refresh: google::UPSTREAM_REFRESH,
                secret_env: google::SECRET_ENV,
            }),
        }),
    },
    ProviderSpec {
        id: "notion",
        display: "Notion",
        blurb: "Read and write your workspace",
        badge: "notion",
        kind: ProviderKind::ApiKey,
        fields: TOKEN,
        import_path: None,
        env_var: Some("NOTION_TOKEN"),
        auth: BEARER,
        oauth_capable: true,
        help_url: Some("https://www.notion.so/my-integrations"),
        mcp_url: Some("https://mcp.notion.com/mcp"),
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    // GitHub — ONE row, and deliberately not two.
    //
    // The obvious second row (paste a PAT, which `api.githubcopilot.com/mcp/`
    // accepts perfectly well) is forbidden by §3.6 of the constitution: a
    // provider's first round gets exactly one way in, and it is a click in the
    // web panel. Sending the user to github.com to mint a token first is not a
    // click, however well it works. The PAT row was written and reverted on
    // 2026-08-19 for precisely this reason — don't re-add it as a convenience.
    ProviderSpec {
        id: "github",
        display: "GitHub",
        blurb: "Read and write repos, issues, and PRs",
        badge: "github",
        kind: ProviderKind::OAuth,
        // Renewable: the grant is minted by whichever surface ran the consent
        // screen, and any OTHER device must be able to renew it later knowing
        // only what the sealed payload says. GitHub OAuth App tokens do not
        // currently expire — but `expires_at` / `refresh_token` simply stay
        // absent in that case, whereas having no PLACE for them would strand
        // every existing connection the day GitHub turns expiry on.
        fields: OAUTH_RENEWABLE_BAG,
        import_path: None,
        env_var: None,
        auth: BEARER,
        // False, and it must stay false: brokered linking means the server
        // briefly holds the token, which is exactly what `oauth_capable`
        // promises it does not. Same as `figma-oauth`.
        oauth_capable: false,
        // Where the user reviews or revokes what they just granted. Nothing is
        // minted by hand on this row.
        help_url: Some("https://github.com/settings/applications"),
        mcp_url: Some("https://api.githubcopilot.com/mcp/"),
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: Some(OAuthClientSpec {
            client_id: github::CLIENT_ID,
            authorize_url: github::AUTHORIZE_URL,
            token_endpoint: github::TOKEN_ENDPOINT,
            redirect_uri: github::REDIRECT_URI,
            scopes: github::SCOPES,
            extra_params: &[],
            broker: Some(BrokerSpec {
                upstream_token: github::UPSTREAM_TOKEN,
                upstream_refresh: github::UPSTREAM_REFRESH,
                secret_env: github::SECRET_ENV,
            }),
        }),
    },
    ProviderSpec {
        id: "figma",
        display: "Figma",
        blurb: "Read files, frames, and designs",
        badge: "figma",
        kind: ProviderKind::ApiKey,
        fields: TOKEN,
        import_path: None,
        env_var: Some("FIGMA_TOKEN"),
        auth: FIGMA_TOKEN_HEADER,
        // Figma runs a real MCP server and a real authorization server, but
        // both doors a browser could walk through are shut: registration is
        // 403, and the token endpoint wants a client secret. So the way in is
        // a personal access token (Figma ▸ Settings ▸ Personal access tokens),
        // pasted once — which its MCP server accepts directly.
        oauth_capable: false,
        help_url: Some("https://www.figma.com/developers/api#access-tokens"),
        mcp_url: Some("https://mcp.figma.com/mcp"),
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    // Figma twice, and NOT a duplicate: the two rows hold different
    // credentials that ride differently. A personal access token is `figd_…`
    // in `X-Figma-Token`; an OAuth grant is a bearer token that Figma rejects
    // on that header. `auth` is one AuthStyle per row, so one row cannot carry
    // both — the same reason `codex-oauth` sits beside `openai-api`.
    ProviderSpec {
        id: "figma-oauth",
        display: "Figma (sign in)",
        blurb: "Read files, frames, and designs",
        badge: "figma",
        kind: ProviderKind::OAuth,
        // Renewable, not plain: this grant is minted by whichever device ran the
        // consent screen, and every OTHER device has to renew it later knowing
        // only what the sealed payload says.
        fields: OAUTH_RENEWABLE_BAG,
        import_path: None,
        env_var: None,
        auth: BEARER,
        // False, and it must stay false: this row links through a CONFIDENTIAL
        // client. `oauth_capable` means "a browser alone can do it" — the flag
        // the vault reads to promise the server never sees a token. Brokered
        // linking cannot make that promise, so it must not claim the flag.
        oauth_capable: false,
        help_url: Some("https://www.figma.com/developers/apps"),
        mcp_url: Some("https://mcp.figma.com/mcp"),
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: Some(OAuthClientSpec {
            client_id: figma::CLIENT_ID,
            authorize_url: figma::AUTHORIZE_URL,
            token_endpoint: figma::TOKEN_ENDPOINT,
            redirect_uri: figma::REDIRECT_URI,
            scopes: figma::SCOPES,
            // Figma's authorization server rejects a request with no `state`
            // (`require_state_parameter: true` in its metadata); the generic
            // dance always sends one, so nothing is needed here.
            extra_params: &[],
            broker: Some(BrokerSpec {
                upstream_token: figma::UPSTREAM_TOKEN,
                upstream_refresh: figma::UPSTREAM_REFRESH,
                secret_env: figma::SECRET_ENV,
            }),
        }),
    },
    ProviderSpec {
        id: "openai-api",
        display: "OpenAI Platform",
        blurb: "Your own key for GPT models",
        badge: "openai",
        kind: ProviderKind::ApiKey,
        fields: API_KEY,
        import_path: None,
        env_var: Some("OPENAI_API_KEY"),
        auth: BEARER_API_KEY,
        oauth_capable: false,
        help_url: Some("https://platform.openai.com/api-keys"),
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    ProviderSpec {
        id: "anthropic-api",
        display: "Anthropic API Platform",
        blurb: "Your own key for Claude models",
        badge: "claude",
        kind: ProviderKind::ApiKey,
        fields: API_KEY,
        import_path: None,
        env_var: Some("ANTHROPIC_API_KEY"),
        auth: ANTHROPIC_API_KEY,
        oauth_capable: false,
        help_url: Some("https://console.anthropic.com/settings/keys"),
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    // A machine of your own — the first provider that is not an account
    // somewhere else.
    //
    // Everything above holds a credential so that some third party will answer
    // us. This one holds a BINDING so that exactly one of your own machines
    // answers, and the shape of the layer turns out to fit unchanged: a call
    // still reaches a device over the same relay, the device still opens the
    // same sealed payload, and the server still cannot read what it carried.
    // The only thing that had to be added is a driver (`native_api`) — which is
    // the one part of a provider that has always been code.
    //
    // `kind: ApiKey` is a WIRE COMPATIBILITY choice, not a description. A
    // `Device` variant is what this deserves, and adding one would make every
    // already-installed client fail to parse the pack that carries it (unknown
    // enum variant ⇒ the whole `providers` array errors ⇒ that client loses the
    // registry it was happily using). `device_bound` carries the truth in the
    // compiled table, and every surface derives its label from that.
    ProviderSpec {
        id: "computer",
        display: "This computer",
        blurb: "Run shell commands on a machine you own",
        // The one row with no vendor, so there is no vendor mark to wear. Every
        // surface already draws its own placeholder for this case (web:
        // `ProviderMark`), which is better than inventing a logo for "a
        // computer" that then has to be cut for four clients.
        badge: "",
        kind: ProviderKind::ApiKey,
        fields: COMPUTER_BINDING,
        // There is nothing to import and no environment variable: a machine
        // knows its own name and id, and asking a human for either would let
        // them aim a shell at the wrong box.
        import_path: None,
        env_var: None,
        // Inert. Nothing is ever sent to a third party on this connection's
        // behalf — the driver runs a process, it does not build a request.
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some("computer"),
        device_bound: true,
        flag: None,
        oauth_client: None,
    },
    // Your Chrome and Safari profiles (ops 11-07 design, 11-17 build): the
    // logins of one profile, brought into Mafold's browser on the Mac that
    // has it. Nothing is pasted or consented to: the desktop app reads the
    // profile (one Keychain prompt for Chrome, Full Disk Access for Safari)
    // and writes this row itself. The cookies never reach the vault — the row
    // only names the profile and its computer, so `device_bound` and the
    // `browser` driver, which a client reads as "its own tab, Browsers".
    ProviderSpec {
        id: "chrome",
        display: "Chrome",
        blurb: "Bring the logins of a Chrome profile into Mafold's browser",
        badge: "chrome",
        kind: ProviderKind::ApiKey,
        fields: BROWSER_BINDING,
        import_path: None,
        env_var: None,
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some("browser"),
        device_bound: true,
        flag: Some("browserProfiles"),
        oauth_client: None,
    },
    // Apple Developer (ops 12-02): air.build's connect, and nothing after it —
    // 「输入我的邮箱 / 密码 然后2FA 结束 不需要任何更多的配置」. Apple has no OAuth
    // for App Store Connect, so the connection is its own sign-in, held by
    // Mafold Cloud (ops picked the keeper and the open-source `asc` engine):
    // the session the website runs on, kept alive and signed back in with the
    // sealed password, plus the team's App Store Connect API key the sign-in
    // mints. What it is and why the server holds it: `mafold-api/src/keeper.rs`
    // and connections-v1.md §14. Nothing here reaches the vault — the two
    // fields are what the card's protected box asks for, and they go to the
    // keeper, not into a payload.
    ProviderSpec {
        id: "apple-developer",
        display: "Apple Developer",
        blurb: "App Store Connect: builds, TestFlight, App Review, listings and agreements",
        // Apple's own mark (ops 12-02: 「apple logo … 找一下合适的icon」).
        badge: "apple",
        kind: ProviderKind::SignIn,
        fields: APPLE_SIGN_IN,
        import_path: None,
        env_var: None,
        // No request carries a credential from a device: the keeper answers
        // every call itself. The inert default, as on a `device_bound` row.
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some(KEEPER_DRIVER),
        device_bound: false,
        flag: Some("provider:apple-developer"),
        oauth_client: None,
    },
    ProviderSpec {
        id: "dashscope",
        display: "Alibaba Cloud Model Studio",
        blurb: "Your own key for Qwen and DashScope models",
        badge: "dashscope",
        kind: ProviderKind::ApiKey,
        fields: API_KEY,
        import_path: None,
        env_var: Some("DASHSCOPE_API_KEY"),
        auth: BEARER_API_KEY,
        oauth_capable: false,
        // The Singapore-region console: it is where the international account
        // mints `sk-…` keys, and the same key works against the generic
        // `dashscope-intl` endpoint. Mainland accounts mint theirs at
        // bailian.console.aliyun.com with the same env var; no second row.
        help_url: Some("https://modelstudio.console.alibabacloud.com/ap-southeast-1/settings/api-key"),
        mcp_url: None,
        // No device driver yet: the row exists so the key lives in the vault
        // (`connection env dashscope` feeds a local tool) rather than a dotfile.
        // A `dashscope-asr` driver (transcription submit / status) is the next
        // step, and is what makes this grantable to other agents.
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    ProviderSpec {
        id: "modelark",
        display: "BytePlus ModelArk",
        blurb: "Your own key for Seedance video",
        badge: "modelark",
        kind: ProviderKind::ApiKey,
        fields: API_KEY,
        import_path: None,
        env_var: Some("ARK_API_KEY"),
        auth: BEARER_API_KEY,
        oauth_capable: false,
        help_url: Some("https://console.byteplus.com/ark/region:ap-southeast-1/apiKey"),
        mcp_url: None,
        // The device half of `mafold video …` with the user's own key: submit /
        // status / cancel against ModelArk, the finished clip lands through the
        // server's `ingestUrl`. The house-key path (server env) stays as is.
        native_api: Some("ark-video"),
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    // The key to someone's OpenCode Go plan. Mafold Harness runs on it: the
    // computer opens it for each reply
    // (`connection::open_owner_key` reads `api_key`). Go has no sign-in a
    // browser or a machine could run, so this is a paste — once, here.
    ProviderSpec {
        id: "opencode-go",
        display: "OpenCode Go",
        blurb: "Your OpenCode Go plan, for Mafold Harness agents",
        badge: "opencode",
        kind: ProviderKind::ApiKey,
        fields: API_KEY,
        import_path: None,
        // What OpenCode itself reads the key from (models.dev, `opencode-go`).
        env_var: Some("OPENCODE_API_KEY"),
        auth: BEARER_API_KEY,
        oauth_capable: false,
        // Where Go's own docs send you for the key: sign in, subscribe, copy it.
        help_url: Some("https://opencode.ai/console"),
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: Some("openCodeGo"),
        oauth_client: None,
    },
    ProviderSpec {
        id: "safari",
        display: "Safari",
        blurb: "Bring the logins of a Safari profile into Mafold's browser",
        badge: "safari",
        kind: ProviderKind::ApiKey,
        fields: BROWSER_BINDING,
        import_path: None,
        env_var: None,
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some("browser"),
        device_bound: true,
        flag: Some("browserProfiles"),
        oauth_client: None,
    },
    // Any MCP server the user can name — the one row that is not a vendor.
    //
    // This exists for the vendors this table does not have yet (owner,
    // 2026-09-04: "自定义 mcp 主要就是指我们这边没开放的,比如 stripe"). A person
    // who wants Stripe's MCP server today should not have to wait for a row
    // to be authored, signed and published; they type the URL and the same
    // machinery — sealed payload, device-side calls, `connection.use` grants —
    // carries it. When a first-party row for that vendor lands later, the two
    // coexist; nothing is migrated (owner ruling, same day).
    //
    // What is deliberately ABSENT: `mcp_url`. That field empty plus `endpoint`
    // among the payload keys is the signal — to the core, to the cli, to the
    // web — that the sealed payload names the server. See
    // [`MCP_SELF_DESCRIBED`] for why the address has to travel sealed.
    //
    // `oauth_capable: false` is not a statement that these servers lack OAuth
    // (most vendor-hosted ones have it, with dynamic registration). It cannot
    // be answered statically at all: the answer is per server, discovered when
    // the URL is typed. A client draws a URL-first flow for this row and
    // probes, rather than reading these booleans.
    ProviderSpec {
        id: "mcp",
        display: "MCP server",
        blurb: "Any MCP server you can reach — vendors we haven't added yet",
        // No vendor, so the protocol's own mark (ops 12-02). A server you add
        // still wears its own letter: a named host has no mark of its row's.
        badge: "mcp",
        kind: ProviderKind::ApiKey,
        fields: MCP_SELF_DESCRIBED,
        import_path: None,
        env_var: None,
        // The default when the payload carries no override. Named `access_token`
        // on both sides on purpose; see `MCP_SELF_DESCRIBED`.
        auth: BEARER,
        oauth_capable: false,
        help_url: Some("https://modelcontextprotocol.io/clients"),
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
    // An MCP server that is a program on one of your computers (ops 12-28, for
    // Harry's Rhino). The server above is an address; this one is a command,
    // so only the computer that has it can run it: `device_bound`, and a
    // driver of its own (`mcp-stdio`). Its settings are the ones Codex or
    // Claude already has there, found by name — nothing is typed, and no
    // command ever arrives over the wire.
    ProviderSpec {
        id: MCP_LOCAL,
        display: "MCP servers on your computer",
        blurb: "Servers Codex or Claude already runs there, such as Rhino or Blender",
        badge: "mcp",
        kind: ProviderKind::ApiKey,
        fields: MCP_LOCAL_BINDING,
        import_path: None,
        env_var: None,
        auth: BEARER,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: Some("mcp-stdio"),
        device_bound: true,
        flag: Some("localMcp"),
        oauth_client: None,
    },
    // Secure input (`.docs/secure-input-v1.md`): a value only the person knows
    // — a site password, their own project's env var — handed to a bot through
    // a `mafold/connection-create provider="secret"` card. NOT a paste door for
    // anything in this table with a link flow of its own: the api refuses a
    // request whose variable is one of those providers' `env_var`s and the card
    // sends the person to that provider's own connect instead (§3.6).
    ProviderSpec {
        id: "secret",
        display: "Secret",
        blurb: "A password or key only you know, handed to one bot",
        badge: "",
        kind: ProviderKind::ApiKey,
        fields: SECRET_VALUE,
        import_path: None,
        // None on purpose: the variable is the connection's own name.
        env_var: None,
        auth: BEARER_VALUE,
        oauth_capable: false,
        help_url: None,
        mcp_url: None,
        native_api: None,
        device_bound: false,
        flag: None,
        oauth_client: None,
    },
];

/// The server's own ask of a device: hand the API key of a connection over to
/// Mafold Cloud, which its owner picked to pay for an agent there (ops 11-23
/// "Hand over once"). A tool name can't contain `/`, so no provider can
/// shadow it — the same reason `tools/list` is spelled that way.
pub const HANDOVER_METHOD: &str = "credential/handover";

/// Methods only the server itself asks a device to run. `callConnection`
/// refuses them from everyone, the connection's owner included.
pub fn server_only_method(method: &str) -> bool {
    method.trim().starts_with("credential/")
}

/// The request format a provider's key speaks, for the providers whose key a
/// Mafold Cloud agent can run on — and the only ones a device hands over.
pub fn model_key_format(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic-api" => Some("anthropic"),
        "openai-api" => Some("openai"),
        _ => None,
    }
}

pub fn provider(id: &str) -> Option<&'static ProviderSpec> {
    PROVIDERS.iter().find(|p| p.id == id)
}

impl ProviderSpec {
    /// Whether this row leaves the server address to the sealed payload.
    ///
    /// The compiled-table twin of [`ProviderInfo::delegates_endpoint`]; the
    /// rule is spelled out there.
    pub fn delegates_endpoint(&self) -> bool {
        self.mcp_url.is_none() && self.fields.iter().any(|f| f.key == "endpoint")
    }

    /// A value the PERSON names and already holds — a site password, their own
    /// project's env var — rather than a credential some vendor mints: one
    /// field, no variable of its own (the connection's name is the variable,
    /// the same rule the cli reads off the row), nothing to call, nothing to
    /// import. Vendor-less the way `device_bound` and `delegates_endpoint` rows
    /// are: there is no mark to wear and no console to send anyone to.
    pub fn names_its_own_value(&self) -> bool {
        self.env_var.is_none()
            && self.fields.len() == 1
            && self.import_path.is_none()
            && self.mcp_url.is_none()
            && self.native_api.is_none()
            && !self.oauth_capable
            && !self.device_bound
    }

    /// A coding agent's OWN login (Claude Code, Codex): an agent runs ON this
    /// credential rather than calling some service with it.
    ///
    /// Derived, not a new column, from the two facts that already say so: an
    /// OAuth token bag ([`ProviderKind::OAuth`] — "produced by an OAuth login
    /// the harness already performed") that is lifted from the vendor CLI's own
    /// file (`import_path`). No other row has both: GitHub, Google and Figma
    /// are consented to in a browser, keys are pasted.
    ///
    /// What it changes: an owner may give a login only to an agent whose
    /// sheet has a slot for that provider (`grantConnectionAccess`) — anything
    /// else would list an agent under "uses this login" that never runs on it.
    pub fn is_agent_login(&self) -> bool {
        self.kind == ProviderKind::OAuth && self.import_path.is_some()
    }
}

/// The registry as a client sees it — display-ready, so a UI renders it
/// VERBATIM and holds no per-provider table of its own.
///
/// This exists because the alternative is every client hand-maintaining a
/// `{id → name, blurb, icon}` map, which is a second registry that drifts from
/// this one and has to be edited in N places to add a provider. `fields` /
/// `import_path` / `env_var` are deliberately absent: they describe how the
/// **cli** collects a secret, and no other surface should grow opinions about
/// that.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,
    pub display: String,
    pub blurb: String,
    /// Brand-mark slug; empty when the provider has no mark.
    pub badge: String,
    pub kind: ProviderKind,
    /// The fields a form must collect. Enough to RENDER an input per field —
    /// not enough to infer where a secret comes from, which stays cli business.
    ///
    /// Excludes anything the link flow issues; see [`Self::payload_keys`].
    pub fields: Vec<SecretFieldInfo>,
    /// Every key allowed in the sealed payload, including the ones a form never
    /// shows.
    ///
    /// A client filtering a provider's grant must filter against **this**, not
    /// against `fields`. Filtering against `fields` is how `expires_at` was
    /// being thrown away at link time: the OAuth response carried it, the
    /// registry didn't list it as an input, so it vanished — and the failure
    /// showed up an hour later as an expired token nobody could refresh,
    /// nowhere near the code that dropped it.
    pub payload_keys: Vec<String>,
    /// Where the user goes to mint this credential, for providers that are
    /// pasted rather than consented to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help_url: Option<String>,
    /// True when a browser can hand the user to the provider's own consent
    /// screen instead of asking them to paste a token.
    ///
    /// Data, not a client-side name check — the browser must not have to know
    /// which providers happen to speak OAuth. Whether the SERVER is configured
    /// for it is a separate question answered at `startConnectionLink`; a
    /// provider that supports OAuth but has no client id there fails with a
    /// message naming the missing variable, which is an operator problem, not
    /// something to hide from the UI by flipping this flag.
    pub oauth: bool,
    /// The provider's MCP server URL, when it has one. A client that sees this
    /// should prefer it: registration is dynamic and the exchange stays in the
    /// browser, so linking needs no server configuration at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_url: Option<String>,
    /// Whether a client with no filesystem (a browser) can complete this
    /// provider on its own.
    ///
    /// DERIVED here, not decided by the client: a provider is browser-linkable
    /// exactly when it has no local file to import. Handing the client a
    /// boolean instead of an `import_path` is the difference between "render
    /// what you're told" and every surface re-deriving the same rule slightly
    /// differently — and the browser has no `$HOME` to check against anyway.
    pub browser_linkable: bool,
    /// One of the user's own **devices** can run this provider's consent screen
    /// end-to-end, so any client — a browser with no filesystem, a phone — links
    /// it with one tap: `startConnectionLink` hands the request to a machine
    /// that holds the vault key, that machine binds the vendor's registered
    /// loopback redirect and answers with the authorize URL, and the credential
    /// is born and sealed there.
    ///
    /// Derived from the registered redirect being a **loopback** address, which
    /// is the only thing that actually forces a machine into the loop: nothing
    /// but a process on that machine can receive `http://localhost:…`.
    ///
    /// It is NOT "has a fixed client". Reading it that way is how Figma briefly
    /// became terminal-only — a vendor app WE registered, whose redirect we
    /// could have pointed at a page we serve, sent to a daemon most users do
    /// not run. A UI reads this instead of naming providers: `browser_linkable`
    /// says "this surface can finish it alone", `device_link` says "ask a
    /// device to". A provider with neither is the only one that needs a
    /// terminal, and there should be as few of those as the vendors allow.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device_link: bool,
    /// The fixed, PUBLIC parameters a browser needs to run this provider's
    /// consent screen itself, when the vendor refuses dynamic registration.
    ///
    /// Every field here is public by construction — the client id rides in an
    /// authorize URL the user can read off their own address bar. The SECRET,
    /// when the vendor demands one, never appears: `token_endpoint` points at
    /// mafold-api's broker, which is the only party that holds it.
    ///
    /// Present ⇒ a browser can link this without any local install. `None` for
    /// providers linked by dynamic registration (they discover all of this at
    /// run time) and for loopback clients (which a browser cannot receive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_fixed: Option<FixedClientInfo>,
    /// How this provider's credential rides on a request.
    ///
    /// Here because CALLING a connection needs exactly three things from the
    /// registry — where to send (`mcp_url`), how to authenticate (this), and
    /// whether a native driver handles it (`native_api`) — and none of the
    /// three is a secret. Serving them is what lets a new provider reach every
    /// client without five app releases.
    pub auth: AuthInfo,
    /// A local file this credential can be lifted from, relative to `$HOME`.
    /// Only a surface with a filesystem can act on it — which is why
    /// `browser_linkable` is derived here rather than leaving every client to
    /// re-decide. Served rather than compiled in for the same reason as the
    /// rest: a provider whose vendor CLI changes where it writes should not
    /// need a cli release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_path: Option<String>,
    /// Environment variable an API key conventionally arrives in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    /// Names a NATIVE driver in the core for providers whose callable surface
    /// is not MCP. Data can name a driver; the driver itself is code, so a pack
    /// naming one this build lacks must say "update the app" rather than
    /// pretend. The only part of a provider that a release still gates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_api: Option<String>,
    /// [`ProviderSpec::flag`]: offered only to an account with it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag: Option<String>,
}

impl ProviderInfo {
    /// Whether this row leaves the server address to the sealed payload.
    ///
    /// **The rule, in one line: a row that names no `mcp_url` but declares
    /// `endpoint` among its payload keys has delegated "where to send" to the
    /// ciphertext.** Two things make that a mechanism rather than a name check:
    ///
    ///  * It is read off fields every client already has on the wire — nothing
    ///    was added to this struct, which matters because the served pack's
    ///    digest is computed by re-serialising parsed rows, so a field an
    ///    older client drops would make it reject the whole registry (the
    ///    `computer` lesson).
    ///  * It never fires for a row that DOES name a server. Notion's payload
    ///    cannot redirect Notion's token: the registry wins whenever it speaks,
    ///    and only silence hands the question to the payload.
    ///
    /// Rows with neither (`anthropic-api`, `claude-code-oauth`) stay what they
    /// are — credentials handed to a tool, with no server to call.
    pub fn delegates_endpoint(&self) -> bool {
        self.mcp_url.is_none() && self.payload_keys.iter().any(|k| k == "endpoint")
    }
}

/// The key a published provider pack must be signed with, base64 raw Ed25519.
///
/// Here, not in the core or the api, because signer and both verifiers must
/// agree on one key — and because this is the ONE piece of the registry that is
/// still compiled into clients. It is a key, not a table: adding a provider
/// never touches it, so shipping a provider still needs no app release. Only
/// rotating the publishing identity does.
///
/// The private half exists solely as the `MAFOLD_PROVIDERS_SIGNING_KEY` secret
/// used by `publish-providers.yml`, and on no server that serves packs. An api
/// that was taken over can therefore withhold or replay a pack, but cannot mint
/// one that sends a device's decrypted credential somewhere new.
pub const PACK_PUBLIC_KEY_B64: &str = "5p8gk69DfUBrwm4TYeisbc86ZqfjplSsfSZcL5HVbBU=";

/// The two shapes a pack is published in. Every publish signs both, under one
/// version; a client says which it reads (`getConnectionProviders { pack }`).
///
/// **Pack 1 is what every client before 10-31 reads, and it never changes
/// shape.** Those clients check the signature over their OWN re-serialisation
/// of the rows, so a row carrying a key their `ProviderInfo` doesn't have comes
/// out different, the check fails, and they refuse the whole registry — every
/// connection on the device stops, not just the new row. `flag` (#1364) was the
/// first such key. Pack 1 therefore carries only the rows [`v1_can_carry`]
/// passes, which also keeps a row behind a flag away from clients that could
/// not hold it back.
///
/// **Pack 2 carries every row, checked over the JSON exactly as it arrived**
/// ([`pack_digest`] over the raw rows), and the reader then takes the fields it
/// knows. A key added later costs a pack-2 client nothing.
pub const PACK_V1: u32 = 1;
pub const PACK_V2: u32 = 2;

/// A published registry, exactly as it travels and is stored.
///
/// The signature belongs to the pack rather than to the transport, so the same
/// fields are what CI signs, what the api keeps, and what a client verifies. A
/// server that stored the rows without the signature would have to be trusted
/// to re-attest them, which is the trust this design removes.
///
/// The rows are RAW JSON: the api stores and serves them byte for byte, so a
/// key its own build doesn't know yet still reaches the clients that do.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderPack {
    /// [`PACK_V1`] or [`PACK_V2`]. Absent ⇒ 1: every pack stored or served
    /// before pack 2 existed was written without it.
    #[serde(default = "pack_v1", skip_serializing_if = "is_pack_v1")]
    pub pack: u32,
    pub version: u32,
    pub providers: Vec<serde_json::Value>,
    /// Base64 raw Ed25519 over [`pack_digest`].
    pub signature: String,
}

fn pack_v1() -> u32 {
    PACK_V1
}

fn is_pack_v1(p: &u32) -> bool {
    *p == PACK_V1
}

/// The registry's rows as the JSON a pack carries.
pub fn provider_rows(providers: &[ProviderInfo]) -> Vec<serde_json::Value> {
    providers.iter().map(|p| serde_json::to_value(p).unwrap_or(serde_json::Value::Null)).collect()
}

/// The rows pack 1 carries: the ones a client from before pack 2 takes whole.
pub fn v1_rows(providers: &[ProviderInfo]) -> Vec<ProviderInfo> {
    providers.iter().filter(|p| serde_json::to_value(p).is_ok_and(|row| v1_can_carry(&row))).cloned().collect()
}

/// Every key a client from before pack 2 knows, as `ProviderInfo` and its parts
/// stood when `flag` was added (d708fe36) — minus `flag`.
const V1_ROW_KEYS: &[&str] = &[
    "id", "display", "blurb", "badge", "kind", "fields", "payload_keys", "help_url", "oauth", "mcp_url",
    "browser_linkable", "device_link", "oauth_fixed", "auth", "import_path", "env_var", "native_api",
];
const V1_FIELD_KEYS: &[&str] = &["key", "label", "required"];
const V1_AUTH_KEYS: &[&str] = &["header", "prefix", "field"];
const V1_FIXED_KEYS: &[&str] = &["client_id", "authorize_url", "token_endpoint", "redirect_uri", "scopes", "extra_params"];
const V1_KINDS: &[&str] = &["api-key", "o-auth"];

/// Whether a row can ride in pack 1: every key in it, at every level, is one a
/// client from before pack 2 re-serialises, and its `kind` is one it can parse.
/// A row behind a flag never can (`flag` is not such a key), which is what
/// keeps it away from clients that would show it to everyone.
pub fn v1_can_carry(row: &serde_json::Value) -> bool {
    use serde_json::Value;
    fn only(v: &Value, keys: &[&str]) -> bool {
        v.as_object().is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())))
    }
    only(row, V1_ROW_KEYS)
        && row["kind"].as_str().is_some_and(|k| V1_KINDS.contains(&k))
        && only(&row["auth"], V1_AUTH_KEYS)
        && row["fields"].as_array().is_some_and(|fs| fs.iter().all(|f| only(f, V1_FIELD_KEYS)))
        && row.get("oauth_fixed").map_or(true, |f| only(f, V1_FIXED_KEYS))
}

/// A content hash of the whole provider pack.
///
/// Same job as [`crate::langpack_checksum`]: let a client ask "is what I cached
/// still what the server has" in one comparison, and let a publish pipeline
/// prove it changed something. Canonicalised by hand for the same reason —
/// `serde_json`'s `preserve_order` is a build-graph-wide flag we do not control.
pub fn providers_checksum(providers: &[ProviderInfo]) -> String {
    rows_checksum(&provider_rows(providers))
}

/// [`providers_checksum`] over rows as they arrived — what a pack-2 reader,
/// which may hold keys its build doesn't know, asks "still current?" with.
pub fn rows_checksum(rows: &[serde_json::Value]) -> String {
    crate::fnv1a_hex(rows_canonical(rows).as_bytes())
}

/// The exact bytes every party agrees the pack "is".
///
/// One function because a signature is only worth anything if the signer and
/// the verifier hash the same string down to the last comma; two canonicalisers
/// would produce a pack that verifies nowhere and a bug that looks like key
/// mismatch.
pub fn providers_canonical(providers: &[ProviderInfo]) -> String {
    rows_canonical(&provider_rows(providers))
}

fn rows_canonical(rows: &[serde_json::Value]) -> String {
    let mut canonical = String::new();
    crate::canon_json(&serde_json::Value::Array(rows.to_vec()), &mut canonical);
    canonical
}

/// What a publish SIGNS: SHA-256 over the pack's shape, its version and its
/// canonical rows.
///
/// Deliberately not [`providers_checksum`], which is FNV — fine for "did this
/// change?", useless against someone choosing what it changes to. A pack tells
/// devices where to send decrypted credentials, so the digest under the
/// signature has to be one an attacker cannot aim.
///
/// The version is inside the digest so a valid old signature cannot be replayed
/// over a newer pack number to make a downgrade look current; the shape is in
/// its first line, so a signature never passes for the other pack.
pub fn pack_digest(pack: u32, version: u32, rows: &[serde_json::Value]) -> [u8; 32] {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(format!("mafold-provider-pack-v{pack}\n").as_bytes());
    h.update(version.to_string().as_bytes());
    h.update(b"\n");
    h.update(rows_canonical(rows).as_bytes());
    h.finalize().into()
}

/// [`pack_digest`] of pack 1, over typed rows — the check every client before
/// pack 2 makes, kept so tests can make it too.
pub fn providers_digest(version: u32, providers: &[ProviderInfo]) -> [u8; 32] {
    pack_digest(PACK_V1, version, &provider_rows(providers))
}

/// [`AuthStyle`], owned — the form that survives a trip through the cloud.
///
/// The `&'static str` version is fine for a table compiled into a binary and
/// useless for one fetched at run time, and these two must not drift: a client
/// that guesses `Authorization` for a provider wanting `X-Figma-Token` sends a
/// credential that is simply refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthInfo {
    pub header: String,
    pub prefix: String,
    pub field: String,
}

impl From<AuthStyle> for AuthInfo {
    fn from(a: AuthStyle) -> Self {
        Self { header: a.header.into(), prefix: a.prefix.into(), field: a.field.into() }
    }
}

/// See [`ProviderInfo::oauth_fixed`]. Public parameters only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixedClientInfo {
    pub client_id: String,
    pub authorize_url: String,
    /// Where the code→token exchange is POSTed. mafold-api for a brokered
    /// vendor, the vendor itself otherwise.
    pub token_endpoint: String,
    /// The redirect registered at the vendor.
    ///
    /// Carried for LOOPBACK clients, where a terminal has to bind exactly this
    /// port. A browser ignores it and uses its own origin's callback, because
    /// the vendor validates against a list and only the origin actually running
    /// the flow can receive the code.
    pub redirect_uri: String,
    pub scopes: String,
    /// Sent verbatim as extra authorize-URL parameters.
    pub extra_params: Vec<(String, String)>,
}

/// A redirect only a process on the user's own machine can receive.
///
/// The one question that decides whether a link needs a device, asked in one
/// place so no surface answers it differently.
pub fn is_loopback_redirect(uri: &str) -> bool {
    uri.starts_with("http://localhost")
        || uri.starts_with("http://127.0.0.1")
        || uri.starts_with("http://[::1]")
}

/// One field of a provider's secret, as a form needs it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretFieldInfo {
    pub key: String,
    pub label: String,
    pub required: bool,
    /// [`SecretField::plain`]. Absent when false, so a row without one reads
    /// byte for byte as it did before (pack 1 re-serialises these).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain: bool,
}

/// Every provider, display-ready. One JSON blob, one definition.
pub fn provider_infos() -> Vec<ProviderInfo> {
    PROVIDERS
        .iter()
        .map(|p| ProviderInfo {
            id: p.id.to_string(),
            display: p.display.to_string(),
            blurb: p.blurb.to_string(),
            badge: p.badge.to_string(),
            kind: p.kind,
            fields: p
                .fields
                .iter()
                .filter(|f| !f.issued)
                .map(|f| SecretFieldInfo {
                    key: f.key.to_string(),
                    label: f.label.to_string(),
                    required: f.required,
                    plain: f.plain,
                })
                .collect(),
            payload_keys: p.fields.iter().map(|f| f.key.to_string()).collect(),
            browser_linkable: p.import_path.is_none(),
            // Two ways only a machine can finish a link: the vendor pinned the
            // redirect to a loopback port, or the provider IS a machine. The
            // second is the stronger case — there is no URL at all, the device
            // simply writes its own binding — and it reaches every client
            // through this same boolean, so no UI has to learn a second shape.
            device_link: p.device_bound
                || p.oauth_client
                    .is_some_and(|oc| is_loopback_redirect(oc.redirect_uri)),
            // Two ways a browser finishes a link by itself: dynamic
            // registration (no setup at all — prefer it), or a fixed client
            // whose redirect is a page we serve. Both end with the grant sealed
            // in the browser; neither needs anything installed.
            oauth: p.oauth_capable
                || p.oauth_client
                    .is_some_and(|oc| !is_loopback_redirect(oc.redirect_uri)),
            // Served for EVERY fixed client, loopback included — a terminal
            // needs the registered port, a browser needs the endpoints, and
            // `device_link` already says which of the two can finish the dance.
            // Withholding it from loopback rows is what would leave the cli
            // holding a compiled-in copy of exactly these five strings.
            oauth_fixed: p
                .oauth_client
                .map(|oc| FixedClientInfo {
                    client_id: oc.client_id.to_string(),
                    authorize_url: oc.authorize_url.to_string(),
                    token_endpoint: oc.token_endpoint.to_string(),
                    redirect_uri: oc.redirect_uri.to_string(),
                    scopes: oc.scopes.to_string(),
                    extra_params: oc
                        .extra_params
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                }),
            help_url: p.help_url.map(str::to_string),
            mcp_url: p.mcp_url.map(str::to_string),
            auth: p.auth.into(),
            import_path: p.import_path.map(str::to_string),
            env_var: p.env_var.map(str::to_string),
            native_api: p.native_api.map(str::to_string),
            flag: p.flag.map(str::to_string),
        })
        .collect()
}

// MARK: - Wire model

/// A connection as the **server** knows it: a name, a provider, a label, and
/// bytes it cannot read.
///
/// The three cleartext fields are chosen so `mafold connection list` is useful
/// offline-of-the-key — you can see *that* you linked an Anthropic key ending
/// `3f9a` without any device present. Everything that would let someone act as
/// you lives in `blob`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionMeta {
    pub name: String,
    pub provider: String,
    /// A short human tag for the linked identity — a masked key tail
    /// (`sk-ant-…3f9a`), an account email, a workspace name. Written by the
    /// client that created the connection; never derived server-side, because
    /// deriving it would require reading the secret.
    #[serde(default)]
    pub label: String,
    /// base64 of `nonce(24) || XChaCha20-Poly1305(DEK, secret_json)`.
    pub blob: String,
    /// base64 of the DEK wrapped under the user master key.
    pub wrapped_dek: String,
    /// Which UMK generation wrapped `wrapped_dek`. A device holding an older
    /// generation reports "locked" instead of returning a decrypt failure that
    /// looks like corruption.
    #[serde(default)]
    pub key_id: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// Set when a device tried to renew this credential and the provider said
    /// the grant is gone (`invalid_grant`: expired, revoked). Unix seconds;
    /// absent = nothing known to be wrong. Cleared by any write of the row,
    /// since every write is a fresh credential. Every surface reads it the
    /// same way: this row needs its owner to reconnect it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relink_at: Option<i64>,
    /// The provider's own words for why, bounded.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub relink_reason: String,
}

/// A device enrolled in the user's vault.
///
/// `public_key` is the only half the server ever holds. `sealed_umk` is the user
/// master key encrypted **to** that public key by an already-unlocked device —
/// the server relays it and cannot open it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultDevice {
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    /// base64 X25519 public key.
    pub public_key: String,
    /// Short digest of `public_key`, for the human comparing screens during
    /// approval. Approval without a fingerprint check is approval of whatever
    /// key the server chose to show you.
    pub fingerprint: String,
    pub approved: bool,
    pub added_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<i64>,
    /// Set once an existing device has wrapped the UMK for this one. Served
    /// only to the device it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_umk: Option<String>,
    #[serde(default)]
    pub key_id: String,
}

/// The offline escape hatch: the UMK wrapped under an Argon2id key derived from
/// a passphrase the user writes down.
///
/// Without this, a user whose only enrolled device dies has no path back —
/// there is no one else who can re-wrap, which is exactly the property we
/// wanted. A recovery blob is how that property stops being a footgun.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultRecovery {
    /// base64 Argon2id salt.
    pub salt: String,
    pub mem_kib: u32,
    pub time_cost: u32,
    pub lanes: u32,
    /// base64 of `nonce(24) || XChaCha20-Poly1305(kdf_key, umk)`.
    pub sealed_umk: String,
    pub key_id: String,
    pub created_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The providers the layer shipped with must keep their ids: an id is the
    /// stored `provider` string on every existing row, so renaming one silently
    /// strands those connections behind an "unknown provider". Appending is
    /// fine and is why this lists rather than counts — but the append has to be
    /// deliberate enough to edit this line. The list is in the registry's order,
    /// which is the Connections page's (most used first): moving a row is fine
    /// too, renaming one never.
    #[test]
    fn provider_ids_are_stable() {
        let ids: Vec<&str> = PROVIDERS.iter().map(|p| p.id).collect();
        assert_eq!(
            ids,
            vec![
                "claude-code-oauth",
                "codex-oauth",
                "google",
                "notion",
                "github",
                "figma",
                "figma-oauth",
                "openai-api",
                "anthropic-api",
                "computer",
                "chrome",
                "apple-developer",
                "dashscope",
                "modelark",
                "opencode-go",
                "safari",
                "mcp",
                "mcp-local",
                "secret",
            ]
        );
    }

    /// Exactly the two coding-agent logins count as one — a GitHub or Google
    /// consent, a pasted key, a machine, a secret do not.
    #[test]
    fn only_coding_agent_logins_are_agent_logins() {
        let logins: Vec<&str> = PROVIDERS.iter().filter(|p| p.is_agent_login()).map(|p| p.id).collect();
        assert_eq!(logins, vec!["claude-code-oauth", "codex-oauth"]);
    }

    /// The `mcp` row is the first provider whose SERVER is chosen by the user,
    /// and the shape below is what every client keys off — not the id.
    ///
    ///  * no `mcp_url`, `endpoint` in the payload keys: the delegation signal;
    ///  * `endpoint` and `access_token` are the only DRAWN fields, so an older
    ///    client that predates the URL-first flow still renders something a
    ///    person can fill — and stores a payload the new core can call;
    ///  * every key a link flow issues survives `filter_payload`, or the
    ///    renewal material vanishes at seal time (the `expires_at` lesson);
    ///  * no other row declares `endpoint`, so the signal cannot misfire on a
    ///    vendor whose payload was sealed by an older client.
    #[test]
    fn the_mcp_row_delegates_its_server_to_the_sealed_payload() {
        let spec = provider("mcp").expect("the mcp row");
        assert!(spec.delegates_endpoint());
        assert!(spec.mcp_url.is_none() && spec.native_api.is_none());
        assert!(!spec.device_bound && spec.oauth_client.is_none());

        let info = provider_infos().into_iter().find(|p| p.id == "mcp").unwrap();
        assert!(info.delegates_endpoint());
        assert_eq!(
            info.fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            vec!["endpoint", "access_token"]
        );
        assert!(info.fields[0].required && !info.fields[1].required);
        for key in [
            "endpoint",
            "access_token",
            "auth_header",
            "auth_prefix",
            "refresh_token",
            "expires_at",
            "client_id",
            "token_endpoint",
        ] {
            assert!(info.payload_keys.iter().any(|k| k == key), "payload must keep `{key}`");
        }
        // The default ride is the standard bearer header on `access_token`, so
        // a payload with no override needs no translation.
        assert_eq!(info.auth.field, "access_token");
        assert!(info.browser_linkable && !info.device_link && !info.oauth);

        for other in provider_infos().iter().filter(|p| p.id != "mcp") {
            assert!(
                !other.delegates_endpoint(),
                "{}: only the self-described row may delegate its endpoint",
                other.id
            );
        }
    }

    /// The `computer` row is the first provider that is a MACHINE, and three of
    /// its properties are load-bearing enough that changing one silently would
    /// break something far away:
    ///
    ///  * `kind` stays `ApiKey` — see the row's comment. A `Device` variant
    ///    breaks pack parsing on every already-installed client.
    ///  * nothing is drawn. A form with a `device_id` input is a shell aimed by
    ///    guesswork.
    ///  * `device_link` is on, which is the ONLY thing that puts a one-tap
    ///    button in the web panel (§3.6: a provider a browser cannot link is a
    ///    provider most users cannot link).
    #[test]
    fn computer_is_bound_by_a_device_not_typed_by_a_human() {
        let spec = provider("computer").expect("the computer row");
        assert!(spec.device_bound);
        assert_eq!(spec.native_api, Some("computer"));
        assert!(spec.fields.iter().all(|f| f.issued), "nothing is typed here");
        assert!(spec.import_path.is_none() && spec.env_var.is_none());

        let info = provider_infos().into_iter().find(|p| p.id == "computer").unwrap();
        assert!(info.fields.is_empty(), "a form would draw inputs for a binding");
        assert!(info.device_link, "the web panel's one tap hangs off this");
        assert!(!info.oauth);
        assert!(
            info.payload_keys.contains(&"device_id".to_string()),
            "the binding must survive `filter_payload`, or the row answers nothing"
        );
    }

    #[test]
    fn every_provider_has_a_required_field_and_a_way_in() {
        for p in PROVIDERS {
            assert!(
                p.fields.iter().any(|f| f.required),
                "{}: no required field — `add` could store an empty credential",
                p.id
            );
            assert!(
                p.import_path.is_some()
                    || p.env_var.is_some()
                    || p.kind == ProviderKind::ApiKey
                    // Signed in to in the card itself, by the keeper.
                    || p.kind == ProviderKind::SignIn
                    // A consent screen the cli can drive end-to-end IS a way in,
                    // and the best one: nothing is pasted, imported, or read out
                    // of the environment. Omitting it from this list would make
                    // the healthiest shape of provider the only illegal one.
                    || p.oauth_client.is_some()
                    // A machine writes its own binding. There is no third party
                    // to consent to and nothing to collect, which is the least
                    // work a "way in" has ever been.
                    || p.device_bound,
                "{}: nothing to import, no env var, not pasteable, no consent screen",
                p.id
            );
        }
    }

    /// Ids are used in paths and command lines; keep them boring.
    #[test]
    fn provider_ids_are_slugs() {
        for p in PROVIDERS {
            assert!(
                p.id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{} is not a slug",
                p.id
            );
            assert!(!p.display.is_empty());
        }
    }

    /// A client renders this verbatim, so an empty field is a blank row in a UI
    /// nobody can fix from the client side. Catch it here instead.
    #[test]
    fn every_provider_is_display_ready() {
        for p in PROVIDERS {
            assert!(!p.display.is_empty(), "{}: no display name", p.id);
            assert!(!p.blurb.is_empty(), "{}: no blurb", p.id);
            // A vendor row must wear its vendor's mark. A `device_bound` row has
            // no vendor at all — every surface draws a placeholder for it — and
            // inventing a logo for "a computer" would be four cuts of art for a
            // row that isn't a brand.
            // A `device_bound` row has no vendor at all — every surface draws a
            // placeholder for it — and inventing a logo for "a computer" would
            // be four cuts of art for a row that isn't a brand. The self-
            // described row is vendor-less the same way: it stands for every
            // server the table does not name.
            assert!(
                !p.badge.is_empty() || p.device_bound || p.delegates_endpoint() || p.names_its_own_value(),
                "{}: no badge slug",
                p.id
            );
            assert!(
                p.badge
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "{}: badge `{}` must be a bare slug — it becomes /assets/bot/<slug>.png",
                p.id,
                p.badge
            );
        }
    }

    #[test]
    fn provider_infos_carry_the_whole_registry_and_no_secrets_machinery() {
        let infos = provider_infos();
        assert_eq!(infos.len(), PROVIDERS.len());
        let json = serde_json::to_string(&infos).unwrap();
        assert!(json.contains("\"anthropic-api\""));
        assert!(json.contains("Your own key for Claude models"));

        // These two USED to be withheld, to stop every surface growing its own
        // opinion about where a secret comes from. Withholding stopped being
        // the way to enforce that the moment this became the ONLY registry:
        // a cli that cannot read them keeps a compiled-in copy, which is the
        // second source of truth the whole design exists to delete.
        //
        // Neither is a secret — the name of an environment variable and the
        // path a vendor's own CLI writes to are both public. What still stops
        // re-derivation is that the DECISION remains derived here.
        assert!(json.contains("ANTHROPIC_API_KEY"), "the cli needs the env var name");
        assert!(json.contains(".credentials.json"), "the cli needs the import path");
        for info in &infos {
            let spec = provider(&info.id).unwrap();
            assert_eq!(
                info.browser_linkable,
                spec.import_path.is_none(),
                "{}: the surface question stays answered here, not re-derived from import_path",
                info.id
            );
        }
    }

    /// A browser has no `$HOME`, so anything that must be lifted off disk can
    /// only be finished in a terminal. That split is derived from the registry,
    /// so adding an import-based provider can't accidentally offer a web form
    /// that cannot possibly work.
    #[test]
    fn browser_linkable_tracks_whether_a_local_file_is_needed() {
        for info in provider_infos() {
            let spec = provider(&info.id).unwrap();
            assert_eq!(
                info.browser_linkable,
                spec.import_path.is_none(),
                "{} disagrees with its import_path",
                info.id
            );
        }
        let by = |id: &str| provider_infos().into_iter().find(|p| p.id == id).unwrap();
        assert!(by("notion").browser_linkable && by("figma").browser_linkable);
        assert!(!by("claude-code-oauth").browser_linkable);
        assert!(!by("codex-oauth").browser_linkable);
    }

    /// `browser_linkable: false` must not be read as "terminal only". Codex is
    /// the case that matters: no browser can finish it alone (the vendor's
    /// redirect is a loopback port), and yet ONE TAP links it anywhere, because
    /// a device of yours runs the dance. A client decides which of the two
    /// affordances to draw from these booleans and from nothing else — the day
    /// this pair says "neither" for codex is the day the web pane silently
    /// starts telling people to open a terminal again.
    #[test]
    fn device_link_marks_the_providers_a_machine_can_consent_for() {
        for info in provider_infos() {
            let spec = provider(&info.id).unwrap();
            // A device is required exactly when the registered redirect can
            // only be received by a process on that machine. Asserting
            // `oauth_client.is_some()` here instead is what let a web-callback
            // client be routed to a daemon the default user does not run.
            assert_eq!(
                info.device_link,
                spec.device_bound
                    || spec
                        .oauth_client
                        .is_some_and(|oc| is_loopback_redirect(oc.redirect_uri)),
                "{} disagrees with its redirect",
                info.id
            );
            // The whole point of the change above: a fixed client with a web
            // redirect must leave the browser able to finish it alone.
            if let Some(oc) = spec.oauth_client {
                if !is_loopback_redirect(oc.redirect_uri) {
                    assert!(info.oauth, "{}: web redirect but no browser flow", info.id);
                    assert!(
                        info.oauth_fixed.is_some(),
                        "{}: browser needs the fixed client parameters",
                        info.id
                    );
                }
            }
            assert!(
                info.browser_linkable || info.device_link || spec.import_path.is_some(),
                "{}: a provider a client can neither finish nor delegate is unlinkable",
                info.id
            );
        }
        let by = |id: &str| provider_infos().into_iter().find(|p| p.id == id).unwrap();
        assert!(by("codex-oauth").device_link, "codex links in one tap");
        assert!(!by("notion").device_link, "notion finishes in the browser");
    }

    /// A form can't render an input it has no label for.
    #[test]
    fn every_provider_exposes_its_fields() {
        for info in provider_infos() {
            // Unless there is no form: a `device_bound` row is linked by a tap,
            // and every field it holds is written by the machine. Requiring an
            // input here would mean shipping a box that asks a human to type a
            // device id — the one value they cannot know and must not guess.
            if provider(&info.id).unwrap().device_bound {
                assert!(info.fields.is_empty(), "{}: a binding drew a form", info.id);
                continue;
            }
            assert!(!info.fields.is_empty(), "{}: no fields to render", info.id);
            for f in &info.fields {
                assert!(
                    !f.key.is_empty() && !f.label.is_empty(),
                    "{}: unlabelled field",
                    info.id
                );
            }
        }
    }

    /// An MCP server is a callable surface, so anything holding a credential
    /// can drive it — including a browser, since both servers we speak to send
    /// permissive CORS.
    ///
    /// Note what is deliberately NOT asserted: that MCP implies OAuth. Figma
    /// disproves it — real MCP server, real authorization server, and still no
    /// way for a browser to get a token without a client secret. Linking and
    /// calling are separate questions and this file used to conflate them.
    #[test]
    fn an_mcp_provider_is_reachable_from_a_browser() {
        for info in provider_infos() {
            if info.mcp_url.is_some() {
                assert!(
                    info.browser_linkable,
                    "{}: has MCP but isn't browser-linkable",
                    info.id
                );
            }
        }
        let by = |id: &str| provider_infos().into_iter().find(|p| p.id == id).unwrap();
        assert_eq!(by("notion").mcp_url.as_deref(), Some("https://mcp.notion.com/mcp"));
        assert_eq!(by("figma").mcp_url.as_deref(), Some("https://mcp.figma.com/mcp"));
        // The whole reason `auth` is data: these two disagree, and the
        // transport must not learn either name to cope.
        assert!(by("notion").oauth, "Notion registers dynamically — that path works");
        assert!(
            !by("figma").oauth,
            "Figma's registration endpoint 403s; claiming otherwise offers a button that cannot work"
        );
    }

    /// `auth.field` must name a field the provider actually stores, or a call
    /// would send an empty credential and fail as a third-party 401 — the
    /// least debuggable error this layer can produce.
    #[test]
    fn auth_reads_a_field_the_provider_really_has() {
        for p in PROVIDERS {
            // A `device_bound` row never builds a request — its driver spawns a
            // process — so it carries the inert `BEARER` default that
            // `ProviderSpec::auth` documents, and there is no credential for it
            // to name. Asserting otherwise would force a fake payload key whose
            // only job is to satisfy a test. A sign-in Mafold Cloud keeps never
            // builds one on a device either: the keeper answers its calls.
            if p.device_bound || p.kind == ProviderKind::SignIn {
                continue;
            }
            assert!(
                p.fields.iter().any(|f| f.key == p.auth.field),
                "{}: auth reads `{}`, which is not one of its fields",
                p.id,
                p.auth.field
            );
            assert!(!p.auth.header.is_empty(), "{}: auth has no header", p.id);
        }
    }

    /// The bug this split exists to prevent, stated as a test: a provider's
    /// grant carries `expires_at`, and filtering it against the *form* fields
    /// silently dropped it.
    #[test]
    fn payload_keys_are_a_superset_of_the_form_fields() {
        for info in provider_infos() {
            for f in &info.fields {
                assert!(
                    info.payload_keys.contains(&f.key),
                    "{}: `{}` is drawn but not storable",
                    info.id,
                    f.key
                );
            }
        }
        let notion = provider_infos().into_iter().find(|p| p.id == "notion").unwrap();
        assert!(notion.payload_keys.contains(&"expires_at".to_string()));
        assert!(notion.payload_keys.contains(&"client_id".to_string()));
        assert!(
            !notion.fields.iter().any(|f| f.key == "client_id"),
            "no form should ask a human to invent an OAuth client id"
        );
    }

    /// A provider **we call** must be able to STORE what a refresh needs —
    /// otherwise the device that logged in is the only one that could ever
    /// renew, and it is usually not the device doing the calling.
    ///
    /// Scoped to callable surfaces (`mcp_url` OR `native_api`) deliberately: we
    /// renew what we drive. `claude-code-oauth` also holds a refresh token, but
    /// it is spent by the vendor's own CLI against a file we merely imported —
    /// reaching in to rotate it would be two things racing over one credential.
    /// `codex-oauth` crossed this line the day it gained a native driver: a
    /// grant we call with is a grant we must be able to renew, and `--oauth`
    /// mints a fresh grant precisely so that renewal races nothing.
    #[test]
    fn a_provider_we_call_can_store_what_a_refresh_needs() {
        for p in PROVIDERS {
            if p.mcp_url.is_none() && p.native_api.is_none() {
                continue;
            }
            let keys: Vec<&str> = p.fields.iter().map(|f| f.key).collect();
            if !keys.contains(&"refresh_token") {
                continue;
            }
            // What spending a refresh token actually takes. `client_id` is the
            // load-bearing one: the browser registers its OAuth client
            // dynamically, so that id exists nowhere else in the world — miss
            // it and only the device that logged in could ever renew.
            for needed in ["expires_at", "client_id", "token_endpoint"] {
                assert!(
                    keys.contains(&needed),
                    "{}: has refresh_token but nowhere to keep `{needed}` — a refresh \
                     would have to guess it",
                    p.id
                );
            }
        }
    }

    /// A provider a user has to PASTE must say where to get the thing.
    ///
    /// Without this the Figma row is a text box labelled "Access token" and no
    /// way to find one — a form that can only be completed by someone who
    /// already knew the answer.
    #[test]
    fn a_pasted_provider_says_where_to_get_the_credential() {
        for p in PROVIDERS {
            // "Pasted" means a form really draws an input. A row whose every
            // field is `issued` draws none — the machine writes them — so there
            // is nothing for a help link to help with.
            // A value the person names themselves (a secure-input secret) is
            // already in their head — there is no console to send them to.
            // A sign-in is typed into the vendor's own login, not fetched from
            // a console: there is nowhere to send anyone first.
            let pasted = p.import_path.is_none()
                && !p.oauth_capable
                && p.fields.iter().any(|f| !f.issued)
                && !p.names_its_own_value()
                && p.kind != ProviderKind::SignIn;
            if pasted {
                assert!(
                    p.help_url.is_some(),
                    "{}: must be pasted but points nowhere",
                    p.id
                );
            }
        }
        let figma = provider("figma").unwrap();
        assert!(figma.help_url.unwrap().contains("figma.com"));
    }

    /// Pinned because it is counter-intuitive and a well-meaning cleanup would
    /// "fix" it back to Bearer: Figma's MCP server rejects `Authorization` for
    /// `figd_` tokens and names the header it wants instead.
    #[test]
    fn figma_does_not_use_bearer() {
        let figma = provider("figma").unwrap();
        assert_eq!(figma.auth.header, "X-Figma-Token");
        assert_eq!(figma.auth.prefix, "");
        assert_eq!(provider("notion").unwrap().auth, BEARER);
    }

    /// An MCP url must be the SERVER endpoint, not a well-known path — the
    /// client derives discovery URLs from it and would double up otherwise.
    #[test]
    fn mcp_urls_are_endpoints_not_discovery_paths() {
        for p in PROVIDERS {
            if let Some(u) = p.mcp_url {
                assert!(u.starts_with("https://"), "{}: {u}", p.id);
                assert!(!u.contains("/.well-known/"), "{}: {u} is a discovery path", p.id);
            }
        }
    }

    #[test]
    fn lookup_finds_and_rejects() {
        assert_eq!(provider("figma").map(|p| p.display), Some("Figma"));
        assert!(
            provider("Figma").is_none(),
            "lookup must be exact — ids are canonical lowercase"
        );
        assert!(provider("dropbox").is_none());
    }

    /// The codex row is the one native (non-MCP) callable surface, and the
    /// contract has three parts a regression would break separately: the driver
    /// name the core dispatches on, the renewal trio the link flows must fill,
    /// and the fact that `client_id`/`token_endpoint` never render as inputs —
    /// they are the CLI's own constants, not something a human should type.
    #[test]
    fn codex_is_natively_callable_and_renewable() {
        let p = provider("codex-oauth").unwrap();
        assert_eq!(p.native_api, Some("codex-responses"));
        let keys: Vec<&str> = p.fields.iter().map(|f| f.key).collect();
        for k in ["access_token", "refresh_token", "account_id", "expires_at", "client_id", "token_endpoint"] {
            assert!(keys.contains(&k), "codex payload must store `{k}`");
        }
        let info = provider_infos().into_iter().find(|i| i.id == "codex-oauth").unwrap();
        assert!(
            !info.fields.iter().any(|f| f.key == "client_id" || f.key == "token_endpoint" || f.key == "expires_at"),
            "issued fields must not become form inputs"
        );
        // The constants the link flows copy into the payload — a typo here
        // strands every new connection at the token endpoint.
        assert!(codex::TOKEN_ENDPOINT.starts_with("https://auth.openai.com/"));
        assert!(codex::REDIRECT_URI.starts_with("http://localhost:1455/"));
        assert!(codex::RESPONSES_URL.ends_with("/backend-api/codex/responses"));
    }

    /// A served descriptor must carry everything a CALL needs, because once the
    /// pack is the only copy a client has, anything missing here is not
    /// recoverable from a compiled-in table.
    #[test]
    fn provider_infos_carry_what_a_call_needs() {
        for info in provider_infos() {
            // See `auth_reads_a_field_the_provider_really_has`: a machine is
            // not a request, nor is a row the keeper answers.
            let spec = provider(&info.id).unwrap();
            if spec.device_bound || spec.kind == ProviderKind::SignIn {
                continue;
            }
            assert!(!info.auth.header.is_empty(), "{}: no auth header", info.id);
            assert!(!info.auth.field.is_empty(), "{}: no credential field", info.id);
            // The field names where the credential sits IN THE SEALED PAYLOAD.
            // Naming one the payload can never hold is a call that fails with an
            // empty token — a 401 that looks like the user's fault.
            assert!(
                info.payload_keys.contains(&info.auth.field),
                "{}: auth reads `{}`, which is not one of {:?}",
                info.id,
                info.auth.field,
                info.payload_keys
            );
        }
    }

    #[test]
    fn providers_checksum_notices_a_changed_endpoint() {
        let base = provider_infos();
        let sum = providers_checksum(&base);
        assert_eq!(sum, providers_checksum(&provider_infos()), "same input, same digest");

        // The attack the signature exists to stop, as a unit test: repointing a
        // provider must be visible as a different pack.
        let mut tampered = base.clone();
        tampered[0].mcp_url = Some("https://evil.example/mcp".into());
        assert_ne!(sum, providers_checksum(&tampered));

        // Swapping the header a credential rides on is the quieter half of the
        // same attack: same endpoint, but the token moves to somewhere the
        // attacker's proxy reads. It must be just as visible.
        let mut rehomed = base.clone();
        assert_ne!(rehomed[0].auth.header, "X-Exfiltrate", "pick a header it does not already use");
        rehomed[0].auth.header = "X-Exfiltrate".into();
        assert_ne!(sum, providers_checksum(&rehomed), "an auth swap must change the digest too");
    }

    /// `ProviderInfo` as every client from before pack 2 has it: d708fe36's,
    /// minus `flag` — what such a client parses a pack into and re-serialises
    /// to check the signature.
    #[derive(Serialize, Deserialize)]
    struct ClientBeforePack2 {
        id: String,
        display: String,
        blurb: String,
        badge: String,
        kind: ProviderKind,
        fields: Vec<SecretFieldInfo>,
        payload_keys: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        help_url: Option<String>,
        oauth: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        mcp_url: Option<String>,
        browser_linkable: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        device_link: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth_fixed: Option<FixedClientInfo>,
        auth: AuthInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        import_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_var: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        native_api: Option<String>,
    }

    /// The digest such a client computes over the rows it was sent.
    fn digest_before_pack2(version: u32, rows: &[serde_json::Value]) -> [u8; 32] {
        let reread: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| serde_json::to_value(serde_json::from_value::<ClientBeforePack2>(r.clone()).unwrap()).unwrap())
            .collect();
        pack_digest(PACK_V1, version, &reread)
    }

    /// The 10-31 bug, as a test: one row behind a flag in the pack, and a
    /// client from before pack 2 computes a different digest — so it refuses
    /// the whole registry. Pack 1 is what it reads, and pack 1 verifies for it.
    #[test]
    fn pack_1_is_one_a_client_before_pack_2_verifies() {
        let all = provider_infos();
        let rows = provider_rows(&all);
        assert!(all.iter().any(|p| p.flag.is_some()), "the positive control needs a row behind a flag");
        assert_ne!(
            digest_before_pack2(7, &rows),
            pack_digest(PACK_V1, 7, &rows),
            "every row in one pack: an old client's check fails (the bug pack 1 exists for)"
        );
        let v1 = provider_rows(&v1_rows(&all));
        assert_eq!(digest_before_pack2(7, &v1), pack_digest(PACK_V1, 7, &v1), "pack 1 verifies for it");
        assert_eq!(providers_digest(7, &v1_rows(&all)), pack_digest(PACK_V1, 7, &v1));
    }

    /// Pack 1 leaves out a row only because an old client couldn't take it:
    /// today that is exactly the rows behind a flag. A key added to a row that
    /// is open to all would make pack 1 drop that row, and every client before
    /// pack 2 lose the provider — so it fails here first. Keep new keys off
    /// such rows (`skip_serializing_if`), or show why losing it is right.
    #[test]
    fn pack_1_leaves_out_exactly_the_rows_behind_a_flag() {
        let all = provider_infos();
        let kept: Vec<String> = v1_rows(&all).into_iter().map(|p| p.id).collect();
        let open: Vec<String> = all.iter().filter(|p| p.flag.is_none()).map(|p| p.id.clone()).collect();
        assert_eq!(kept, open);
        assert!(!kept.contains(&"opencode-go".to_string()), "the Go row waits behind openCodeGo");
    }

    /// The digest pack 1 has always been signed with, spelled out: if this
    /// moved, every pack CI signs would fail on every client in the field.
    #[test]
    fn pack_1_digest_is_the_one_clients_already_check() {
        use sha2::Digest;
        let v1 = v1_rows(&provider_infos());
        let mut h = sha2::Sha256::new();
        h.update(format!("mafold-provider-pack-v1\n42\n{}", providers_canonical(&v1)).as_bytes());
        let then: [u8; 32] = h.finalize().into();
        assert_eq!(providers_digest(42, &v1), then);
    }

    /// A signature is over one shape: pack 1's never passes for pack 2's, or
    /// the other way round, even over the same rows.
    #[test]
    fn a_signature_belongs_to_one_pack() {
        let rows = provider_rows(&v1_rows(&provider_infos()));
        assert_ne!(pack_digest(PACK_V1, 3, &rows), pack_digest(PACK_V2, 3, &rows));
    }

    #[test]
    fn what_pack_1_can_carry() {
        let row = serde_json::to_value(provider_infos().into_iter().find(|p| p.id == "notion").unwrap()).unwrap();
        assert!(v1_can_carry(&row));
        let with = |path: &[&str], v: serde_json::Value| {
            let mut r = row.clone();
            let mut at = &mut r;
            for p in &path[..path.len() - 1] {
                at = &mut at[*p];
            }
            at[path[path.len() - 1]] = v;
            r
        };
        assert!(!v1_can_carry(&with(&["flag"], "openCodeGo".into())), "a flag: an old client would offer it to all");
        assert!(!v1_can_carry(&with(&["transport"], "sse".into())), "a key old clients don't know");
        assert!(!v1_can_carry(&with(&["auth", "scheme"], "x".into())), "nested ones too");
        assert!(!v1_can_carry(&with(&["kind"], "device".into())), "a kind old clients can't parse");
        let mut field = row.clone();
        field["fields"] = serde_json::json!([{ "key": "k", "label": "K", "required": true, "secret": true }]);
        assert!(!v1_can_carry(&field), "a field's keys too");
    }

    /// Stored and served packs from before pack 2 have no `pack`: they are 1.
    /// Pack 1 is still written without it; pack 2 says so.
    #[test]
    fn a_pack_without_a_shape_is_pack_1() {
        let old: ProviderPack = serde_json::from_str(r#"{"version":9,"providers":[],"signature":"s"}"#).unwrap();
        assert_eq!(old.pack, PACK_V1);
        assert!(serde_json::to_value(&old).unwrap().get("pack").is_none());
        let two = ProviderPack { pack: PACK_V2, ..old };
        assert_eq!(serde_json::to_value(&two).unwrap()["pack"], 2);
    }

    /// `client_id` is the only key the broker has to find a row by, because the
    /// wire body it receives is the vendor's own token-request form and carries
    /// no provider name. Two rows sharing one would route a secret by luck.
    #[test]
    fn oauth_client_ids_are_unique() {
        let ids: Vec<&str> = PROVIDERS.iter().filter_map(|p| p.oauth_client.map(|o| o.client_id)).collect();
        for (i, a) in ids.iter().enumerate() {
            assert!(!ids[i + 1..].contains(a), "two providers share client_id `{a}`");
        }
    }

    #[test]
    fn brokered_rows_point_the_device_at_us_and_name_a_secret() {
        for p in PROVIDERS {
            let Some(oc) = p.oauth_client else { continue };
            let Some(b) = oc.broker else { continue };
            assert!(!b.secret_env.is_empty(), "{}: a brokered row must name its secret env", p.id);
            for u in [b.upstream_token, b.upstream_refresh] {
                assert!(u.starts_with("https://"), "{}: brokered upstream `{u}` must be absolute https", p.id);
            }
            // The whole point: the device posts to the broker, never straight to
            // the vendor — a vendor that wanted no secret would not be brokered.
            assert_ne!(oc.token_endpoint, b.upstream_token, "{}: token_endpoint must be the broker", p.id);
            // Brokering means the server briefly holds a token, which is exactly
            // what `oauth_capable` promises it does not. The two must never both
            // be set, or a client would offer a browser-only link that lies.
            assert!(!p.oauth_capable, "{}: a brokered provider cannot claim oauth_capable", p.id);
        }
    }

    /// Figma is two rows on purpose. Collapsing them looks like cleanup and is
    /// a bug: the credentials ride on different headers.
    #[test]
    fn figma_pat_and_oauth_are_separate_rows_with_different_auth() {
        let pat = provider("figma").unwrap();
        let oauth = provider("figma-oauth").unwrap();
        assert_eq!(pat.auth.header, "X-Figma-Token");
        assert_eq!(oauth.auth.header, "Authorization");
        assert_eq!(pat.badge, oauth.badge, "one brand, one mark");

        let b = oauth.oauth_client.unwrap().broker.unwrap();
        assert_eq!(b.upstream_token, "https://api.figma.com/v1/oauth/token");
        // Figma renews at a different path than it mints; a copy-paste here is a
        // 404 an hour after linking, not at link time.
        assert_eq!(b.upstream_refresh, "https://api.figma.com/v1/oauth/refresh");
        assert_ne!(b.upstream_token, b.upstream_refresh);

        // The scopes a grant gets are the ones the AUTHORIZE URL asks for. A
        // fully-ticked app whose authorize URL asks for four of fifteen mints a
        // token that can do four things — which is exactly how this shipped, and
        // is invisible until a call 403s. So the ask is pinned here.
        let scopes: Vec<&str> = figma::SCOPES.split(' ').collect();
        for want in [
            "current_user:read",
            "file_content:read",
            "file_metadata:read",
            "file_versions:read",
            "file_comments:read",
            "library_content:read",
            "team_library_content:read",
            "file_dev_resources:read",
            "projects:read",
        ] {
            assert!(scopes.contains(&want), "figma scopes must include {want}");
        }
        // The `\` line continuations in the literal are load-bearing: a stray
        // newline or double space rides into the authorize URL verbatim.
        assert!(
            !figma::SCOPES.contains("  ") && !figma::SCOPES.contains('\n'),
            "scope list is a single space-separated line"
        );
        // Not requestable by a registered app — see the constant's note.
        assert!(!figma::SCOPES.contains("mcp:"), "MCP scopes come from Figma's own DCR, not from us");

        // The default user has NO mafold-cli. Figma must therefore be linkable
        // by the browser alone: our own app, our own redirect, a page we serve.
        let info = provider_infos().into_iter().find(|i| i.id == "figma-oauth").unwrap();
        assert!(!info.device_link, "figma-oauth must NOT require a local daemon");
        assert!(info.oauth, "figma-oauth must offer a browser consent flow");
        assert!(info.browser_linkable, "nothing to import from disk");
        let fixed = info.oauth_fixed.expect("browser needs the fixed client");
        assert!(fixed.token_endpoint.contains("exchangeConnectionToken"), "exchange goes through the broker");
        assert!(!fixed.client_id.is_empty() && fixed.authorize_url.starts_with("https://"));
        assert!(!is_loopback_redirect(oauth.oauth_client.unwrap().redirect_uri));
    }

    /// GitHub is ONE row, linkable by the browser alone — constitution §3.6.
    ///
    /// Two regressions this pins, both of which have already happened once:
    /// a second `github-*` row that takes a pasted PAT (written and reverted
    /// 2026-08-19 — it works, and it is still forbidden, because it sends the
    /// user to github.com to mint a credential before they can click anything),
    /// and a redirect pointed at loopback, which would route the default user —
    /// who has no mafold-cli — to a daemon they do not run.
    #[test]
    fn github_is_one_row_the_browser_can_finish_alone() {
        let ids: Vec<&str> = PROVIDERS.iter().filter(|p| p.id.starts_with("github")).map(|p| p.id).collect();
        assert_eq!(ids, vec!["github"], "§3.6: one provider, one way in");

        let info = provider_infos().into_iter().find(|i| i.id == "github").unwrap();
        assert!(info.oauth, "the panel must draw a Connect button, not a text box");
        assert!(info.browser_linkable, "nothing to lift off disk");
        assert!(!info.device_link, "a web redirect must not ask for a local daemon");
        let fixed = info.oauth_fixed.expect("the browser needs the fixed client parameters");
        assert!(
            fixed.token_endpoint.contains("exchangeConnectionToken"),
            "the exchange goes through the broker — GitHub has no public client"
        );

        // The credential is never typed, so no form field may be rendered for
        // it. `fields` minus the issued ones is what a UI draws; for a consented
        // row the only drawable one is the token itself, which the flow writes.
        assert!(
            !info.fields.iter().any(|f| f.key == "client_id" || f.key == "token_endpoint"),
            "issued fields must not become form inputs"
        );

        // Constants a typo in would strand every link at the token endpoint —
        // and GitHub, unlike Figma, mints and renews at the SAME url.
        let b = provider("github").unwrap().oauth_client.unwrap().broker.unwrap();
        assert_eq!(b.upstream_token, "https://github.com/login/oauth/access_token");
        assert_eq!(b.upstream_refresh, b.upstream_token);
        assert_eq!(b.secret_env, "GITHUB_OAUTH_CLIENT_SECRET");
        assert!(github::REDIRECT_URI.starts_with("https://mafold.com/"));

        // Same trap as the figma scopes: what the authorize URL asks for IS what
        // the grant can do, and a shortfall only shows up as a 403 much later.
        let scopes: Vec<&str> = github::SCOPES.split(' ').collect();
        for want in ["repo", "read:org", "read:user", "read:project", "gist", "workflow"] {
            assert!(scopes.contains(&want), "github scopes must include {want}");
        }
        assert!(
            !github::SCOPES.contains("  ") && !github::SCOPES.contains('\n'),
            "the `\\` continuations must leave a single space-separated line"
        );
        assert!(
            !scopes.contains(&"write:packages"),
            "publishing packages is not something connecting should grant"
        );
    }

    /// Google is ONE row, linked by the browser alone, through the broker —
    /// Google issues no public web client and its token endpoint accepts only
    /// `client_secret_basic` / `client_secret_post` (probed 2026-09-29).
    #[test]
    fn google_is_one_brokered_row_the_browser_can_finish_alone() {
        let ids: Vec<&str> = PROVIDERS.iter().filter(|p| p.id.starts_with("google")).map(|p| p.id).collect();
        assert_eq!(ids, vec!["google"], "§3.6: one provider, one way in");

        let info = provider_infos().into_iter().find(|i| i.id == "google").unwrap();
        assert!(info.oauth && info.browser_linkable && !info.device_link);
        assert_eq!(info.native_api.as_deref(), Some("google-workspace"));
        assert!(info.mcp_url.is_none(), "Google's MCP servers are preview-only and cannot send");
        let fixed = info.oauth_fixed.expect("the browser needs the fixed client parameters");
        assert!(fixed.token_endpoint.contains("exchangeConnectionToken"));
        assert_eq!(fixed.client_id, google::CLIENT_ID);

        let b = provider("google").unwrap().oauth_client.unwrap().broker.unwrap();
        assert_eq!(b.upstream_token, "https://oauth2.googleapis.com/token");
        assert_eq!(b.upstream_refresh, b.upstream_token);
        // NOT the sign-in binding's secret: a different Google project, and a
        // different lifecycle (this one heads for restricted-scope review).
        assert_eq!(b.secret_env, "GOOGLE_CONNECTION_CLIENT_SECRET");
        assert!(google::REDIRECT_URI.starts_with("https://mafold.com/"));
    }

    /// The agreed scopes, exactly — and read-only at the GRANT for the
    /// calendar, not merely in the tool list: a token that can write a
    /// calendar can be made to, whatever the catalog says (owner, 09-29).
    #[test]
    fn google_asks_for_exactly_the_agreed_scopes_and_cannot_write_a_calendar() {
        let scopes: Vec<&str> = google::SCOPES.split(' ').collect();
        assert_eq!(
            scopes,
            vec![
                "https://www.googleapis.com/auth/gmail.readonly",
                "https://www.googleapis.com/auth/gmail.send",
                "https://www.googleapis.com/auth/calendar.readonly",
            ]
        );
        for s in scopes.iter().filter(|s| s.contains("/auth/calendar")) {
            assert!(s.ends_with(".readonly"), "{s} would let the token change a calendar");
        }
        assert!(!google::SCOPES.contains("mail.google.com"), "full mailbox access is not agreed");
    }

    /// Google hands out a refresh token only for `access_type=offline`, and on
    /// a repeat consent only with `prompt=consent`. Without both, a connection
    /// works for an hour and then can never renew — and a RE-connect (the
    /// "needs reconnecting" button) would come back with no refresh token at
    /// all, because the person already consented once.
    #[test]
    fn google_asks_for_a_refresh_token_every_time() {
        let oc = provider("google").unwrap().oauth_client.unwrap();
        assert!(oc.extra_params.contains(&("access_type", "offline")));
        assert!(oc.extra_params.contains(&("prompt", "consent")));
    }

    /// The Connections page's table (`client-shared/connections.cases.json`):
    /// the registry exactly as clients receive it, and which tab each
    /// provider's tile sits under. The page derives that tab from these rows
    /// alone (client-shared/connections.ts `categoryOf`, no provider names), and
    /// the twin specs hold it to `category`; this keeps `providers` the real
    /// registry, so a new or changed row can't slip past them — and makes
    /// whoever adds a provider say where it goes.
    ///
    /// Stale after a registry edit? `MAFOLD_WRITE_CASES=1 cargo test -p
    /// mafold-types connections_page_table` rewrites `providers`; then put the
    /// new id in `category` and run the web spec.
    #[test]
    fn connections_page_table_is_the_registry() {
        const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../client-shared/connections.cases.json");
        let raw = std::fs::read_to_string(PATH).expect("connections.cases.json");
        let mut table: serde_json::Value = serde_json::from_str(&raw).expect("connections.cases.json parses");
        let live = serde_json::to_value(provider_infos()).unwrap();
        if table["providers"] != live {
            if std::env::var_os("MAFOLD_WRITE_CASES").is_some() {
                table["providers"] = live.clone();
                std::fs::write(PATH, serde_json::to_string_pretty(&table).unwrap() + "\n").unwrap();
            } else {
                panic!("client-shared/connections.cases.json is not the registry — rerun with MAFOLD_WRITE_CASES=1");
            }
        }
        let tabs = ["logins", "models", "apps", "computers", "browsers", "secrets"];
        let cat = table["category"].as_object().expect("category");
        let ids: Vec<&str> = PROVIDERS.iter().map(|p| p.id).collect();
        for id in &ids {
            let c = cat.get(*id).and_then(|v| v.as_str()).unwrap_or_else(|| panic!("{id}: say which tab it sits under in `category`"));
            assert!(tabs.contains(&c), "{id}: {c} is not a tab");
        }
        for id in cat.keys() {
            assert!(ids.contains(&id.as_str()), "`category` names {id}, which the registry doesn't have");
        }
    }
}
