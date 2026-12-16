//! Unified Google TV Device OAuth (`google.com/device`) for YouTube and YouTube Music.
//!
//! Uses RFC 8628 Device Authorization Grant with zero browser cookie scraping and
//! zero hardcoded OAuth secrets in source code. Credentials are either supplied via
//! optional environment overrides (`ASTORIA_YT_CLIENT_ID` / `ASTORIA_YT_CLIENT_SECRET`,
//! with legacy `AUDIA_YT_CLIENT_ID` / `AUDIA_YT_CLIENT_SECRET` fallback)
//! or discovered at runtime from the public YouTube TV client configuration.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::USER_AGENT;
use serde::{Deserialize, Serialize};

const TV_PAGE_URL: &str = "https://www.youtube.com/tv";
const TV_UA: &str = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version";
const DEVICE_CODE_URL: &str = "https://oauth2.googleapis.com/device/code";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const YOUTUBE_SCOPES: &[&str] = &[
    "http://gdata.youtube.com https://www.googleapis.com/auth/youtube",
    "https://www.googleapis.com/auth/youtube",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClientConfig {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    #[serde(alias = "verification_uri")]
    pub verification_url: String,
    #[serde(default = "default_expires_in")]
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_expires_in() -> u64 {
    1800
}

fn default_interval() -> u64 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredYouTubeAuth {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    pub access_token: Option<String>,
    pub expires_at_unix: u64,
    pub account_name: Option<String>,
}

impl StoredYouTubeAuth {
    pub fn has_valid_access_token(&self) -> Option<&str> {
        let tok = self.access_token.as_deref()?;
        if tok.is_empty() {
            return None;
        }
        let now = now_unix();
        if now + 90 < self.expires_at_unix {
            Some(tok)
        } else {
            None
        }
    }
}

#[derive(Debug, Deserialize)]
struct TokenSuccessResp {
    access_token: String,
    #[serde(default = "default_token_expires")]
    expires_in: u64,
    refresh_token: Option<String>,
}

fn default_token_expires() -> u64 {
    3600
}

#[derive(Debug, Deserialize)]
struct TokenErrorResp {
    error: String,
    error_description: Option<String>,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const YT_CLIENT_ID_ENV: &str = "ASTORIA_YT_CLIENT_ID";
const YT_CLIENT_SECRET_ENV: &str = "ASTORIA_YT_CLIENT_SECRET";
const LEGACY_YT_CLIENT_ID_ENV: &str = "AUDIA_YT_CLIENT_ID";
const LEGACY_YT_CLIENT_SECRET_ENV: &str = "AUDIA_YT_CLIENT_SECRET";

/// Returns `dirs::data_local_dir()/astoria/youtube_auth.json`.
pub fn auth_cache_path() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
    base.join("astoria").join("youtube_auth.json")
}

pub fn resolve_env_override_from<F>(mut get_var: F) -> Option<OAuthClientConfig>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut read_with_fallback = |primary: &str, legacy: &str| {
        get_var(primary)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                get_var(legacy)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            })
    };
    let cid = read_with_fallback(YT_CLIENT_ID_ENV, LEGACY_YT_CLIENT_ID_ENV)?;
    let csec = read_with_fallback(YT_CLIENT_SECRET_ENV, LEGACY_YT_CLIENT_SECRET_ENV)?;
    Some(OAuthClientConfig {
        client_id: cid,
        client_secret: csec,
    })
}

pub fn load_cached_auth() -> Option<StoredYouTubeAuth> {
    let path = auth_cache_path();
    let raw = std::fs::read_to_string(path).ok()?;
    let auth: StoredYouTubeAuth = serde_json::from_str(&raw).ok()?;
    if auth.refresh_token.is_empty() || auth.client_id.is_empty() {
        return None;
    }
    Some(auth)
}

