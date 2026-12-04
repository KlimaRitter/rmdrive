//! Low-level access to the reMarkable Cloud ("sync v3" protocol).
//!
//! All data are stored as blobs, addressed by their SHA-256 hash.  A single
//! "root" record names the hash of the root index, with a generation number
//! that detects concurrent modifications.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::auth::AuthConfig;
use super::cache;

pub const DEVICE_REGISTER_URL: &str = "https://my.remarkable.com/device/desktop/connect";
pub const DEVICE_DESC: &str = "desktop-linux";
pub const USER_AGENT: &str = "rmdrive <https://github.com/KlimaRitter/rmdrive>";
/// Fallback lifetime of a user token, if its expiry can't be read from it
const USER_TOKEN_VALIDITY: f64 = 3600.0;
/// How many requests to make to the cloud at once
const MAX_CONCURRENT_REQUESTS: usize = 8;
/// Blobs at most this large are cached on disk (indices, metadata, content)
pub const MAX_CACHED_BLOB: usize = 256 * 1024;
/// Candidate names for the root index blob, most likely first
pub const ROOT_INDEX_NAMES: [&str; 2] = ["root.docSchema", "roothash"];

pub fn auth_host() -> String {
    std::env::var("RMDRIVE_AUTH_HOST")
        .unwrap_or_else(|_| "https://webapp-prod.cloud.remarkable.engineering".into())
}

pub fn sync_host() -> String {
    std::env::var("RMDRIVE_SYNC_HOST").unwrap_or_else(|_| "https://internal.cloud.remarkable.com".into())
}

pub fn device_token_url() -> String {
    format!("{}/token/json/2/device/new", auth_host())
}

pub fn user_token_url() -> String {
    format!("{}/token/json/2/user/new", auth_host())
}

#[derive(Debug, thiserror::Error)]
pub enum CloudError {
    #[error("{0}")]
    Auth(String),
    #[error("{message}")]
    Api { message: String, status: Option<u16> },
    #[error("Root was modified by another client")]
    Conflict,
    #[error("{0}")]
    Format(String),
    /// No answer from the cloud at all: no network, DNS failure, timeout.
    /// The detail is only for the log; users just see that we're offline.
    #[error("You're offline")]
    Offline(String),
}

impl CloudError {
    pub fn api(message: impl Into<String>) -> CloudError {
        CloudError::Api { message: message.into(), status: None }
    }
    pub fn status(&self) -> Option<u16> {
        match self {
            CloudError::Api { status, .. } => *status,
            _ => None,
        }
    }
    pub fn is_offline(&self) -> bool {
        matches!(self, CloudError::Offline(_))
    }
}

pub type Result<T> = std::result::Result<T, CloudError>;

// HTTP plumbing ------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    #[allow(dead_code)]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    #[allow(dead_code)]
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> HttpResponse {
        HttpResponse { status, headers: Vec::new(), body: body.into() }
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Sends HTTP requests: the network, or an imitation of the cloud in tests.
pub trait Transport: Send + Sync {
    fn send(&self, req: HttpRequest) -> BoxFuture<'_, std::result::Result<HttpResponse, String>>;
}

pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new() -> ReqwestTransport {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .expect("HTTP client");
        ReqwestTransport { client }
    }
}

impl Transport for ReqwestTransport {
    fn send(&self, req: HttpRequest) -> BoxFuture<'_, std::result::Result<HttpResponse, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|e| e.to_string())?;
            let mut builder = self.client.request(method, &req.url);
            for (k, v) in &req.headers {
                builder = builder.header(k, v);
            }
            if !req.body.is_empty() || req.method == "PUT" || req.method == "POST" {
                builder = builder.body(req.body);
            }
            let resp = builder.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok(HttpResponse { status, headers, body })
        })
    }
}

/// The expiry time (as a Unix timestamp) of a JWT, or None.
fn jwt_expiry(token: &str) -> Option<f64> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("exp")?.as_f64()
}

