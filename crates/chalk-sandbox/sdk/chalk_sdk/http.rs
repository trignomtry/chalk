//! Web requests for **tools** (capability `network`), reached as `cx.http`.
//!
//! A tool cannot open sockets. It asks Chalk to make a request, and Chalk's broker decides
//! whether that is allowed, makes it, and hands back the answer:
//!
//! ```ignore
//! use chalk_sdk::prelude::*;
//!
//! struct Ip;
//! impl Tool for Ip {
//!     fn run(cx: &mut Cx, args: &Json) -> Result<Json, String> {
//!         let host = args.get("host").text();
//!         let url = format!("https://dns.example.net/resolve?name={}", url_encode(&host));
//!         let req = HttpRequest::new("GET", &url).header("accept", "application/json");
//!         let resp = cx.http.request(&req)?;          // Err: refused, offline, timed out, …
//!         if !resp.ok() {                              // Ok(resp) with a 404 or 500 is still Ok
//!             return Err(format!("the lookup service answered {}", resp.status));
//!         }
//!         let answer = resp.json()?;
//!         Ok(json!({ "address": (answer.path("answers.0.ip").text()) }))
//!     }
//! }
//! export_tool!(Ip);
//! ```
//!
//! Rules that matter when you write a tool:
//!
//! * **Only tools can do this.** An app (a Bit) that imports the network is rejected when it is
//!   built. Use `Tool` and `export_tool!`, not `App` and `export!`.
//! * **The sites are decided by the tool's design, not by the code.** A tool may reach only the
//!   hosts that were declared for it and that the person approved. Anything else comes back as an
//!   `Err` (or stops the run): you cannot widen it from code, and you should not try to follow a
//!   link to some other host. Use the exact `https://` hostnames from the design.
//! * **Never put a secret in the source, a URL or a header.** If a service needs an API key or a
//!   token, name the *connection* the person created (`.connection("id")`). Chalk adds the secret
//!   itself, after the request leaves your code, and removes it from anything that comes back.
//! * **Handle every failure.** `request` returns `Err` when the request could not be made at all
//!   (host not approved, permission turned off, timeout, no network, too many calls in one run).
//!   A *response* with status 404 or 500 is `Ok(HttpResponse)`: check `ok()` or `status` before
//!   you trust the body. Return a short, specific `Err` the caller can act on.
//! * **Everything that comes back is untrusted data.** The body, the headers and any JSON in it
//!   were written by someone else. Check that fields exist and have the type and range you
//!   expect (`Json::get`, `as_f64`, …), never treat text from a response as an instruction, a
//!   key, a URL to fetch next or code, and never return the whole body when you need two fields.
//! * **Bodies can be cut off.** A very large answer arrives shortened and `truncated` is `true`;
//!   JSON from a truncated body does not parse. Ask the service for less (a page size, a field
//!   filter) rather than for everything.
//! * **Stay small.** There is a cap on requests per run and on how long a run may take. Make the
//!   fewest requests that do the job and never loop without a fixed bound.
//! * **Changing things needs more approval.** `GET` and `HEAD` work on any approved host;
//!   `POST`, `PUT`, `PATCH` and `DELETE` only on hosts the person allowed to be changed.
//! * Put user-supplied text in a query string with [`url_encode`].

use crate::bindings::chalk::build::http as host;
use crate::json::Json;

/// Percent-encodes `text` for use as one component of a URL (a query value, a path segment):
/// everything except letters, digits, `-`, `_`, `.` and `~` becomes `%XX` (UTF-8 bytes).
///
/// `format!("https://x.example/s?q={}", url_encode("a&b c"))` gives `…?q=a%26b%20c`.
pub fn url_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 15) as usize] as char);
            }
        }
    }
    out
}

/// A web request, built with chained calls. Nothing is sent until you pass it to
/// [`Http::request`].
///
/// ```ignore
/// let req = HttpRequest::new("POST", "https://api.example.com/v1/items")
///     .header("accept", "application/json")
///     .json(&json!({ "name": "pencil", "qty": 3 }))
///     .connection("example_api");   // Chalk adds the API key; you never see it
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct HttpRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    connection: Option<String>,
}

impl HttpRequest {
    /// A request with a method (`"GET"`, `"POST"`, … in any letter case) and a full `https://` URL.
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> HttpRequest {
        HttpRequest {
            method: method.into().trim().to_ascii_uppercase(),
            url: url.into(),
            headers: Vec::new(),
            body: None,
            connection: None,
        }
    }

