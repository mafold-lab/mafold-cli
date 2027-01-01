//! The way out for an agent's model traffic on a Mac whose VPN is a proxy.
//!
//! A VPN app that isn't in TUN mode leaves the machine's route alone and says
//! where its proxy listens: in macOS's system proxy settings, or as
//! `HTTPS_PROXY` in the person's shell profile. A terminal and the desktop apps
//! pick one of those up. The daemon is started by launchd with a PATH and
//! nothing else, so its agents went out directly — and Anthropic refused them.
//! 2027-01-01: one Mac, one login, one minute: `claude` in the terminal
//! answered, the agent's got a 403.
//!
//! So: when the direct way is refused, and only then, take the proxy this Mac
//! already names — once it has carried a request there and back. A Mac whose
//! direct way works keeps it (a system proxy may be a company's, or exit
//! somewhere the vendor refuses), a proxy nobody listens on is never used, and
//! Mafold's own traffic stays as it was. A daemon whose environment names a
//! proxy already (`mafold add --env`) is left alone.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Whose servers the traffic is for. Each vendor draws its own map of who may
/// call it, so each way out is judged per vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Vendor {
    Claude,
    OpenAi,
}

impl Vendor {
    /// A page that answers 401 to anyone without a key, and 403 to a network
    /// that isn't let in. No credential is ever sent to it.
    fn door(self) -> &'static str {
        match self {
            Vendor::Claude => "https://api.anthropic.com/api/oauth/usage",
            Vendor::OpenAi => "https://api.openai.com/v1/models",
        }
    }
}

/// A proxy this Mac names, and the hosts it says to reach without it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    url: String,
    except: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// As it always went: nothing added.
    Direct,
    Through(Found),
}

/// How long an answer holds. A direct way that works is looked at again rarely
/// — a refusal seen by the seat check ends it at once ([`refused`]). Anything
/// else is a VPN somebody may be switching right now.
const DIRECT_HOLDS: Duration = Duration::from_secs(300);
const OTHER_HOLDS: Duration = Duration::from_secs(30);
/// One request to a vendor's door, there and back.
const ASK: Duration = Duration::from_secs(4);
/// A login shell reading its profile (`nvm` alone takes a second).
const SHELL_WAIT: Duration = Duration::from_secs(5);

struct Known {
    vendor: Vendor,
    at: Instant,
    way: Way,
    /// The direct way answered, so there was nothing to look for.
    direct_works: bool,
}

static KNOWN: Mutex<Vec<Known>> = Mutex::new(Vec::new());
/// One look at a time: two turns starting together ask once.
static LOOKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// When a signed-in request was last turned away on the direct way.
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

/// What a process that talks to `vendor` needs in its environment to get
/// there: empty when the direct way works, or when this Mac names no proxy
/// that does.
pub(crate) async fn vars(vendor: Vendor) -> Vec<(String, String)> {
    match way(vendor).await {
        Way::Direct => Vec::new(),
        Way::Through(found) => env_of(&found, mafold_host().as_deref()),
    }
}

/// A client that reaches `vendor` the way its agents do.
pub(crate) async fn client(vendor: Vendor) -> reqwest::Client {
    client_for(&way(vendor).await).unwrap_or_default()
}

/// A request with a real login was refused as a network (not as an account).
/// If it went direct, the direct way doesn't work whatever its door says:
/// forget that it did and look for a proxy. `true` = there is one to try now.
pub(crate) async fn refused(vendor: Vendor) -> bool {
    if !looks() || matches!(held(vendor), Some(Way::Through(_))) {
        return false;
    }
    note_refused(vendor);
    matches!(way(vendor).await, Way::Through(_))
}

/// [`refused`], from a turn that ended on it: the next one looks afresh.
pub(crate) fn note_refused(vendor: Vendor) {
    if vendor == Vendor::Claude {
        *REFUSED.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    }
    KNOWN.lock().unwrap_or_else(|p| p.into_inner()).retain(|k| k.vendor != vendor);
}

