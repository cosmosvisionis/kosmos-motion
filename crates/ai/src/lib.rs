//! Image generation against the provider's Interactions API: the request
//! body, the reply parser and a rolling spend ledger. No document, no UI and no
//! engine dependency: the engine decides what to do with the bytes.

mod body;
pub mod plan;
mod spend;

pub use body::{Block, Input, Reply, Request, Size, Task, Thinking};
pub use spend::Ledger;

/// The current image model. Its id is its contract: no alias, no "latest".
pub const MODEL: &str = "gemini-nano-banana-3";
pub const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
/// The Interactions API is versioned by date; a request without it may be
/// read as an older shape.
pub const API_REVISION: &str = "2026-05-20";

/// List price of one 1K image, in US dollars. Only 1K is priced here, so only
/// 1K may be requested: an unpriced size would spend money we can't budget.
pub const USD_PER_IMAGE: f64 = 0.03;

/// Caps: one hostile reply must not fill memory, and one request must not
/// upload a file the provider will reject anyway.
pub const MAX_IMAGE_BYTES: usize = 32 << 20;
pub const MAX_REPLY_BYTES: usize = 96 << 20;
pub const MAX_BLOCKS: usize = 8;

#[derive(Debug)]
pub enum Error {
    /// No key in the environment.
    NoKey,
    /// The provider answered with a refusal: bad key, bad model, quota.
    Refused(String),
    /// The request never completed: DNS, TLS, timeout.
    Http(String),
    /// A reply we can't read.
    BadResponse(String),
    /// Beyond one of the caps above.
    TooLarge(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoKey => write!(f, "no key: set KOSMOS_AI_KEY"),
            Error::Refused(m) | Error::Http(m) | Error::BadResponse(m) | Error::TooLarge(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// The provider's own words when it refuses, bounded so a hostile body can't
/// flood the report.
fn refusal(status: u16, text: &str) -> String {
    let message = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(serde_json::Value::as_str).map(str::to_string))
        .unwrap_or_else(|| text.chars().take(200).collect::<String>().trim().to_string());
    match status {
        401 | 403 => format!("the key was refused (HTTP {status}): {message}"),
        404 => format!("the model or endpoint was not found (HTTP 404): {message}"),
        429 => format!("the quota is used up for now (HTTP 429): {message}"),
        _ => format!("HTTP {status}: {message}"),
    }
}

/// A key and the endpoint it belongs to.
pub struct Client {
    key: String,
    endpoint: String,
}

impl Client {
    /// `KOSMOS_AI_KEY` first, then `GEMINI_API_KEY`; both trimmed, and an
    /// empty one counts as absent.
    pub fn from_env() -> Option<Client> {
        let key = ["KOSMOS_AI_KEY", "GEMINI_API_KEY"]
            .iter()
            .find_map(|k| std::env::var(k).ok())
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())?;
        Some(Client { key, endpoint: ENDPOINT.to_string() })
    }

    /// A different endpoint, for a test server or a proxy.
    pub fn at(key: impl Into<String>, endpoint: impl Into<String>) -> Client {
        Client { key: key.into(), endpoint: endpoint.into() }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    fn agent() -> ureq::Agent {
        // Decomposing a photo into layers can take minutes, so the reply
        // budget is far longer than a chat completion's.
        // WebPki is off in this build, so the root store must be named: the OS
        // checks each chain itself, as the updater does.
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_connect(Some(std::time::Duration::from_secs(15)))
            .timeout_send_request(Some(std::time::Duration::from_secs(60)))
            .timeout_send_body(Some(std::time::Duration::from_secs(120)))
            .timeout_recv_response(Some(std::time::Duration::from_secs(360)))
            .timeout_recv_body(Some(std::time::Duration::from_secs(360)))
            .http_status_as_error(false)
            .build()
            .into()
    }

    /// One generation. Blocking: callers put it on a worker thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn send(&self, req: &Request) -> Result<Reply, Error> {
        req.check()?;
        let text = self.post(&body::json(req))?;
        Ok(Reply { blocks: body::parse(&text)? })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn send(&self, _req: &Request) -> Result<Reply, Error> {
        Err(Error::Http("the web build can't reach the provider".into()))
    }

    /// One structured text answer (a motion plan). Blocking: callers put it on a worker thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn send_plan(&self, req: &plan::Request<'_>) -> Result<plan::Reply, Error> {
        if req.prompt.trim().is_empty() {
            return Err(Error::Refused("the prompt is empty".into()));
        }
        let text = self.post(&plan::json(req))?;
        plan::parse(&text)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn send_plan(&self, _req: &plan::Request<'_>) -> Result<plan::Reply, Error> {
        Err(Error::Http("the web build can't reach the provider".into()))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn post(&self, body: &serde_json::Value) -> Result<String, Error> {
        // Statuses come back as responses, not errors, so a refusal can carry
        // the provider's own sentence: a bare "HTTP 429" tells the operator
        // nothing about which quota ran out.
        let mut resp = Self::agent()
            .post(&self.endpoint)
            .header("x-goog-api-key", &self.key)
            .header("Api-Revision", API_REVISION)
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|e| Error::Http(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(MAX_REPLY_BYTES as u64)
            .read_to_string()
            .map_err(|e| Error::Http(format!("the reply could not be read: {e}")))?;
        if !(200..300).contains(&status) {
            return Err(Error::Refused(refusal(status, &text)));
        }
        Ok(text)
    }
}
