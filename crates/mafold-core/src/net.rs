//! RPC to the Mafold API — the sync engine's REST layer, IN THE CORE.
//! `POST {base}/{method}` with a Bearer token + JSON body, unwrapping the bot-API
//! `{ok, result}` envelope. One signature, two transports: native = reqwest,
//! wasm = gloo-net (browser fetch).
//!
//! Two error surfaces:
//! - `rpc` (legacy, `Result<_, String>`): kept verbatim for the existing FFI
//!   exports (`lib.rs::rpc`, `set_language`) — the flat string collapses every
//!   failure class.
//! - `rpc_ex` (`Result<_, RpcError>`): structured — callers can tell a
//!   CONNECT-phase failure (request never left the machine → blind retry is
//!   safe; the botCreateDraft retry in mafold-cli depends on this) from an
//!   api-level `{ok:false}` (the RAW envelope is preserved so clients can parse
//!   `error_code`/`description` for typed errors, e.g. web's `ApiError`).
//!
//! It also carries a plain [`http`] helper for the ONE thing that is not the
//! Mafold API: talking to a provider's MCP server (see `mcp.rs`). That traffic
//! has no `{ok, result}` envelope, no Mafold token, and a different host per
//! call — but it wants the same two-transport split and the same pooled native
//! client, so it lives here rather than in a near-duplicate module.

/// Structured RPC failure. See the module doc for why each class exists.
#[derive(Debug, Clone)]
pub enum RpcError {
    /// Rejected before any I/O: the method name isn't in the api's route table
    /// (`methods::KNOWN_METHODS`). A typo caught at the core boundary instead
    /// of a confusing server 404.
    UnknownMethod(String),
    /// TCP/TLS connect phase failed — the server saw nothing, retrying blindly
    /// cannot duplicate anything.
    Connect(String),
    /// Any other transport failure (timeout, dropped response, non-JSON reply).
    /// NOT retry-safe for non-idempotent calls: the request may have landed.
    Transport(String),
    /// The server answered `{ok:false}` — carries the RAW envelope text so the
    /// caller can extract `error_code` / `description` / `error.message`.
    Api(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::UnknownMethod(m) => write!(f, "unknown method: {m}"),
            RpcError::Connect(e) => write!(f, "connect failed: {e}"),
            RpcError::Transport(e) => write!(f, "transport failed: {e}"),
            RpcError::Api(env) => {
                // Prefer the human `description` from the envelope when present.
                let desc = serde_json::from_str::<serde_json::Value>(env)
                    .ok()
                    .and_then(|v| {
                        v.get("description")
                            .and_then(serde_json::Value::as_str)
                            .map(String::from)
                            .or_else(|| {
                                v.get("error").and_then(serde_json::Value::as_str).map(String::from)
                            })
                    });
                write!(f, "{}", desc.unwrap_or_else(|| env.clone()))
            }
        }
    }
}
impl std::error::Error for RpcError {}

/// Turn one HTTP reply into a result, using the STATUS as well as the body.
///
/// The status matters because the most common non-JSON reply has no body at all:
/// a route the server doesn't serve. Axum answers an unknown path with a bare
/// `404` and zero bytes, so parsing the body alone produced
/// `non-JSON reply:` — a message with nothing after the colon, naming neither
/// the method nor the status. That is the exact shape a client sees whenever it
/// ships ahead of the api, which is now the normal case (web deploys to
/// Cloudflare and the cli self-updates in seconds; the api rides a tag train),
/// so it deserves to say so in words instead of looking like corruption.
fn unwrap_envelope_ex(status: u16, method: &str, text: String) -> Result<String, RpcError> {
    // Not JSON at all (e.g. axum's plain-text 422 param rejection, or an empty
    // 404 body): surface the server's own words when it had any, and the status
    // when it didn't.
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
        let snippet: String = text.trim().chars().take(200).collect();
        RpcError::Transport(match (status, snippet.is_empty()) {
            (404, _) => format!(
                "{method}: this server has no such method (404) — it is older than this client"
            ),
            (_, true) => format!("{method}: HTTP {status} with an empty body"),
            (_, false) => format!("{method}: HTTP {status} — {snippet}"),
        })
    })?;
    if v.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(v.get("result").map(|r| r.to_string()).unwrap_or_else(|| "null".into()))
    } else {
        Err(RpcError::Api(text))
    }
}