/// Only on a Mac, and only for a daemon that wasn't told a proxy itself: its
/// children inherit that one, and `reqwest` reads it. Windows and Linux hand
/// a service the person's environment their own way.
fn looks() -> bool {
    cfg!(all(target_os = "macos", not(test)))
        && !["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

fn held(vendor: Vendor) -> Option<Way> {
    let known = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
    let k = known.iter().find(|k| k.vendor == vendor)?;
    let holds = if k.direct_works { DIRECT_HOLDS } else { OTHER_HOLDS };
    (k.at.elapsed() < holds).then(|| k.way.clone())
}

async fn way(vendor: Vendor) -> Way {
    if !looks() {
        return Way::Direct;
    }
    if let Some(way) = held(vendor) {
        return way;
    }
    let _one = LOOKING.lock().await;
    if let Some(way) = held(vendor) {
        return way;
    }
    let refused_lately = REFUSED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_some_and(|at| at.elapsed() < DIRECT_HOLDS);
    let (way, direct_works) = find(vendor.door(), vendor == Vendor::Claude && refused_lately, system_proxy, shell_proxy).await;
    let mut known = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
    let before = known.iter().position(|k| k.vendor == vendor).map(|i| known.remove(i).way);
    if before.as_ref() != Some(&way) {
        match &way {
            Way::Through(f) => println!("🌐 {vendor:?} refuses this network directly — going through the proxy {}", crate::client::redact_proxy(&f.url)),
            Way::Direct if !direct_works => println!("🌐 {vendor:?} can't be reached from this network, and no proxy this Mac names gets there"),
            Way::Direct => {}
        }
    }
    known.push(Known { vendor, at: Instant::now(), way: way.clone(), direct_works });
    way
}

/// The direct way if `door` lets it in, else the first proxy that gets there.
/// The system's comes first: it is a 10 ms read, and a VPN app takes it away
/// again when it is switched off. The shell is asked only after that.
async fn find<S, H, SF, HF>(door: &str, direct_refused: bool, system: S, shell: H) -> (Way, bool)
where
    S: FnOnce() -> SF,
    H: FnOnce() -> HF,
    SF: std::future::Future<Output = Option<Found>>,
    HF: std::future::Future<Output = Option<Found>>,
{
    if !direct_refused && lets_in(door, &Way::Direct).await {
        return (Way::Direct, true);
    }
    let first = system().await;
    if let Some(found) = first.clone() {
        let way = Way::Through(found);
        if lets_in(door, &way).await {
            return (way, false);
        }
    }
    if let Some(found) = shell().await.filter(|f| first.as_ref().is_none_or(|s| s.url != f.url)) {
        let way = Way::Through(found);
        if lets_in(door, &way).await {
            return (way, false);
        }
    }
    (Way::Direct, false)
}

fn client_for(way: &Way) -> Option<reqwest::Client> {
    let builder = reqwest::Client::builder();
    match way {
        Way::Direct => builder,
        Way::Through(f) => builder.proxy(reqwest::Proxy::all(&f.url).ok()?),
    }
    .build()
    .ok()
}

/// Did an answer come back from behind the door? 403 is the door itself, and a
/// 407 or 5xx is the proxy talking, not the vendor.
async fn lets_in(door: &str, way: &Way) -> bool {
    let Some(client) = client_for(way) else { return false };
    match client.get(door).timeout(ASK).send().await {
        Ok(r) => !matches!(r.status().as_u16(), 403 | 407 | 500..),
        Err(_) => false,
    }
}

/// The variables that send a child through `found`. What the Mac reaches
/// without it stays so, and so does Mafold's own server: an agent's `mafold`
/// commands kept working on the direct way all along.
fn env_of(found: &Found, mafold: Option<&str>) -> Vec<(String, String)> {
    let mut except: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(String::from).to_vec();
    for host in mafold.map(str::to_string).into_iter().chain(found.except.iter().cloned()) {
        if !except.contains(&host) {
            except.push(host);
        }
    }
    let except = except.join(",");
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
        .into_iter()
        .map(|k| (k.to_string(), found.url.clone()))
        .chain(["NO_PROXY", "no_proxy"].into_iter().map(|k| (k.to_string(), except.clone())))
        .collect()
}

fn mafold_host() -> Option<String> {
    let base = std::env::var("MAFOLD_BASE").ok()?;
    reqwest::Url::parse(&base).ok()?.host_str().map(str::to_string)
}

/// A proxy address as Claude Code, Codex and `reqwest` all take it. They speak
/// HTTP to a proxy, not SOCKS, so a SOCKS one is no way out.
fn http_proxy(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let url = if raw.contains("://") { raw.to_string() } else { format!("http://{raw}") };
    let parsed = reqwest::Url::parse(&url).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some_and(|h| !h.is_empty())).then_some(url)
}

/// `*.local` is how macOS writes what these variables call `.local`.
fn exception(raw: &str) -> Option<String> {
    let host = raw.trim().trim_start_matches('*');
    (!host.is_empty() && !host.contains([',', ' '])).then(|| host.to_string())
}

// ── where a Mac says it ─────────────────────────────────────────────────────

/// System Settings ▸ Network ▸ Proxies, which is where a VPN app's "set as
/// system proxy" writes.
async fn system_proxy() -> Option<Found> {
    let mut cmd = crate::platform::command("/usr/sbin/scutil");
    cmd.arg("--proxy").stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(2), cmd.output()).await.ok()?.ok()?;
    from_scutil(&String::from_utf8_lossy(&out.stdout))
}

