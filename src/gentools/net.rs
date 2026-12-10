//! Brokered web access for generated tools: the only way a tool can reach the network.
//!
//! A tool asks for an HTTP request by JSON; Chalk decides. The rules, in order:
//!
//! * the method must be GET/HEAD unless the host was granted with `write`;
//! * only HTTPS, except to a host the person granted with an explicit `:80` port (plain HTTP);
//! * the host must be covered by a grant to *this* tool (or, while testing, by its declared
//!   design, in which case no real request is ever made: canned answers only);
//! * a named connection is attached here, after the sandbox has handed over the request: the
//!   secret itself never enters the sandbox, the model context or any log, and replies have it
//!   scrubbed out;
//! * the host name is resolved by Chalk, every address must be public, and the connection is
//!   made to the vetted address, so a hostile DNS answer cannot bounce the tool at Chalk's own
//!   services, the person's LAN, or a metadata endpoint (no DNS rebinding);
//! * redirects are followed manually, and every hop is granted and vetted again;
//! * sizes, time and call counts are capped, and `set-cookie` is dropped from replies.
//!
//! Everything decided here is reported back as a [`HostCall`] for the tool's run history.

use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    time::Duration,
};

use reqwest::header::HeaderName;
use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::spec::{Connection, HostCall, MockHttp, NetworkItem, host_matches};

pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const MAX_CALLS_PER_RUN: usize = 40;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The design's declared hosts/connections, for test policy construction.
#[derive(Clone, Default)]
pub struct RequestedHosts {
    pub network: Vec<NetworkItem>,
    pub connections: Vec<String>,
}

/// What one request is allowed to touch. Built per run by the broker.
#[derive(Clone)]
pub struct NetPolicy {
    /// Hosts the person granted to this tool (real runs).
    pub granted_network: Vec<NetworkItem>,
    /// Hosts the design declared (test runs). A test run never leaves the machine.
    pub declared_network: Vec<NetworkItem>,
    /// Connections this tool may name, with their secrets (granted ones only, real runs).
    pub connections: Vec<Connection>,
    /// Connection ids the design asked for (test runs; no secrets exist there).
    pub declared_connections: Vec<String>,
    pub mock: Option<Vec<MockHttp>>,
    /// HTTP requests already made in this run.
    pub calls_made: usize,
}

impl NetPolicy {
    pub fn real(granted_network: Vec<NetworkItem>, connections: Vec<Connection>) -> NetPolicy {
        NetPolicy { granted_network, declared_network: Vec::new(), connections, declared_connections: Vec::new(), mock: None, calls_made: 0 }
    }

    pub fn test(declared: &RequestedHosts, mock: Vec<MockHttp>) -> NetPolicy {
        NetPolicy {
            granted_network: Vec::new(),
            declared_network: declared.network.clone(),
            connections: Vec::new(),
            declared_connections: declared.connections.clone(),
            mock: Some(mock),
            calls_made: 0,
        }
    }

    fn testing(&self) -> bool {
        self.mock.is_some()
    }
}

/// Does a grant cover this host (and write, when needed)? Returns the grant record.
fn covering<'a>(grants: &'a [NetworkItem], host: &str, port: u16, default_port: u16, write_needed: bool) -> Option<&'a NetworkItem> {
    grants
        .iter()
        .find(|g| host_matches(&g.host, host, port, default_port) && (!write_needed || g.write))
}

/// Did the person mark this host for plain HTTP (an explicit `:80` in the grant)?
fn allows_http(grant: &NetworkItem) -> bool {
    grant.host.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) == Some(80)
}

/// Is this address safe to connect a tool to? Everything that is not a public unicast address
/// is refused: loopback, private, link-local, cloud metadata, CGNAT, documentation ranges,
/// multicast, unspecified and reserved space, IPv4 or IPv6 (including v4-mapped v6).
pub fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT 100.64.0.0/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
                || (o[0] == 192 && o[1] == 0 && o[2] == 2) // TEST-NET-1
                || (o[0] == 198 && o[1] == 51 && o[2] == 100) // TEST-NET-2
                || (o[0] == 203 && o[1] == 0 && o[2] == 113) // TEST-NET-3
                || (o[0] == 198 && (18..20).contains(&o[1])) // benchmarking 198.18.0.0/15
                || o[0] >= 240) // reserved, incl. 255.255.255.255
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => ip_is_public(IpAddr::V4(v4)),
            None => {
                let seg = v6.segments();
                !(v6.is_loopback()
                    || v6.is_multicast()
                    || v6.is_unspecified()
                    || (seg[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                    || (seg[0] & 0xffc0) == 0xfe80 // link local fe80::/10
                    || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation 2001:db8::/32
                    || (seg[0] & 0xff00) == 0xff00)
            }
        },
    }
}