/// The page's own early answer to `getLangPackDiff {lang, from_version: 0}`,
/// if it asked one (mafold-web/src/app/app/langPrefetch.ts): the request goes
/// out from the HTML's first line, a second before this core exists, and is
/// left on `globalThis.__mafoldLangPrefetch[lang]` as a promise of the reply's
/// text. Taken once. `None` whenever there is none, it failed, or it wasn't an
/// `ok` envelope — the caller then asks the server itself, as it always did.
#[cfg(target_arch = "wasm32")]
pub async fn primed_langpack(lang: &str) -> Option<String> {
    use wasm_bindgen::JsCast;
    let bag = js_sys::Reflect::get(&js_sys::global(), &"__mafoldLangPrefetch".into()).ok()?;
    if !bag.is_object() {
        return None;
    }
    let key: wasm_bindgen::JsValue = lang.into();
    let pending = js_sys::Reflect::get(&bag, &key).ok()?;
    let _ = js_sys::Reflect::delete_property(bag.unchecked_ref::<js_sys::Object>(), &key);
    let pending = pending.dyn_into::<js_sys::Promise>().ok()?;
    let text = wasm_bindgen_futures::JsFuture::from(pending).await.ok()?.as_string()?;
    unwrap_envelope_ex(200, "getLangPackDiff", text).ok()
}

/// Native clients have no page to have asked early.
#[cfg(not(target_arch = "wasm32"))]
pub async fn primed_langpack(_lang: &str) -> Option<String> {
    None
}

/// Legacy flat-string surface (existing FFI callers). Same behaviour as before:
/// api errors collapse to their description string.
pub async fn rpc(base: &str, token: &str, method: &str, body: &str) -> Result<String, String> {
    rpc_ex(base, token, method, body).await.map_err(|e| e.to_string())
}

/// How long an RPC may go without an answer before we call it dead. ONE number
/// for every platform — a native client that waits longer than the browser does
/// isn't more patient, it's differently broken.
///
/// Generous on purpose. The longest legitimate synchronous hold anywhere in this
/// API is the 8s RPC-ack path (`mafold-api/src/main.rs`); inline queries cap at
/// 3s. Past a minute there is no server still thinking — there is a socket that
/// will never speak. Large transfers are NOT at risk: media upload uses a raw
/// multipart `fetch`, not this path.
///
/// The exceptions are the methods that pull a file into the registry before
/// they answer — see [`budget_ms`].
const RPC_TIMEOUT_MS: u64 = 60_000;

/// The budget for the methods whose server work is a DOWNLOAD: `ingestUrl`
/// (lands a public URL) and `videoStatus` (lands a finished clip the first time
/// it reads `succeeded`). Both run `media::fetch_public_url`, which the server
/// bounds at 600 s (`INGEST_URL_DEADLINE`, mafold-api/src/media.rs), and both
/// drop the half-done download the moment the caller hangs up. So a minute did
/// not make them fail faster — it made them never finish: from a machine whose
/// link to the vendor CDN runs at 10–20 KB/s (2026-10-09, linsky's demo api), a
/// 1–3 MB clip was billed and could never land, however often it was re-read.
/// A little over the server's deadline, so its own refusal arrives first.
const LANDING_RPC_TIMEOUT_MS: u64 = 610_000;

/// The budget for `sandboxRun` (`mafold sandbox run`): the code itself may
/// take 300 s, and the api gives the Worker 140 s on top for a cold start and
/// the runner's grace (`RUN_OVERHEAD`, mafold-api/src/sandbox_api.rs) — 440 s
/// before the api answers — plus room for the files going in and out. A
/// caller that hung up sooner would lose the answer of a run that still
/// happened and is still billed: what it printed, and what it attached.
const SANDBOX_RUN_RPC_TIMEOUT_MS: u64 = 600_000;

/// How long `method` may go without an answer. One table for every platform,
/// for the same reason as [`RPC_TIMEOUT_MS`].
fn budget_ms(method: &str) -> u64 {
    match method {
        "ingestUrl" | "videoStatus" => LANDING_RPC_TIMEOUT_MS,
        "sandboxRun" => SANDBOX_RUN_RPC_TIMEOUT_MS,
        _ => RPC_TIMEOUT_MS,
    }
}