/// The HTTPS proxy out of `scutil --proxy`, when it is switched on.
fn from_scutil(out: &str) -> Option<Found> {
    let pairs: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once(" : ")).map(|(k, v)| (k.trim(), v.trim())).collect();
    let get = |key: &str| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).filter(|v| !v.is_empty());
    if get("HTTPSEnable") != Some("1") {
        return None;
    }
    let host = get("HTTPSProxy")?;
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
    let port: u16 = get("HTTPSPort")?.parse().ok()?;
    // The exceptions are the numbered lines; nothing else in it is.
    let except = pairs.iter().filter(|(k, _)| k.parse::<u32>().is_ok()).filter_map(|(_, v)| exception(v)).collect();
    Some(Found { url: http_proxy(&format!("{host}:{port}"))?, except })
}

const SHELL_VARS: [&str; 6] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"];
const MARK: &str = "__MAFOLD_PROXY__";

/// What the person's own terminal would have: their login shell, asked the way
/// the desktop app asks it for PATH (`mafold-desktop/src/main/daemon/shellEnv.ts`).
async fn shell_proxy() -> Option<Found> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
    let script = format!("printf '{MARK}'; printf '%s\\0' {}", SHELL_VARS.map(|v| format!("\"${v}\"")).join(" "));
    let mut cmd = crate::platform::command(shell);
    cmd.args(["-ilc", &script]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    // A session of its own: an interactive shell that finds a terminal would
    // take it from whoever started the daemon there.
    crate::platform::own_session(&mut cmd);
    let out = tokio::time::timeout(SHELL_WAIT, cmd.output()).await.ok()?.ok()?;
    from_shell(&String::from_utf8_lossy(&out.stdout))
}