/// Resolve and vet `host`. Returns the public addresses, in Chalk's order.
fn vetted_addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return if ip_is_public(ip) {
            Ok(vec![SocketAddr::new(ip, port)])
        } else {
            Err(format!("`{host}` is not a public address, so a tool may not connect to it."))
        };
    }
    let found: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|_| format!("Chalk could not look up `{host}`."))?
        .collect();
    if found.is_empty() {
        return Err(format!("Chalk could not look up `{host}`."));
    }
    if found.iter().any(|a| !ip_is_public(a.ip())) {
        return Err(format!("`{host}` resolves to a non-public address, so a tool may not connect to it."));
    }
    Ok(found)
}

fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(s.as_str(), "[hidden]");
    }
    out
}

const FORBIDDEN_HEADERS: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "authorization", "cookie"];

struct Parsed {
    method: String,
    url: reqwest::Url,
    headers: Vec<(String, String)>,
    body: Option<String>,
    connection: Option<String>,
}

fn parse_request(request_json: &str) -> Result<Parsed, String> {
    let req: Value = serde_json::from_str(request_json).map_err(|_| "The web request was not valid JSON.".to_string())?;
    let method = req["method"].as_str().unwrap_or("").trim().to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(format!("`{method}` is not a web request method a tool may use."));
    }
    let url_text = req["url"].as_str().unwrap_or("").trim();
    let url = reqwest::Url::parse(url_text).map_err(|_| "The web address was not valid.".to_string())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("A web address must not contain a user name or password. Use a connection for secrets.".into());
    }
    if url.host_str().is_none() {
        return Err("The web address has no host.".into());
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(obj) = req["headers"].as_object() {
        for (k, v) in obj {
            let name = k.trim().to_ascii_lowercase();
            if name.is_empty() || name.len() > 80 || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
                return Err(format!("`{k}` is not a header name a tool may send."));
            }
            if FORBIDDEN_HEADERS.contains(&name.as_str()) {
                return Err(format!(
                    "A tool may not send the `{name}` header itself.{}",
                    if name == "authorization" { " Secrets are sent through a connection Chalk attaches." } else { "" }
                ));
            }
            let value = v.as_str().unwrap_or("");
            if value.len() > 2048 || value.chars().any(|c| c == '\r' || c == '\n') {
                return Err(format!("The `{name}` header value is not acceptable."));
            }
            headers.push((name, value.to_string()));
        }
    }
    let body = req["body"].as_str().map(str::to_string);
    if body.as_ref().is_some_and(|b| b.len() > MAX_REQUEST_BYTES) {
        return Err(format!("The request body is larger than {} KiB.", MAX_REQUEST_BYTES / 1024));
    }
    if matches!(method.as_str(), "GET" | "HEAD") && body.as_ref().is_some_and(|b| !b.is_empty()) {
        // GET/HEAD with a body is legal HTTP but surprises servers; the SDK never makes one.
        return Err(format!("A {method} request must not have a body."));
    }
    let connection = req["connection"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Ok(Parsed { method, url, headers, body, connection })
}

/// Attach a connection's secret to `url`/`headers`. Returns the secret (for scrubbing).
fn attach_connection(
    policy: &NetPolicy,
    name: &str,
    url: &mut reqwest::Url,
    headers: &mut Vec<(String, String)>,
    host: &str,
    port: u16,
    default_port: u16,
) -> Result<Option<String>, String> {
    if policy.testing() {
        if !policy.declared_connections.iter().any(|c| c == name) {
            return Err(format!("This tool did not declare the `{name}` connection, so it cannot use it."));
        }
        return Ok(None);
    }
    let Some(conn) = policy.connections.iter().find(|c| c.id == name) else {
        return Err(format!("The `{name}` connection is not available to this tool."));
    };
    if !conn.hosts.iter().any(|p| host_matches(p, host, port, default_port)) {
        return Err(format!("The `{name}` connection may not be sent to `{host}`."));
    }
    if conn.secret.is_empty() {
        return Err(format!("The `{name}` connection has no secret stored."));
    }
    match conn.auth.kind.as_str() {
        "bearer" => headers.push(("authorization".into(), format!("Bearer {}", conn.secret))),
        "basic" => headers.push(("authorization".into(), format!("Basic {}", base64::encode(conn.secret.as_bytes())))),
        "header" => {
            let h = conn.auth.name.trim().to_ascii_lowercase();
            if h.is_empty() {
                return Err("That connection does not say which header to use.".into());
            }
            headers.push((h, conn.secret.clone()));
        }
        "query" => {
            let q = conn.auth.name.trim();
            if q.is_empty() {
                return Err("That connection does not say which query name to use.".into());
            }
            url.query_pairs_mut().append_pair(q, &conn.secret);
        }
        other => return Err(format!("The `{name}` connection has an unknown sign-in kind (`{other}`).")),
    }
    Ok(Some(conn.secret.clone()))
}