#[cfg(target_arch = "wasm32")]
pub async fn rpc_ex(base: &str, token: &str, method: &str, body: &str) -> Result<String, RpcError> {
    use futures::future::{select, Either};
    use gloo_net::http::Request;
    // Browser fetch doesn't expose the connect phase — every network failure is
    // Transport (the retry-safety split only matters to native daemons anyway).
    //
    // It also has NO timeout of its own. On a half-open connection (captive
    // portal, resumed laptop, a proxy that swallows the socket) the promise
    // neither resolves nor rejects: the caller waits forever, and a UI that
    // flipped to a pending state on the way in never gets the error that would
    // let it flip back. That is how a tapped Stop button stayed on "Stopping…"
    // indefinitely with nothing on screen to say the request had died. The
    // native arm bounds the same window with a per-request `.timeout()`.
    let controller = web_sys::AbortController::new()
        .map_err(|_| RpcError::Transport("AbortController unavailable".into()))?;
    let signal = controller.signal();

    let request = Request::post(&format!("{base}/{method}"))
        .header("content-type", "application/json")
        .header("authorization", &format!("Bearer {token}"))
        .abort_signal(Some(&signal))
        .body(body.to_string())
        .map_err(|e| RpcError::Transport(e.to_string()))?;

    // Owned copy: the work future is `move`, so it can't borrow `method`.
    let method_for_err = method.to_string();
    // Headers AND body are inside the deadline: a response that starts and then
    // stalls mid-body hangs just as hard as one that never arrives.
    let work = Box::pin(async move {
        let resp = request.send().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        unwrap_envelope_ex(status, &method_for_err, text)
    });
    let budget = budget_ms(method);
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(budget as u32));

    match select(work, deadline).await {
        Either::Left((out, _)) => out,
        Either::Right(((), _)) => {
            // Tear the socket down rather than leave it pending for the life of
            // the page — an abandoned fetch still holds a connection slot.
            controller.abort();
            Err(RpcError::Transport(format!(
                "{method}: no response in {}s — the connection appears to be down",
                budget / 1000
            )))
        }
    }
}

// One shared client across all RPCs so connection/TLS sessions POOL (a fresh
// `Client::new()` per call throws the pool away and re-does the TLS handshake).
//
// The CLIENT bounds only the connect phase, because the long streams that share
// it (`http_post_streaming`, self-update downloads) must not be cut off. The
// per-request deadline therefore lives on the REQUEST, in `rpc_ex` — which is
// the only builder here that gets one, and reaches none of those streams.
//
// It has to live SOMEWHERE: with a connect-only bound, a half-open socket (a
// captive portal, a phone that changed cell mid-flight, a proxy that swallows
// the connection) leaves the future neither resolved nor rejected. On mobile
// that is not an abstract hazard — `getMe` on the boot path used to hold the
// first frame, so an app opened on a bad radio painted a blank screen with no
// timeout to end it, forever. (RN MafoldApp no longer gates the first paint on
// a network call at all, but every other RPC still needed the floor.)
//
// HTTP/2 wherever the server offers it (ALPN; HTTP/1.1 otherwise). A phone
// coming back to the app fires a dozen calls at once (ops's iPhone 12-12:
// twelve in 15 s, 1.1–2.3 s each); over HTTP/1.1 each one that finds no idle
// connection opens its own, TCP and TLS both, a few round trips apiece on a
// cell network. Over h2 they ride one.
//
// One connection carries them all, so a dead one would stall them all: the
// keep-alive ping finds it. Only while a request is waiting
// (`http2_keep_alive_while_idle` stays off) — a call on a socket that died
// fails in ~25 s instead of its 60 s budget, and an idle phone sends nothing
// that keeps its radio awake. And a connection idle for 30 s is let go rather
// than reused: back from the background, the one in the pool is the one a
// carrier's NAT has most likely dropped already.
#[cfg(not(target_arch = "wasm32"))]
fn client() -> &'static reqwest::Client {
    use std::sync::OnceLock;
    use std::time::Duration;
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .http2_keep_alive_interval(Duration::from_secs(15))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn rpc_ex(base: &str, token: &str, method: &str, body: &str) -> Result<String, RpcError> {
    rpc_ex_within(base, token, method, body, budget_ms(method)).await
}