/// The variables after the last mark: a profile may print anything before it.
fn from_shell(out: &str) -> Option<Found> {
    let values: Vec<&str> = out.rsplit_once(MARK)?.1.split('\0').collect();
    let first = |names: &[&str]| {
        names
            .iter()
            .filter_map(|n| values.get(SHELL_VARS.iter().position(|v| v == n)?))
            .map(|v| v.trim())
            .find(|v| !v.is_empty())
    };
    let url = http_proxy(first(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"])?)?;
    let except = first(&["NO_PROXY", "no_proxy"]).unwrap_or_default().split(',').filter_map(exception).collect();
    Some(Found { url, except })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server that answers every request with `status` and keeps the first
    /// line of each.
    async fn answers(status: u16) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                log.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string());
                let _ = s.write_all(format!("HTTP/1.1 {status} x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes()).await;
            }
        });
        (addr, asked)
    }

    fn proxy(addr: &str) -> Option<Found> {
        Some(Found { url: format!("http://{addr}"), except: vec![] })
    }

    /// Nothing listens there: bound, then let go.
    async fn nobody() -> String {
        tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_direct_way_that_works_is_kept_and_no_proxy_is_looked_for() {
        let (door, _) = answers(401).await;
        let (way, works) = find(
            &format!("http://{door}/"),
            false,
            || async { panic!("the system was asked") },
            || async { panic!("the shell was asked") },
        )
        .await;
        assert_eq!((way, works), (Way::Direct, true));
    }

    #[tokio::test]
    async fn a_refused_network_goes_through_the_proxy_the_system_names() {
        let (door, _) = answers(403).await;
        let (px, asked) = answers(401).await;
        let url = format!("http://{door}/");
        let named = proxy(&px);
        let (way, works) = find(&url, false, || async { named }, || async { panic!("the shell was asked") }).await;
        assert_eq!((way, works), (Way::Through(proxy(&px).unwrap()), false));
        assert_eq!(asked.lock().unwrap().as_slice(), [format!("GET {url} HTTP/1.1")], "it went through the proxy");
    }

    /// A proxy left behind by a VPN that was quit, or one that exits somewhere
    /// the vendor refuses too, is passed over for the shell's.
    #[tokio::test]
    async fn a_proxy_that_does_not_get_there_is_never_used() {
        let (door, _) = answers(403).await;
        let url = format!("http://{door}/");
        let dead = nobody().await;
        let (refused_too, _) = answers(403).await;
        let (good, _) = answers(401).await;
        for first in [&dead, &refused_too] {
            let (system, shell) = (proxy(first), proxy(&good));
            let (way, _) = find(&url, false, || async { system }, || async { shell }).await;
            assert_eq!(way, Way::Through(proxy(&good).unwrap()));
        }
        let (system, shell) = (proxy(&dead), proxy(&refused_too));
        assert_eq!(find(&url, false, || async { system }, || async { shell }).await, (Way::Direct, false));
        assert_eq!(find(&url, false, || async { None }, || async { None }).await, (Way::Direct, false));
    }

    /// The door let an anonymous request in but the login's was refused.
    #[tokio::test]
    async fn a_refusal_already_seen_outweighs_an_open_door() {
        let (door, _) = answers(401).await;
        let (px, _) = answers(401).await;
        let named = proxy(&px);
        let (way, _) = find(&format!("http://{door}/"), true, || async { named }, || async { None }).await;
        assert_eq!(way, Way::Through(proxy(&px).unwrap()));
    }

    #[test]
    fn reads_the_system_proxy_a_vpn_app_set() {
        let out = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : 192.168.0.0/16\n    1 : *.local\n    2 : <local>\n  }\n  \
                   FTPPassive : 1\n  HTTPEnable : 1\n  HTTPPort : 7890\n  HTTPProxy : 127.0.0.1\n  HTTPSEnable : 1\n  \
                   HTTPSPort : 7891\n  HTTPSProxy : 127.0.0.1\n  SOCKSEnable : 1\n}\n";
        let found = from_scutil(out).unwrap();
        assert_eq!(found.url, "http://127.0.0.1:7891");
        assert_eq!(found.except, ["192.168.0.0/16", ".local", "<local>"]);
        assert_eq!(from_scutil(&out.replace("HTTPSEnable : 1", "HTTPSEnable : 0")), None, "switched off");
        assert_eq!(from_scutil("<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n  }\n  FTPPassive : 1\n}\n"), None);
        assert_eq!(from_scutil("<dictionary> {\n  SOCKSEnable : 1\n  SOCKSPort : 7890\n  SOCKSProxy : 127.0.0.1\n}\n"), None, "SOCKS only");
    }

    #[test]
    fn reads_the_shell_past_whatever_its_profile_prints() {
        let said = |v: [&str; 6]| format!("welcome back!\n{MARK}{}\0", v.join("\0"));
        let found = from_shell(&said(["", "http://127.0.0.1:7890", "socks5://127.0.0.1:7891", "", "", "localhost, *.corp.cn"])).unwrap();
        assert_eq!((found.url.as_str(), found.except), ("http://127.0.0.1:7890", vec!["localhost".to_string(), ".corp.cn".into()]));
        assert_eq!(from_shell(&said(["127.0.0.1:1087", "", "", "", "", ""])).unwrap().url, "http://127.0.0.1:1087");
        assert_eq!(from_shell(&said(["", "", "socks5://127.0.0.1:7891", "", "", ""])), None, "SOCKS only");
        assert_eq!(from_shell(&said(["", "", "", "", "", ""])), None);
        assert_eq!(from_shell("zsh: command not found"), None);
    }

    /// The script itself, through a real shell.
    #[cfg(unix)]
    #[test]
    fn the_shell_script_prints_what_the_reader_reads() {
        let script = format!("printf '{MARK}'; printf '%s\\0' {}", SHELL_VARS.map(|v| format!("\"${v}\"")).join(" "));
        let mut cmd = crate::platform::std_command("/bin/sh");
        cmd.args(["-c", &script]);
        for v in SHELL_VARS {
            cmd.env_remove(v);
        }
        cmd.env("https_proxy", "http://127.0.0.1:7890").env("no_proxy", ".local");
        let found = from_shell(&String::from_utf8_lossy(&cmd.output().unwrap().stdout)).unwrap();
        assert_eq!(found, Found { url: "http://127.0.0.1:7890".into(), except: vec![".local".into()] });
    }

    #[test]
    fn a_child_goes_through_the_proxy_except_to_mafold_and_itself() {
        let found = Found { url: "http://127.0.0.1:7890".into(), except: vec![".local".into(), "localhost".into()] };
        let env = env_of(&found, Some("api.mafold.com"));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("HTTPS_PROXY"), Some("http://127.0.0.1:7890"));
        assert_eq!(get("https_proxy"), get("HTTPS_PROXY"));
        assert_eq!(get("NO_PROXY"), Some("localhost,127.0.0.1,::1,api.mafold.com,.local"));
    }
}