pub fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn crc32c_b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(crc32c::crc32c(data).to_be_bytes())
}

/// API client for the reMarkable Cloud.
pub struct Client {
    pub config: Mutex<AuthConfig>,
    sync_host: String,
    transport: Arc<dyn Transport>,
    limiter: Semaphore,
    renew_lock: tokio::sync::Mutex<()>,
    /// Name of the root index blob, as the server knows it
    pub root_filename: Mutex<String>,
}

impl Client {
    pub fn new(config: AuthConfig, transport: Arc<dyn Transport>, sync_host: String) -> Client {
        Client {
            config: Mutex::new(config),
            sync_host: sync_host.trim_end_matches('/').to_string(),
            transport,
            limiter: Semaphore::new(MAX_CONCURRENT_REQUESTS),
            renew_lock: tokio::sync::Mutex::new(()),
            root_filename: Mutex::new(ROOT_INDEX_NAMES[0].to_string()),
        }
    }

    pub fn default_client() -> Client {
        Client::new(AuthConfig::load(None), Arc::new(ReqwestTransport::new()), sync_host())
    }

    fn cfg(&self) -> std::sync::MutexGuard<'_, AuthConfig> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn root_filename(&self) -> String {
        self.root_filename.lock().unwrap().clone()
    }

    pub async fn request(
        &self,
        method: &str,
        url: &str,
        body: Vec<u8>,
        headers: Vec<(String, String)>,
        auth: bool,
    ) -> Result<HttpResponse> {
        let url = if url.starts_with("http") {
            url.to_string()
        } else {
            format!("{}/{}", self.sync_host, url.trim_start_matches('/'))
        };
        let mut retries = 3;
        let mut allow_renew = true;
        loop {
            let mut all = vec![("user-agent".to_string(), USER_AGENT.to_string())];
            if auth {
                if !self.user_token_valid() {
                    Box::pin(self.renew_token()).await?;
                }
                let token = self.cfg().get_str("usertoken").unwrap_or_default();
                all.push(("authorization".into(), format!("Bearer {token}")));
            }
            all.extend(headers.iter().cloned());
            let req = HttpRequest { method: method.into(), url: url.clone(), headers: all, body: body.clone() };
            let resp = {
                let _permit = self.limiter.acquire().await.expect("semaphore");
                self.transport
                    .send(req)
                    .await
                    .map_err(|e| {
                        log::debug!("{method} {url} failed: {e}");
                        CloudError::Offline(e)
                    })?
            };
            if resp.status == 429 && retries > 0 {
                let delay = resp
                    .header("retry-after")
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(2.0)
                    .min(30.0);
                log::info!("Rate limited by the cloud; waiting {delay}s");
                tokio::time::sleep(Duration::from_secs_f64(delay)).await;
                retries -= 1;
                continue;
            }
            if auth && allow_renew && resp.status == 401 {
                log::debug!("Got 401 code; trying to renew token");
                Box::pin(self.renew_token()).await?;
                allow_renew = false;
                continue;
            }
            return Ok(resp);
        }
    }

    fn check(resp: HttpResponse, what: &str) -> Result<HttpResponse> {
        if resp.status >= 400 {
            let text = resp.text();
            log::error!("{what} failed with status {}: {}", resp.status, &text[..text.len().min(200)]);
            return Err(CloudError::Api {
                message: format!("{what} failed with status {}", resp.status),
                status: Some(resp.status),
            });
        }
        Ok(resp)
    }

    // Authentication -------------------------------------------------------------

    fn user_token_valid(&self) -> bool {
        let cfg = self.cfg();
        let Some(token) = cfg.get_str("usertoken") else { return false };
        let expiry = jwt_expiry(&token)
            .unwrap_or_else(|| cfg.get_f64("usertoken-timestamp").unwrap_or(0.0) + USER_TOKEN_VALIDITY);
        // Renew a minute early, to avoid racing the expiry
        now_ts() < expiry - 60.0
    }

    pub fn has_device_token(&self) -> bool {
        self.cfg().get_str("devicetoken").is_some()
    }

    pub fn forget_device_token(&self) {
        self.cfg().remove("devicetoken");
    }

    /// Register this client with a one-time code from DEVICE_REGISTER_URL.
    pub async fn register_device(&self, code: &str) -> Result<()> {
        let body = json!({
            "code": code.trim(),
            "deviceDesc": DEVICE_DESC,
            "deviceID": uuid::Uuid::new_v4().to_string(),
        });
        let resp = self
            .request(
                "POST",
                &device_token_url(),
                serde_json::to_vec(&body).unwrap(),
                vec![("content-type".into(), "application/json".into())],
                false,
            )
            .await?;
        let text = resp.text();
        if resp.status != 200 || text.trim().is_empty() {
            return Err(CloudError::Auth(format!(
                "Could not register device (status code {})",
                resp.status
            )));
        }
        self.cfg().set("devicetoken", Value::String(text.trim().into()));
        self.renew_token().await
    }

    pub async fn renew_token(&self) -> Result<()> {
        let _guard = self.renew_lock.lock().await;
        if self.user_token_valid() {
            // Someone else renewed it while we waited
            if self.cfg().get_f64("usertoken-timestamp").unwrap_or(0.0) > now_ts() - 5.0 {
                return Ok(());
            }
        }
        log::debug!("Renewing user token");
        let device = self
            .cfg()
            .get_str("devicetoken")
            .ok_or_else(|| CloudError::Auth("Please register a device first".into()))?;
        let resp = self
            .request("POST", &user_token_url(), Vec::new(), vec![("authorization".into(), format!("Bearer {device}"))], false)
            .await?;
        let text = resp.text();
        if resp.status >= 400 || text.trim().is_empty() {
            let detail: String = text.trim().chars().take(200).collect();
            return Err(CloudError::Auth(format!(
                "Cannot renew user token from {} (status code {}){}",
                auth_host(),
                resp.status,
                if detail.is_empty() { String::new() } else { format!(": {detail}") }
            )));
        }
        self.cfg().update(vec![
            ("usertoken", Value::String(text.trim().into())),
            ("usertoken-timestamp", json!(now_ts())),
        ]);
        Ok(())
    }

    // Sync protocol ---------------------------------------------------------------

    /// (hash, generation, schema version) of the root index.
    pub async fn get_root(&self) -> Result<(String, i64, Option<u32>)> {
        let mut resp = self.request("GET", "/sync/v4/root", Vec::new(), Vec::new(), true).await?;
        if resp.status == 404 {
            resp = self.request("GET", "/sync/v3/root", Vec::new(), Vec::new(), true).await?;
        }
        let resp = Self::check(resp, "Getting root")?;
        let data: Value = serde_json::from_slice(&resp.body)
            .map_err(|_| CloudError::api("Unexpected response for root"))?;
        let hash = data.get("hash").and_then(Value::as_str).unwrap_or("").to_string();
        let generation = data
            .get("generation")
            .and_then(Value::as_i64)
            .ok_or_else(|| CloudError::api("Unexpected response for root"))?;
        let schema = data.get("schemaVersion").and_then(Value::as_u64).map(|v| v as u32);
        Ok((hash, generation, schema))
    }

    /// Point the root to a new index.  Fails with Conflict if the root has
    /// been changed since `generation`.
    pub async fn put_root(&self, hash: &str, generation: i64) -> Result<Option<i64>> {
        let body = json!({"broadcast": true, "generation": generation, "hash": hash});
        let resp = self
            .request(
                "PUT",
                "/sync/v3/root",
                serde_json::to_vec(&body).unwrap(),
                vec![("content-type".into(), "application/json".into())],
                true,
            )
            .await?;
        if resp.status == 409 || resp.status == 412 {
            return Err(CloudError::Conflict);
        }
        let resp = Self::check(resp, "Updating root")?;
        Ok(serde_json::from_slice::<Value>(&resp.body)
            .ok()
            .and_then(|v| v.get("generation").and_then(Value::as_i64)))
    }

    /// Download a blob.  The server checks the `rm-filename` header against
    /// the name the blob was uploaded under; `names` are tried in turn.
    pub async fn get_blob(&self, hash: &str, names: &[&str], cacheable: bool) -> Result<Vec<u8>> {
        if cacheable {
            if let Some(data) = cache::get_blob(hash) {
                return Ok(data);
            }
        }
        let mut last = None;
        for (i, name) in names.iter().enumerate() {
            let resp = self
                .request(
                    "GET",
                    &format!("/sync/v3/files/{hash}"),
                    Vec::new(),
                    vec![("rm-filename".into(), name.to_string())],
                    true,
                )
                .await?;
            if resp.status == 400 && resp.text().contains("rm-filename") && i + 1 < names.len() {
                log::debug!("Server rejected rm-filename {name:?}; trying {:?}", names[i + 1]);
                continue;
            }
            let resp = Self::check(resp, &format!("Downloading {name}"))?;
            if names.len() > 1 {
                log::info!("Root index is named {name:?}");
                *self.root_filename.lock().unwrap() = name.to_string();
            }
            last = Some(resp.body);
            break;
        }
        let data = last.ok_or_else(|| CloudError::api("No name to download the blob under"))?;
        if cacheable && data.len() <= MAX_CACHED_BLOB {
            cache::set_blob(hash, &data);
        }
        Ok(data)
    }

    pub async fn get_file(&self, hash: &str, name: &str) -> Result<Vec<u8>> {
        self.get_blob(hash, &[name], false).await
    }

    pub async fn put_blob(&self, hash: &str, data: Vec<u8>, filename: &str) -> Result<()> {
        let headers = vec![
            ("content-type".into(), "application/octet-stream".into()),
            ("rm-filename".into(), filename.to_string()),
            ("x-goog-hash".into(), format!("crc32c={}", crc32c_b64(&data))),
        ];
        let small = data.len() <= MAX_CACHED_BLOB;
        let copy = if small { Some(data.clone()) } else { None };
        let resp = self
            .request("PUT", &format!("/sync/v3/files/{hash}"), data, headers, true)
            .await?;
        Self::check(resp, &format!("Uploading {filename}"))?;
        if let Some(d) = copy {
            cache::set_blob(hash, &d);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_jwt_expiry() {
        let enc = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
        let token = format!("{}.{}.sig", enc(&json!({"alg": "none"})), enc(&json!({"exp": 1234.5})));
        assert_eq!(jwt_expiry(&token), Some(1234.5));
        assert_eq!(jwt_expiry("nonsense"), None);
    }

    #[test]
    fn crc_matches_python() {
        // base64(crc32c(b"hello").to_bytes(4, 'big')) from the Python version
        assert_eq!(crc32c_b64(b"hello"), "mnG7TA==");
    }

    struct NoNetwork;
    impl Transport for NoNetwork {
        fn send(&self, _req: HttpRequest) -> BoxFuture<'_, std::result::Result<HttpResponse, String>> {
            Box::pin(async { Err("error sending request for url (https://example.invalid/)".to_string()) })
        }
    }

    #[tokio::test]
    async fn no_network_is_offline_without_the_url() {
        let dir = std::env::temp_dir().join(format!("rmdrive-offline-test-{}", std::process::id()));
        let client = Client::new(
            crate::cloud::auth::AuthConfig::load(Some(dir.join("auth.json"))),
            Arc::new(NoNetwork),
            "example.invalid".into(),
        );
        let err = client.request("GET", "https://example.invalid/sync/v4/root", Vec::new(), Vec::new(), false).await.unwrap_err();
        assert!(err.is_offline());
        assert_eq!(err.to_string(), "You're offline");
    }
}