/// `rpc_ex` with the deadline spelled out. Exists so the timeout is TESTABLE:
/// the shipping budget is a minute, and a test that actually waited one would
/// never be run. Nothing else should call this — pick the budget in
/// [`budget_ms`], not per call site.
#[cfg(not(target_arch = "wasm32"))]
async fn rpc_ex_within(
    base: &str,
    token: &str,
    method: &str,
    body: &str,
    budget_ms: u64,
) -> Result<String, RpcError> {
    // BOTH the send and the body read map through here: the per-request
    // deadline fires on whichever of the two was still outstanding, so mapping
    // only the first would let a stall mid-body come back as a bare
    // "operation timed out".
    let to_err = |e: reqwest::Error| {
        if e.is_connect() {
            RpcError::Connect(e.to_string())
        } else if e.is_timeout() {
            // Say what happened in words. reqwest's own Display for a timeout
            // is "operation timed out" — no method, no budget — which reads
            // like a server fault rather than "this socket never spoke", and
            // these strings land in user-facing toasts.
            RpcError::Transport(format!(
                "{method}: no response in {}s — the connection appears to be down",
                budget_ms / 1000
            ))
        } else {
            RpcError::Transport(e.to_string())
        }
    };
    let resp = client()
        .post(format!("{base}/{method}"))
        .bearer_auth(token)
        .header("content-type", "application/json")
        // The browser arm has always had its replies gzipped; this one asked
        // for nothing and got every reply raw — an agent's chat list that is
        // 82 KB gzipped came down as 379 KB, ops's own as ~1 MB (by estimate)
        // on every return to the app (12-12). Asked for by hand and unpacked
        // by `gunzip` below, not by reqwest (Cargo.toml says why).
        .header(reqwest::header::ACCEPT_ENCODING, "gzip")
        // Covers the whole request — connect, headers AND body. A reply that
        // starts and then stalls mid-body hangs exactly as hard as one that
        // never arrives, which is why reqwest's total `timeout` (not
        // `read_timeout`) is the right knob. Same number as the browser arm.
        .timeout(std::time::Duration::from_millis(budget_ms))
        .body(body.to_string())
        .send()
        .await
        .map_err(&to_err)?;
    let status = resp.status().as_u16();
    let gzipped = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("gzip"));
    let bytes = resp.bytes().await.map_err(&to_err)?;
    let text = if gzipped { gunzip(method, &bytes)? } else { String::from_utf8_lossy(&bytes).into_owned() };
    unwrap_envelope_ex(status, method, text)
}

/// A reply that came back `content-encoding: gzip`, unpacked. The same lossy
/// UTF-8 as a plain reply gets (reqwest's `text()` without its charset
/// feature), so the two can't disagree about what a reply said.
#[cfg(not(target_arch = "wasm32"))]
fn gunzip(method: &str, bytes: &[u8]) -> Result<String, RpcError> {
    use std::io::Read;
    let mut out = Vec::with_capacity(bytes.len() * 4);
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .map_err(|e| RpcError::Transport(format!("{method}: the reply said gzip but didn't unpack — {e}")))?;
    Ok(String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

// ── plain HTTP, for hosts that are not the Mafold API ──────────────────────

/// One reply, reduced to what callers here read.
pub struct HttpReply {
    pub status: u16,
    /// Header names lowercased.
    ///
    /// On the web this holds only what the server listed in
    /// `Access-Control-Expose-Headers`; the browser hides everything else, and
    /// there is no way to tell "hidden" from "not sent". Both MCP servers we
    /// speak to expose nothing, so on wasm this is effectively empty — which is
    /// why `mcp.rs` must work without a session id rather than treat one as
    /// guaranteed.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpReply {
    pub fn header(&self, name: &str) -> Option<&str> {
        let want = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == want)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn http_post(
    url: &str,
    headers: &[(String, String)],
    body: &str,
) -> Result<HttpReply, RpcError> {
    let mut req = client().post(url).body(body.to_string());
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            RpcError::Connect(e.to_string())
        } else {
            RpcError::Transport(e.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string())))
        .collect();
    let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
    Ok(HttpReply { status, headers, body })
}

/// One plain request with any method — `http_post` for the other verbs a
/// vendor's REST API needs (a task is read with GET and cancelled with
/// DELETE). Same reply shape, same error mapping.
#[cfg(not(target_arch = "wasm32"))]
pub async fn http_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<HttpReply, RpcError> {
    let m = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|_| RpcError::Transport(format!("bad method {method}")))?;
    let mut req = client().request(m, url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if let Some(b) = body {
        req = req.body(b.to_string());
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            RpcError::Connect(e.to_string())
        } else {
            RpcError::Transport(e.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string())))
        .collect();
    let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
    Ok(HttpReply { status, headers, body })
}