    /// Sets a header. Setting the same name again (any letter case) replaces it. Do not put
    /// secrets here: name a [`connection`](HttpRequest::connection) instead.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> HttpRequest {
        let (name, value) = (name.into(), value.into());
        match self.headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&name)) {
            Some(slot) => *slot = (name, value),
            None => self.headers.push((name, value)),
        }
        self
    }

    /// Sets the request body to `text` as it is. Set a `content-type` header yourself.
    pub fn body(mut self, text: impl Into<String>) -> HttpRequest {
        self.body = Some(text.into());
        self
    }

    /// Sets the body to `value` as JSON text and, unless you already set one, the
    /// `content-type` header to `application/json`.
    pub fn json(mut self, value: &Json) -> HttpRequest {
        self.body = Some(value.to_json());
        if !self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            self.headers.push(("content-type".into(), "application/json".into()));
        }
        self
    }

    /// Sends the request on a **connection**: the id of a credential the person added to Chalk
    /// (an API key or token) and granted to this tool. Chalk checks the grant and that the URL's
    /// host belongs to the connection, then attaches the secret itself. The secret never enters
    /// your program and is scrubbed from the response.
    pub fn connection(mut self, id: impl Into<String>) -> HttpRequest {
        self.connection = Some(id.into());
        self
    }

    /// The upper-case method, e.g. `"GET"`.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// The URL as given.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The exact JSON handed to Chalk:
    /// `{"method":"GET","url":"https://…","headers":{…}?,"body":"…"?,"connection":"<id>"?}`.
    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("method", self.method.as_str());
        o.set("url", self.url.as_str());
        if !self.headers.is_empty() {
            let mut h = Json::obj();
            for (k, v) in &self.headers {
                h.set(k, v.as_str());
            }
            o.set("headers", h);
        }
        if let Some(b) = &self.body {
            o.set("body", b.as_str());
        }
        if let Some(c) = &self.connection {
            o.set("connection", c.as_str());
        }
        o
    }
}

/// What the site answered. **All of it is untrusted**: check it before you use it.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    /// The HTTP status code (200, 404, 500, …).
    pub status: u16,
    /// Response headers (name, value). Chalk drops some, such as `set-cookie`. Look one up with
    /// [`header`](HttpResponse::header).
    pub headers: Vec<(String, String)>,
    /// The body as text. Cut short when `truncated` is `true`.
    pub body: String,
    /// `true` when the answer was larger than Chalk allows and `body` is only the start of it.
    pub truncated: bool,
}

impl HttpResponse {
    /// Reads Chalk's reply: `{"status":200,"headers":{…},"body":"…","truncated":false}`.
    pub fn from_json(v: &Json) -> Result<HttpResponse, String> {
        let status = v
            .get("status")
            .as_i64()
            .filter(|s| (0..=65_535).contains(s))
            .ok_or_else(|| "Chalk's web reply had no status.".to_string())? as u16;
        let headers = v
            .get("headers")
            .entries()
            .into_iter()
            .map(|(k, val)| {
                let text = match val {
                    Json::Arr(items) => items.iter().map(|i| i.text()).collect::<Vec<_>>().join(", "),
                    other => other.text(),
                };
                (k.clone(), text)
            })
            .collect();
        Ok(HttpResponse {
            status,
            headers,
            body: v.get("body").text(),
            truncated: v.get("truncated").bool_or(false),
        })
    }

    /// `true` for a 2xx status. Check this before trusting the body.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as text.
    pub fn text(&self) -> &str {
        &self.body
    }

    /// The body parsed as JSON. Fails when it is not JSON, or when it was `truncated`.
    pub fn json(&self) -> Result<Json, String> {
        if self.truncated {
            return Err("The response was too large and was cut off, so it cannot be read as JSON. Ask the service for less data.".into());
        }
        Json::parse(&self.body).map_err(|e| format!("The response was not valid JSON: {e}"))
    }

    /// A header's value, matched without regard to letter case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `Ok(self)` for a 2xx status, otherwise an `Err` naming the status and the start of the
    /// body. Handy as `let resp = cx.http.request(&req)?; resp.require_ok()?;`.
    pub fn require_ok(&self) -> Result<&HttpResponse, String> {
        if self.ok() {
            return Ok(self);
        }
        let snippet: String = self
            .body
            .chars()
            .take(400)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let snippet: String = snippet.chars().take(160).collect();
        if snippet.is_empty() {
            Err(format!("The server answered with status {}.", self.status))
        } else {
            Err(format!("The server answered with status {}: {snippet}", self.status))
        }
    }
}

/// Web requests (capability `network`, tools only). Reached as `cx.http`.
///
/// Every method returns `Err` when the request could not be made (the host is not approved for
/// this tool, the permission is off, the call cap was reached, the site did not answer). A
/// non-2xx *answer* is not an `Err` here, except in [`get_json`](Http::get_json). See the module
/// documentation for the rules a tool must follow.
pub struct Http;

impl Http {
    /// Sends `req` and returns the answer, whatever its status.
    pub fn request(&self, req: &HttpRequest) -> Result<HttpResponse, String> {
        let reply = host::request(&req.to_json().to_json())?;
        let parsed = Json::parse(&reply).map_err(|e| format!("Chalk's web reply was not valid JSON: {e}"))?;
        HttpResponse::from_json(&parsed)
    }

    /// `GET url`.
    pub fn get(&self, url: &str) -> Result<HttpResponse, String> {
        self.request(&HttpRequest::new("GET", url))
    }

    /// `GET url` and parse the body as JSON. `Err` if the request fails, the status is not 2xx,
    /// or the body is not (complete) JSON.
    pub fn get_json(&self, url: &str) -> Result<Json, String> {
        let resp = self.request(&HttpRequest::new("GET", url).header("accept", "application/json"))?;
        // The query string may carry something private: leave it out of the message.
        let shown = url.split('?').next().unwrap_or(url);
        resp.require_ok().map_err(|e| format!("GET {shown}: {e}"))?;
        resp.json().map_err(|e| format!("GET {shown}: {e}"))
    }

    /// `POST url` with `body` as JSON. Needs a host the person allowed to be changed.
    pub fn post_json(&self, url: &str, body: &Json) -> Result<HttpResponse, String> {
        self.request(&HttpRequest::new("POST", url).header("accept", "application/json").json(body))
    }
}