pub fn save_cached_auth(auth: &StoredYouTubeAuth) -> Result<(), String> {
    let path = auth_cache_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create auth directory: {e}"))?;
    }
    let json = serde_json::to_string_pretty(auth)
        .map_err(|e| format!("failed to serialize auth cache: {e}"))?;
    std::fs::write(&path, json).map_err(|e| format!("failed to write auth cache: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

pub fn delete_cached_auth() {
    let _ = std::fs::remove_file(auth_cache_path());
}

/// Extracts TV OAuth `(client_id, client_secret)` pairs from the public YouTube TV script bundle.
pub fn parse_tv_oauth_configs_from_js(js: &str) -> Vec<OAuthClientConfig> {
    let mut configs: Vec<(bool, OAuthClientConfig)> = Vec::new();
    let needle = "clientId:\"";
    let mut search_from = 0usize;

    while let Some(rel_idx) = js[search_from..].find(needle) {
        let abs_idx = search_from + rel_idx;
        let id_start = abs_idx + needle.len();
        search_from = id_start;

        let Some(id_end_rel) = js[id_start..].find('"') else {
            break;
        };
        let client_id = &js[id_start..id_start + id_end_rel];
        if !client_id.ends_with(".apps.googleusercontent.com")
            || !client_id.bytes().next().is_some_and(|b| b.is_ascii_digit())
        {
            continue;
        }

        let after_id = (id_start + id_end_rel + 1).min(js.len());
        let window_end = floor_char_boundary(js, after_id.saturating_add(160).min(js.len()));
        let window = &js[after_id..window_end];
        let obj_slice = match window.find('}') {
            Some(brace) => &window[..brace],
            None => window,
        };

        // Match `,<ident>:"<secret>"` inside the same object literal
        if let Some(secret) = extract_second_quoted_field(obj_slice) {
            let prefix_start = ceil_char_boundary(js, abs_idx.saturating_sub(12));
            let prefix = &js[prefix_start..abs_idx];
            let is_primary = prefix.contains("Fs={") || prefix.contains("clientSecret");
            let cfg = OAuthClientConfig {
                client_id: client_id.to_string(),
                client_secret: secret,
            };
            if !configs.iter().any(|(_, c)| c.client_id == cfg.client_id) {
                configs.push((is_primary, cfg));
            }
        }
    }

    // Prefer the primary TV client config first
    configs.sort_by_key(|(is_primary, _)| !*is_primary);
    configs.into_iter().map(|(_, c)| c).collect()
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn extract_second_quoted_field(slice: &str) -> Option<String> {
    let comma = slice.find(',')?;
    let after_comma = &slice[comma + 1..];
    let colon_quote = after_comma.find(":\"")?;
    let key = after_comma[..colon_quote].trim();
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
    {
        return None;
    }
    let val_start = colon_quote + 2;
    let val_end = after_comma[val_start..].find('"')?;
    let secret = &after_comma[val_start..val_start + val_end];
    if secret.len() >= 10 && secret.len() <= 96 && !secret.contains(' ') {
        Some(secret.to_string())
    } else {
        None
    }
}

/// Extracts the TV application script URL from `https://www.youtube.com/tv` HTML.
pub fn extract_tv_script_url(html: &str) -> Option<String> {
    let mut pos = 0usize;
    while let Some(rel) = html[pos..].find("<script") {
        let start = pos + rel;
        let end = html[start..].find('>')? + start;
        let tag = &html[start..end];
        pos = end + 1;
        if let Some(src_pos) = tag.find("src=\"") {
            let val_start = src_pos + 5;
            if let Some(val_end) = tag[val_start..].find('"') {
                let src = &tag[val_start..val_start + val_end];
                if src.contains("kabuki") || src.contains("tv-player") || src.contains("base.js") {
                    return Some(if src.starts_with("http://") || src.starts_with("https://") {
                        src.to_string()
                    } else if src.starts_with("//") {
                        format!("https:{src}")
                    } else {
                        format!("https://www.youtube.com{src}")
                    });
                }
            }
        }
    }
    None
}

/// Discovers TV Device OAuth client configuration at runtime (checking optional environment
/// overrides first, then fetching the public YouTube TV client configuration).
pub async fn discover_tv_oauth_clients(
    http: &reqwest::Client,
) -> Result<Vec<OAuthClientConfig>, String> {
    let mut out = Vec::new();
    if let Some(cfg) = resolve_env_override_from(|k| std::env::var(k).ok()) {
        out.push(cfg);
    }

    if let Ok(resp) = http.get(TV_PAGE_URL).header(USER_AGENT, TV_UA).send().await {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                if let Some(js_url) = extract_tv_script_url(&html) {
                    if let Ok(js_resp) = http.get(&js_url).header(USER_AGENT, TV_UA).send().await {
                        if js_resp.status().is_success() {
                            if let Ok(js) = js_resp.text().await {
                                for cfg in parse_tv_oauth_configs_from_js(&js) {
                                    if !out.iter().any(|c| c.client_id == cfg.client_id) {
                                        out.push(cfg);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if out.is_empty() {
        return Err(
            "Could not discover YouTube TV OAuth client config (set ASTORIA_YT_CLIENT_ID and ASTORIA_YT_CLIENT_SECRET or check internet connection)."
                .to_string(),
        );
    }
    Ok(out)
}

/// Requests a Google Device OAuth user code (`google.com/device`) for the first accepted client config.
pub async fn request_device_code(
    http: &reqwest::Client,
) -> Result<(OAuthClientConfig, DeviceCodeResponse), String> {
    let clients = discover_tv_oauth_clients(http).await?;
    let mut last_err = String::from("no OAuth clients accepted");

    for cfg in clients {
        for scope in YOUTUBE_SCOPES {
            let form = [
                ("client_id", cfg.client_id.as_str()),
                ("scope", *scope),
            ];
            let resp = match http
                .post(DEVICE_CODE_URL)
                .header(USER_AGENT, TV_UA)
                .form(&form)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("device code request failed: {e}");
                    continue;
                }
            };

            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                if let Ok(parsed) = serde_json::from_str::<DeviceCodeResponse>(&text) {
                    return Ok((cfg, parsed));
                }
                last_err = format!("unexpected device code JSON: {text}");
            } else {
                last_err = format!("HTTP {status}: {}", text.chars().take(160).collect::<String>());
            }
        }
    }

    Err(format!("YouTube Device OAuth init failed: {last_err}"))
}

/// Polls Google's OAuth token endpoint until the user authorizes the device code,
/// the code expires, or `cancel` is triggered.
pub async fn poll_device_token(
    http: &reqwest::Client,
    cfg: &OAuthClientConfig,
    device: &DeviceCodeResponse,
    cancel: &AtomicBool,
) -> Result<StoredYouTubeAuth, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(device.expires_in.min(900));
    let mut poll_secs = device.interval.max(3);

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Sign-in cancelled.".to_string());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Device sign-in code expired. Click Sign In to try again.".to_string());
        }

        // Sleep in short slices so Cancel responds within ~250 ms
        let wait_until = tokio::time::Instant::now() + Duration::from_secs(poll_secs);
        while tokio::time::Instant::now() < wait_until {
            if cancel.load(Ordering::Relaxed) {
                return Err("Sign-in cancelled.".to_string());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        let form = [
            ("client_id", cfg.client_id.as_str()),
            ("client_secret", cfg.client_secret.as_str()),
            ("device_code", device.device_code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];

        let resp = http
            .post(TOKEN_URL)
            .header(USER_AGENT, TV_UA)
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("token poll failed: {e}"))?;

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();

        if status.is_success() {
            let tok: TokenSuccessResp = serde_json::from_str(&text)
                .map_err(|e| format!("token response parse failed: {e}"))?;
            let refresh = tok
                .refresh_token
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Google OAuth did not return a refresh token".to_string())?;
            return Ok(StoredYouTubeAuth {
                client_id: cfg.client_id.clone(),
                client_secret: cfg.client_secret.clone(),
                refresh_token: refresh,
                access_token: Some(tok.access_token),
                expires_at_unix: now_unix() + tok.expires_in,
                account_name: None,
            });
        }

        if let Ok(err) = serde_json::from_str::<TokenErrorResp>(&text) {
            match err.error.as_str() {
                "authorization_pending" => continue,
                "slow_down" => {
                    poll_secs = (poll_secs + 5).min(30);
                    continue;
                }
                "access_denied" => {
                    return Err("Google account access was denied.".to_string());
                }
                "expired_token" => {
                    return Err("Device code expired. Click Sign In to generate a new code.".to_string());
                }
                other => {
                    let detail = err.error_description.unwrap_or_default();
                    return Err(format!("OAuth error ({other}): {detail}"));
                }
            }
        }
    }
}

/// Refreshes the cached access token using the persisted refresh token.
pub async fn refresh_access_token(
    http: &reqwest::Client,
    auth: &mut StoredYouTubeAuth,
) -> Result<String, String> {
    if let Some(valid) = auth.has_valid_access_token() {
        return Ok(valid.to_string());
    }

    let form = [
        ("client_id", auth.client_id.as_str()),
        ("client_secret", auth.client_secret.as_str()),
        ("refresh_token", auth.refresh_token.as_str()),
        ("grant_type", "refresh_token"),
    ];

    let resp = http
        .post(TOKEN_URL)
        .header(USER_AGENT, TV_UA)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("token refresh request failed: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("token refresh HTTP {status}: {}", text.chars().take(160).collect::<String>()));
    }

    let parsed: TokenSuccessResp = serde_json::from_str(&text)
        .map_err(|e| format!("token refresh JSON parse failed: {e}"))?;

    auth.access_token = Some(parsed.access_token.clone());
    auth.expires_at_unix = now_unix() + parsed.expires_in;
    if let Some(new_refresh) = parsed.refresh_token.filter(|s| !s.is_empty()) {
        auth.refresh_token = new_refresh;
    }
    let _ = save_cached_auth(auth);
    Ok(parsed.access_token)
}