#[cfg(target_arch = "wasm32")]
pub async fn http_post(
    url: &str,
    headers: &[(String, String)],
    body: &str,
) -> Result<HttpReply, RpcError> {
    use futures::future::{select, Either};
    use gloo_net::http::Request;

    let controller = web_sys::AbortController::new()
        .map_err(|_| RpcError::Transport("AbortController unavailable".into()))?;
    let signal = controller.signal();

    let mut builder = Request::post(url).abort_signal(Some(&signal));
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let request = builder
        .body(body.to_string())
        .map_err(|e| RpcError::Transport(e.to_string()))?;

    let work = Box::pin(async move {
        let resp = request.send().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        let headers = resp
            .headers()
            .entries()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        Ok(HttpReply { status, headers, body })
    });
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(RPC_TIMEOUT_MS as u32));

    match select(work, deadline).await {
        Either::Left((out, _)) => out,
        Either::Right(((), _)) => {
            controller.abort();
            Err(RpcError::Transport(format!(
                "no response in {}s from {url}",
                RPC_TIMEOUT_MS / 1000
            )))
        }
    }
}

/// GET, for provider REST surfaces a native driver reads (Gmail, Calendar).
/// Same reply shape and the same transport errors as [`http_post`].
#[cfg(not(target_arch = "wasm32"))]
pub async fn http_get(url: &str, headers: &[(String, String)]) -> Result<HttpReply, RpcError> {
    let mut req = client().get(url);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            RpcError::Connect(e.to_string())
        } else {
            RpcError::Transport(e.to_string())
        }
    })?;
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_ascii_lowercase(), v.to_string())))
        .collect();
    let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
    Ok(HttpReply { status, headers, body })
}

#[cfg(target_arch = "wasm32")]
pub async fn http_get(url: &str, headers: &[(String, String)]) -> Result<HttpReply, RpcError> {
    use futures::future::{select, Either};
    use gloo_net::http::Request;

    let controller = web_sys::AbortController::new()
        .map_err(|_| RpcError::Transport("AbortController unavailable".into()))?;
    let signal = controller.signal();
    let mut builder = Request::get(url).abort_signal(Some(&signal));
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let work = Box::pin(async move {
        let resp = builder.send().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        let headers = resp
            .headers()
            .entries()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        Ok(HttpReply { status, headers, body })
    });
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(RPC_TIMEOUT_MS as u32));
    match select(work, deadline).await {
        Either::Left((out, _)) => out,
        Either::Right(((), _)) => {
            controller.abort();
            Err(RpcError::Transport(format!(
                "no response in {}s from {url}",
                RPC_TIMEOUT_MS / 1000
            )))
        }
    }
}

// ── streaming HTTP, for provider surfaces that answer as SSE ───────────────
//
// Same two-transport split as everything above, with one honest asymmetry: the
// browser's `gloo` fetch surfaces the body only when it is complete, so on wasm
// a "stream" is the whole body delivered as one chunk at the end. That is a
// degradation, not a lie — callers see identical types and the same terminal
// behaviour, they just see it later. The devices that actually answer long
// streaming calls are native daemons; the wasm arm exists so the core keeps
// compiling everywhere rather than to make a browser a good streaming device.

/// One in-flight streaming reply. `next()` yields raw body bytes as they
/// arrive (native) or the whole body once (wasm), then `None`.
#[cfg(target_arch = "wasm32")]
pub async fn http_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Result<HttpReply, RpcError> {
    use futures::future::{select, Either};
    use gloo_net::http::{Method, RequestBuilder};

    let m = match method.to_ascii_uppercase().as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        other => return Err(RpcError::Transport(format!("bad method {other}"))),
    };
    let controller = web_sys::AbortController::new()
        .map_err(|_| RpcError::Transport("AbortController unavailable".into()))?;
    let signal = controller.signal();
    let mut builder = RequestBuilder::new(url).method(m).abort_signal(Some(&signal));
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let request = match body {
        Some(b) => builder.body(b.to_string()),
        None => builder.build(),
    }
    .map_err(|e| RpcError::Transport(e.to_string()))?;

    let work = Box::pin(async move {
        let resp = request.send().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        let headers = resp
            .headers()
            .entries()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        let body = resp.text().await.map_err(|e| RpcError::Transport(e.to_string()))?;
        Ok(HttpReply { status, headers, body })
    });
    let deadline = Box::pin(gloo_timers::future::TimeoutFuture::new(RPC_TIMEOUT_MS as u32));
    match select(work, deadline).await {
        Either::Left((out, _)) => out,
        Either::Right(((), _)) => {
            controller.abort();
            Err(RpcError::Transport(format!("no response in {}s from {url}", RPC_TIMEOUT_MS / 1000)))
        }
    }
}