/// Drop response headers a tool must not get (cookies can carry another party's state back
/// into the sandbox), and scrub secrets from the values that remain.
fn reply_headers(resp: &reqwest::Response, secrets: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in resp.headers() {
        let name = k.as_str().to_ascii_lowercase();
        if matches!(name.as_str(), "set-cookie" | "set-cookie2" | "cookie") {
            continue;
        }
        let value = v.to_str().unwrap_or("").chars().take(512).collect::<String>();
        out.insert(name, scrub(&value, secrets));
    }
    out
}

/// One tool web request, brokered. Returns the host call to record and the reply (or the
/// error the tool must handle). `Ok` reply JSON is
/// `{"status":…,"headers":{…},"body":"…","truncated":bool}`.
pub fn execute(policy: &mut NetPolicy, handle: &Handle, request_json: &str) -> (HostCall, Result<Value, String>) {
    let mut call = HostCall { kind: "http".into(), ..Default::default() };
    let parsed = match parse_request(request_json) {
        Ok(p) => p,
        Err(e) => {
            call.blocked = e.clone();
            return (call, Err(e));
        }
    };
    call.method = parsed.method.clone();
    call.host = parsed.url.host_str().unwrap_or("").to_string();
    if policy.calls_made >= MAX_CALLS_PER_RUN {
        let e = format!("A tool may make at most {MAX_CALLS_PER_RUN} web requests in one run.");
        call.blocked = e.clone();
        return (call, Err(e));
    }
    policy.calls_made += 1;

    if policy.testing() {
        return execute_mock(policy, &parsed, &mut call);
    }
    match handle.block_on(execute_real(policy, &parsed)) {
        Ok((host, reply)) => {
            call.host = host;
            (call, Ok(reply))
        }
        Err((host, e)) => {
            call.host = host;
            call.blocked = e.clone();
            (call, Err(e))
        }
    }
}

fn execute_mock(policy: &NetPolicy, parsed: &Parsed, call: &mut HostCall) -> (HostCall, Result<Value, String>) {
    let host = parsed.url.host_str().unwrap_or("").to_string();
    let default_port = if parsed.url.scheme() == "http" { 80 } else { 443 };
    let port = parsed.url.port_or_known_default().unwrap_or(default_port);
    let write = !matches!(parsed.method.as_str(), "GET" | "HEAD");
    call.host = host.clone();
    if covering(&policy.declared_network, &host, port, default_port, write).is_none() {
        let e = format!("`{host}` is not a host this tool declared, so testing cannot answer it.");
        call.blocked = e.clone();
        return (call.clone(), Err(e));
    }
    if let Some(name) = &parsed.connection {
        if !policy.declared_connections.iter().any(|c| c == name) {
            let e = format!("This tool did not declare the `{name}` connection, so it cannot use it.");
            call.blocked = e.clone();
            return (call.clone(), Err(e));
        }
    }
    let url_text = parsed.url.as_str();
    let mocks = policy.mock.as_ref().unwrap();
    match mocks.iter().find(|m| !m.url.is_empty() && url_text.starts_with(&m.url)) {
        Some(m) => {
            call.status = if m.status == 0 { 200 } else { m.status };
            let (body, ctype) = match (&m.json, &m.body) {
                (Some(j), _) => (j.to_string(), "application/json"),
                (_, Some(b)) => (b.clone(), "text/plain; charset=utf-8"),
                _ => (String::new(), "text/plain; charset=utf-8"),
            };
            let mut headers = BTreeMap::new();
            headers.insert("content-type".to_string(), ctype.to_string());
            (call.clone(), Ok(json!({ "status": call.status, "headers": headers, "body": body, "truncated": false })))
        }
        None => {
            let e = format!("No canned answer was set up for `{url_text}` while testing, so the request was not made.");
            call.blocked = e.clone();
            (call.clone(), Err(e))
        }
    }
}

type NetErr = (String, String);