pub struct StreamingReply {
    pub status: u16,
    #[cfg(not(target_arch = "wasm32"))]
    inner: Option<reqwest::Response>,
    #[cfg(target_arch = "wasm32")]
    inner: Option<Vec<u8>>,
}

impl StreamingReply {
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, RpcError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(resp) = self.inner.as_mut() else { return Ok(None) };
            match resp.chunk().await {
                Ok(Some(b)) => Ok(Some(b.to_vec())),
                Ok(None) => {
                    self.inner = None;
                    Ok(None)
                }
                Err(e) => {
                    self.inner = None;
                    Err(RpcError::Transport(e.to_string()))
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(self.inner.take())
        }
    }
}

/// POST and hold the reply open. On a NON-success status the caller usually
/// wants the error body in one piece — use `next()` all the same; error bodies
/// are small and arrive in one or two chunks.
#[cfg(not(target_arch = "wasm32"))]
pub async fn http_post_streaming(
    url: &str,
    headers: &[(String, String)],
    body: &str,
) -> Result<StreamingReply, RpcError> {
    let mut req = client().post(url).body(body.to_string());
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_connect() {
            RpcError::Connect(e.to_string())
        } else {
            RpcError::Transport(e.to_string())
        }
    })?;
    Ok(StreamingReply {
        status: resp.status().as_u16(),
        inner: Some(resp),
    })
}

#[cfg(target_arch = "wasm32")]
pub async fn http_post_streaming(
    url: &str,
    headers: &[(String, String)],
    body: &str,
) -> Result<StreamingReply, RpcError> {
    let reply = http_post(url, headers, body).await?;
    Ok(StreamingReply {
        status: reply.status,
        inner: Some(reply.body.into_bytes()),
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::testutil::{ok, spawn_blackhole, spawn_mock, spawn_replies, Reply};

    // ── the deadline ──

    /// The regression: with a connect-only bound, a socket that connects and
    /// then goes silent left this future pending forever. On mobile that was a
    /// blank first frame with nothing to end it.
    #[tokio::test]
    async fn a_socket_that_never_speaks_times_out_instead_of_hanging_forever() {
        let hole = spawn_blackhole();
        let started = std::time::Instant::now();
        let err = rpc_ex_within(&hole.base, "tok", "getMe", "{}", 400)
            .await
            .expect_err("a silent socket must not resolve");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the DEADLINE has to be what ended this, not the test runner"
        );
        match err {
            // Transport, not Connect: the request did leave the machine, so a
            // blind retry of a non-idempotent call is NOT safe. Callers key
            // their retry decision off exactly this distinction.
            RpcError::Transport(m) => {
                assert!(m.contains("getMe"), "must name the method: {m}");
                assert!(m.contains("no response"), "must say what happened: {m}");
            }
            other => panic!("expected Transport, got {other:?}"),
        }
    }

    /// The deadline must not fire on a reply that simply took a while — the
    /// api's own RPC-ack path legitimately holds for seconds.
    #[tokio::test]
    async fn a_slow_but_real_reply_still_lands() {
        let mock = spawn_mock(vec![ok(r#"{"language":"zh-Hans"}"#)]);
        let out = rpc_ex_within(&mock.base, "tok", "getMe", "{}", 10_000).await.expect("getMe");
        assert_eq!(out, r#"{"language":"zh-Hans"}"#);
    }

    /// The landing methods wait out the server's own 600 s fetch deadline; every
    /// other method keeps the one-minute floor.
    #[test]
    fn only_the_landing_methods_outwait_the_servers_fetch_deadline() {
        for m in ["ingestUrl", "videoStatus"] {
            assert!(budget_ms(m) > 600_000, "{m} must outlast INGEST_URL_DEADLINE");
        }
        for m in ["getMe", "videoSubmit", "videoCancel", "botEditDraft", "sendMessage", "sandboxEnd"] {
            assert_eq!(budget_ms(m), RPC_TIMEOUT_MS, "{m} keeps the one-minute floor");
        }
    }

    /// A Python run waits out its longest run and the api's allowance for the
    /// Worker (300 s + 140 s), with room left for its files.
    #[test]
    fn a_sandbox_run_outwaits_its_longest_run() {
        assert!(budget_ms("sandboxRun") >= (300 + 140 + 60) * 1000);
    }

    // ── compression ──

    fn gzipped(text: &str) -> Reply {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(text.as_bytes()).unwrap();
        Reply { status: 200, headers: vec![("content-encoding".into(), "gzip".into())], body: e.finish().unwrap() }
    }

    /// The api is asked for gzip, and its gzipped reply reads exactly as the
    /// plain one would — non-ASCII text included. Caddy compresses only when
    /// asked, so until this every native reply came down raw.
    #[tokio::test]
    async fn a_gzipped_reply_is_asked_for_and_unpacked() {
        let mock = spawn_replies(vec![gzipped(r#"{"ok":true,"result":{"items":[{"content":"你好 — hi"}]}}"#)]);
        let out = rpc_ex(&mock.base, "t", "getChats", "{}").await.expect("getChats");
        assert_eq!(out, r#"{"items":[{"content":"你好 — hi"}]}"#);
        assert_eq!(mock.request(0).header("accept-encoding"), Some("gzip"));
        // A refusal comes gzipped too, and still hands the caller its RAW envelope.
        let refused = r#"{"ok":false,"error_code":403,"description":"nope"}"#;
        let mock = spawn_replies(vec![Reply { status: 403, ..gzipped(refused) }]);
        match rpc_ex(&mock.base, "t", "getChats", "{}").await {
            Err(RpcError::Api(env)) => assert_eq!(env, refused),
            other => panic!("expected Api, got {other:?}"),
        }
    }

    /// A server (or a proxy on the way) that ignores the ask: the plain reply
    /// reads as it always did.
    #[tokio::test]
    async fn a_plain_reply_still_reads_when_gzip_was_asked_for() {
        let mock = spawn_mock(vec![ok(r#"{"fine":true}"#)]);
        assert_eq!(rpc_ex(&mock.base, "t", "getMe", "{}").await.unwrap(), r#"{"fine":true}"#);
        assert_eq!(mock.request(0).header("accept-encoding"), Some("gzip"));
    }

    /// A reply that says gzip and isn't reaches nobody as garbage or as a bare
    /// decoder error: Transport (the request did land), naming the method.
    #[tokio::test]
    async fn a_reply_that_says_gzip_and_isnt_names_the_method() {
        let mock = spawn_replies(vec![Reply { body: br#"{"ok":true,"result":1}"#.to_vec(), ..gzipped("") }]);
        match rpc_ex(&mock.base, "t", "getChats", "{}").await.unwrap_err() {
            RpcError::Transport(m) => {
                assert!(m.contains("getChats"), "must name the method: {m}");
                assert!(m.contains("gzip"), "must say what went wrong: {m}");
            }
            other => panic!("expected Transport, got {other:?}"),
        }
    }

    // ── envelope unwrap (pure) ──

    #[test]
    fn envelope_ok_extracts_result() {
        let r = unwrap_envelope_ex(200, "getChats", r#"{"ok":true,"result":{"a":1}}"#.into()).unwrap();
        assert_eq!(r, r#"{"a":1}"#);
        // ok with no result → the literal "null" (callers JSON.parse it).
        assert_eq!(unwrap_envelope_ex(200, "getChats", r#"{"ok":true}"#.into()).unwrap(), "null");
    }

    #[test]
    fn envelope_err_is_api_with_raw_text() {
        let raw = r#"{"ok":false,"error_code":404,"description":"conversation not found"}"#;
        match unwrap_envelope_ex(404, "getChat", raw.into()) {
            Err(RpcError::Api(env)) => assert_eq!(env, raw, "Api must carry the RAW envelope"),
            other => panic!("expected Api, got {other:?}"),
        }
    }

    #[test]
    fn envelope_non_json_is_transport_snippet() {
        // axum's plain-text 422 param rejection is the real-world case here.
        let e = unwrap_envelope_ex(422, "getUser", "Failed to deserialize the JSON body: missing field `user_id`".into())
            .unwrap_err();
        match e {
            RpcError::Transport(m) => {
                assert!(m.contains("getUser"), "the method must be named: {m}");
                assert!(m.contains("422"), "the status must be named: {m}");
                assert!(m.contains("missing field"), "server's own words must surface: {m}");
            }
            other => panic!("expected Transport, got {other:?}"),
        }
        // Snippet is capped at 200 chars so a huge HTML error page can't flood logs.
        let big = "x".repeat(5000);
        let RpcError::Transport(m) = unwrap_envelope_ex(500, "getChats", big).unwrap_err() else { panic!() };
        assert!(m.len() <= 260, "snippet must stay bounded: {}", m.len());
    }

    /// The client-newer-than-server case, which is now routine: web ships to
    /// Cloudflare and the cli self-updates in seconds while the api rides a tag
    /// train. Axum answers an unknown route with a bare 404 and NO body, so the
    /// old body-only path produced `non-JSON reply:` with nothing after the
    /// colon — indistinguishable from corruption, and naming neither the method
    /// nor the status.
    #[test]
    fn an_empty_404_says_the_server_lacks_the_method() {
        let RpcError::Transport(m) = unwrap_envelope_ex(404, "listConnections", String::new()).unwrap_err()
        else {
            panic!("expected Transport")
        };
        assert!(m.contains("listConnections"), "{m}");
        assert!(m.contains("404"), "{m}");
        assert!(m.contains("older than this client"), "{m}");
        assert!(!m.ends_with(": "), "must not trail off into nothing: {m:?}");
    }

    /// A body-less non-404 (a bare 502 from a proxy) still has to say something.
    #[test]
    fn an_empty_body_still_names_the_status() {
        let RpcError::Transport(m) = unwrap_envelope_ex(502, "getChats", "   ".into()).unwrap_err()
        else {
            panic!("expected Transport")
        };
        assert!(m.contains("502") && m.contains("getChats"), "{m}");
    }

    #[test]
    fn rpc_error_display_formats() {
        assert_eq!(RpcError::UnknownMethod("sendMesage".into()).to_string(), "unknown method: sendMesage");
        assert!(RpcError::Connect("refused".into()).to_string().starts_with("connect failed: "));
        assert!(RpcError::Transport("t".into()).to_string().starts_with("transport failed: "));
        // Api Display prefers `description`, falls back to a string `error`, then raw.
        assert_eq!(
            RpcError::Api(r#"{"ok":false,"description":"nope"}"#.into()).to_string(),
            "nope"
        );
        assert_eq!(RpcError::Api(r#"{"ok":false,"error":"bad"}"#.into()).to_string(), "bad");
        assert_eq!(RpcError::Api("garbage".into()).to_string(), "garbage");
    }

    // ── transport classification (real sockets) ──

    /// The retry-safety contract mafold-cli's botCreateDraft depends on:
    /// a CONNECT-phase failure (server saw nothing) classifies as Connect.
    #[tokio::test]
    async fn connect_refused_classified_as_connect() {
        // Bind then DROP a listener — the port is now (very likely) refusing.
        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let e = rpc_ex(&format!("http://{addr}"), "t", "getMe", "{}").await.unwrap_err();
        assert!(matches!(e, RpcError::Connect(_)), "got {e:?}");
    }

    #[tokio::test]
    async fn garbage_reply_classified_as_transport() {
        let mock = spawn_mock(vec![(200, "<html>cf error page</html>".into())]);
        let e = rpc_ex(&mock.base, "t", "getMe", "{}").await.unwrap_err();
        assert!(matches!(e, RpcError::Transport(_)), "got {e:?}");
    }

    #[tokio::test]
    async fn rpc_legacy_flattens_to_string() {
        let mock = spawn_mock(vec![(200, r#"{"ok":false,"error_code":401,"description":"unauthorized"}"#.into())]);
        let e = rpc(&mock.base, "t", "getMe", "{}").await.unwrap_err();
        assert_eq!(e, "unauthorized");
        // And the ok path round-trips the result through the legacy surface too.
        let mock = spawn_mock(vec![ok(r#"{"fine":true}"#)]);
        assert_eq!(rpc(&mock.base, "t", "getMe", "{}").await.unwrap(), r#"{"fine":true}"#);
    }
}