/// The real thing, async. `Err` carries `(host, message)` for the run history.
async fn execute_real(policy: &NetPolicy, parsed: &Parsed) -> Result<(String, Value), NetErr> {
    let mut method = parsed.method.clone();
    let mut url = parsed.url.clone();
    let mut headers = parsed.headers.clone();
    let mut body = parsed.body.clone();
    let mut secrets: Vec<String> = Vec::new();

    for hop in 0..=MAX_REDIRECTS {
        let host = url.host_str().unwrap_or("").to_string();
        let default_port = if url.scheme() == "http" { 80 } else { 443 };
        let port = url.port_or_known_default().unwrap_or(default_port);
        let write = !matches!(method.as_str(), "GET" | "HEAD");
        let grant = covering(&policy.granted_network, &host, port, default_port, write);
        match url.scheme() {
            "https" => {}
            "http" if grant.is_some_and(allows_http) => {}
            _ => {
                return Err((host.clone(), format!(
                    "A tool may use HTTPS to `{host}` only. Plain HTTP needs a grant for `{host}:80`."
                )));
            }
        }
        let Some(_grant) = grant else {
            return Err((host.clone(), format!("`{host}` is not a host this tool may contact.")));
        };
        // The connection's secret is (re)attached for this hop only: a redirect to another
        // host never carries it, and a connection covering the new host attaches there.
        let mut hop_url = url.clone();
        let mut hop_headers: Vec<(String, String)> = headers.iter().filter(|(k, _)| k != "authorization").cloned().collect();
        if let Some(name) = &parsed.connection {
            match attach_connection(policy, name, &mut hop_url, &mut hop_headers, &host, port, default_port) {
                Ok(Some(secret)) => {
                    if !secrets.contains(&secret) {
                        secrets.push(secret);
                    }
                }
                Ok(None) => {}
                Err(e) => return Err((host.clone(), e)),
            }
        }
        let addrs = vetted_addresses(&host, port).map_err(|e| (host.clone(), e))?;
        let mut resp = None;
        let mut last_err: Option<NetErr> = None;
        for addr in addrs.iter().take(3) {
            let client = reqwest::Client::builder()
                .resolve(&host, *addr)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(|e| (host.clone(), format!("Chalk could not start the web request: {e}")))?;
            let verb: reqwest::Method = method.parse().unwrap_or(reqwest::Method::GET);
            let mut req = client.request(verb, hop_url.clone());
            for (k, v) in &hop_headers {
                if let Ok(name) = HeaderName::from_bytes(k.as_bytes()) {
                    req = req.header(name, v.as_str());
                }
            }
            if let Some(b) = &body {
                if !b.is_empty() {
                    req = req.body(b.clone());
                }
            }
            match req.send().await {
                Ok(r) => {
                    resp = Some(r);
                    break;
                }
                Err(e) => {
                    let why = if e.is_connect() {
                        format!("Chalk could not connect to `{host}`.")
                    } else if e.is_timeout() {
                        format!("`{host}` took too long to answer.")
                    } else if e.is_request() {
                        format!("The request to `{host}` could not be sent.")
                    } else {
                        format!("The request to `{host}` failed.")
                    };
                    last_err = Some((host.clone(), why));
                    if !e.is_connect() {
                        break;
                    }
                }
            }
        }
        let Some(mut resp) = resp else {
            return Err(last_err.unwrap_or_else(|| (host.clone(), format!("The request to `{host}` failed."))));
        };
        let status = resp.status().as_u16();
        let resp_headers = reply_headers(&resp, &secrets);
        url = hop_url;
        if [301, 302, 303, 307, 308].contains(&status) && hop < MAX_REDIRECTS {
            let Some(location) = resp_headers.get("location").cloned() else {
                return Ok((host, json!({ "status": status, "headers": resp_headers, "body": String::new(), "truncated": false })));
            };
            let next = url
                .join(&location)
                .map_err(|_| (host.clone(), "The site redirected to an address Chalk could not read.".to_string()))?;
            if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                if method != "HEAD" {
                    method = "GET".into();
                }
                body = None;
                headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            }
            url = next;
            continue;
        }
        let mut bytes: Vec<u8> = Vec::new();
        let mut truncated = false;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                        let keep = MAX_RESPONSE_BYTES.saturating_sub(bytes.len());
                        bytes.extend_from_slice(&chunk[..keep]);
                        truncated = true;
                        break;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => return Err((host.clone(), format!("Chalk could not read the reply from `{host}`."))),
            }
        }
        let text = scrub(&String::from_utf8_lossy(&bytes), &secrets);
        return Ok((host, json!({ "status": status, "headers": resp_headers, "body": text, "truncated": truncated })));
    }
    Err((String::new(), format!("The site redirected more than {MAX_REDIRECTS} times.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_contactable() {
        for bad in [
            "127.0.0.1", "10.0.0.5", "172.16.0.1", "192.168.1.1", "169.254.169.254", "0.0.0.0", "100.64.1.1",
            "192.0.2.1", "198.51.100.1", "203.0.113.1", "240.0.0.1", "224.0.0.1", "::1", "fe80::1", "fd00::1",
            "2001:db8::1", "::ffff:127.0.0.1", "::ffff:0a00:0001",
        ] {
            assert!(!ip_is_public(bad.parse().unwrap()), "{bad} must be refused");
        }
        for good in ["93.184.216.34", "8.8.8.8", "2606:4700:4700::1111", "1.1.1.1"] {
            assert!(ip_is_public(good.parse().unwrap()), "{good} must be allowed");
        }
    }

    #[test]
    fn grants_cover_exactly_their_hosts() {
        let grants = vec![
            NetworkItem { host: "api.example".into(), write: false, reason: String::new() },
            NetworkItem { host: "files.example:8443".into(), write: true, reason: String::new() },
            NetworkItem { host: "plain.example:80".into(), write: false, reason: String::new() },
        ];
        assert!(covering(&grants, "api.example", 443, 443, false).is_some());
        assert!(covering(&grants, "api.example", 443, 443, true).is_none(), "read grant must not cover a write");
        assert!(covering(&grants, "API.example", 443, 443, false).is_some());
        assert!(covering(&grants, "files.example", 8443, 443, true).is_some());
        assert!(covering(&grants, "files.example", 443, 443, true).is_none(), "the named port is required");
        assert!(covering(&grants, "evil.example", 443, 443, false).is_none());
        assert!(allows_http(covering(&grants, "plain.example", 80, 80, false).unwrap()), "an explicit :80 grant is the person's plain-HTTP mark");
        assert!(!allows_http(covering(&grants, "api.example", 443, 443, false).unwrap()));
        // An IP literal host is vetted before any connection.
        assert!(vetted_addresses("127.0.0.1", 443).is_err());
        assert!(vetted_addresses("93.184.216.34", 443).is_ok());
    }

    fn test_policy() -> NetPolicy {
        NetPolicy::test(
            &RequestedHosts {
                network: vec![NetworkItem { host: "api.example".into(), write: true, reason: String::new() }],
                connections: vec!["svc".into()],
            },
            vec![MockHttp { url: "https://api.example/v1/me".into(), status: 200, json: Some(json!({ "cpu": 12 })), body: None }],
        )
    }

    #[test]
    fn mocked_runs_answer_without_touching_the_network() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let handle = rt.handle().clone();
        let mut p = test_policy();
        // Connections are accepted by name in tests (no secret exists there).
        let (call, reply) = execute(&mut p, &handle, r#"{"method":"GET","url":"https://api.example/v1/me","connection":"svc"}"#);
        assert_eq!(call.status, 200, "{call:?}");
        assert_eq!(reply.unwrap()["body"], json!({ "cpu": 12 }).to_string());
        // An undeclared host is refused and recorded as blocked.
        let (call, reply) = execute(&mut p, &handle, r#"{"method":"GET","url":"https://other.example/x"}"#);
        assert!(reply.is_err());
        assert!(!call.blocked.is_empty());
        // A declared host with no canned answer is refused without a real request.
        let (call, reply) = execute(&mut p, &handle, r#"{"method":"GET","url":"https://api.example/v1/unknown"}"#);
        assert!(reply.is_err(), "{reply:?}");
        assert!(call.blocked.contains("No canned answer"), "{}", call.blocked);
        // Write to a read-only declaration, forbidden headers, bad methods.
        let mut p2 = NetPolicy::test(
            &RequestedHosts { network: vec![NetworkItem { host: "ro.example".into(), write: false, reason: String::new() }], connections: vec![] },
            vec![],
        );
        assert!(execute(&mut p2, &handle, r#"{"method":"POST","url":"https://ro.example/x","body":"{}"}"#).1.is_err());
        assert!(execute(&mut p2, &handle, r#"{"method":"GET","url":"https://ro.example/x","headers":{"Authorization":"Bearer x"}}"#).1.is_err());
        assert!(execute(&mut p2, &handle, r#"{"method":"FETCH","url":"https://ro.example/x"}"#).1.is_err());
        assert!(execute(&mut p2, &handle, r#"{"method":"GET","url":"https://user:pw@ro.example/x"}"#).1.is_err());
    }

    #[test]
    fn secrets_are_scrubbed_from_replies() {
        assert_eq!(scrub("the key is s3cret ok", &["s3cret".into()]), "the key is [hidden] ok");
        assert_eq!(scrub("nothing here", &["s3cret".into(), String::new()]), "nothing here");
    }
}
