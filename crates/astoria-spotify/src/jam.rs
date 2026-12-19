//! Official Spotify Jam (`social-connect/v2` and `social-connect/v3`) models,
//! invite link / short-URL token resolution, and native `spclient` session operations.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use librespot_core::error::ErrorKind;
use librespot_core::session::Session;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE, LOCATION, USER_AGENT};
use reqwest::Method;
use serde_json::Value;

use crate::oauth::percent_encode;

/// A participant inside an active Spotify Jam session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyJamMember {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub image_url: Option<String>,
    pub is_owner: bool,
}

/// Active Spotify Jam (`social-connect`) listening session state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyJamSession {
    pub session_id: String,
    pub join_token: String,
    pub share_url: String,
    pub session_uri: Option<String>,
    pub owner_id: String,
    pub host_device_id: Option<String>,
    pub is_owner: bool,
    pub queue_only_mode: bool,
    pub members: Vec<SpotifyJamMember>,
}

fn first_non_empty_str(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn first_bool(obj: &Value, keys: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(b) = obj.get(*key).and_then(Value::as_bool) {
            return Some(b);
        }
    }
    None
}

fn parse_queue_only_flag(obj: &Value) -> Option<bool> {
    for key in [
        "queue_only_mode",
        "queueOnlyMode",
        "is_queue_only_mode",
        "isQueueOnlyMode",
    ] {
        if let Some(v) = obj.get(key) {
            if let Some(b) = v.as_bool() {
                return Some(b);
            }
            if let Some(s) = v.as_str() {
                let low = s.trim().to_ascii_lowercase();
                if matches!(low.as_str(), "enabled" | "true" | "on" | "queue_only") {
                    return Some(true);
                }
                if matches!(
                    low.as_str(),
                    "disabled" | "false" | "off" | "full" | "listen_and_control"
                ) {
                    return Some(false);
                }
            }
        }
    }
    first_bool(
        obj,
        &[
            "participant_controls_disabled",
            "participantControlsDisabled",
        ],
    )
}

fn is_valid_jam_token(tok: &str) -> bool {
    let len = tok.len();
    (6..=128).contains(&len)
        && tok
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn clean_token_segment(raw: &str) -> Option<String> {
    let seg = raw
        .split(['?', '#', '/', '&', '"', '\'', '<', '>', ')', ']', ',', ';'])
        .next()
        .unwrap_or("")
        .trim();
    if is_valid_jam_token(seg) {
        Some(seg.to_string())
    } else {
        None
    }
}

fn simple_percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) | b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_token_from_single_str(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c| matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\''));
    if trimmed.is_empty() {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();

    // 1. spotify:socialsession:<token>
    if let Some(pos) = lower.find("spotify:socialsession:") {
        let rest = &trimmed[pos + "spotify:socialsession:".len()..];
        if let Some(tok) = clean_token_segment(rest) {
            return Some(tok);
        }
    }

    // 2. https://open.spotify.com/[intl-xx/]socialsession/<token>
    if let Some(pos) = lower.find("socialsession/") {
        let rest = &trimmed[pos + "socialsession/".len()..];
        if let Some(tok) = clean_token_segment(rest) {
            return Some(tok);
        }
    }

    // 3. hm://social-connect/.../<token> (e.g. hm://social-connect/v2/sessions/join/<token>)
    if lower.starts_with("hm://social-connect/") || lower.contains("hm://social-connect/") {
        let start = lower.find("hm://social-connect/").unwrap_or(0);
        let sub = &trimmed[start..];
        let without_query = sub.split(['?', '#']).next().unwrap_or(sub).trim_end_matches('/');
        if let Some(last_seg) = without_query.rsplit('/').next() {
            let low_seg = last_seg.to_ascii_lowercase();
            if !matches!(
                low_seg.as_str(),
                "social-connect" | "sessions" | "join" | "current" | "v2" | "v3"
            ) {
                if let Some(tok) = clean_token_segment(last_seg) {
                    return Some(tok);
                }
            }
        }
    }

    // 4. Query parameters (e.g. join_token=..., token=..., or percent-encoded uri=spotify%3Asocialsession%3A...)
    if let Some(q_idx) = trimmed.find('?') {
        let query = &trimmed[q_idx + 1..];
        let query = query.split('#').next().unwrap_or(query);
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let kl = k.trim().to_ascii_lowercase();
                if matches!(kl.as_str(), "join_token" | "join_session_token" | "token") {
                    if let Some(tok) = clean_token_segment(v) {
                        return Some(tok);
                    }
                } else if matches!(kl.as_str(), "uri" | "url" | "link" | "deep_link" | "redirect") {
                    let decoded = simple_percent_decode(v);
                    if decoded != trimmed {
                        if let Some(tok) = extract_token_from_single_str(&decoded) {
                            return Some(tok);
                        }
                    }
                }
            }
        }
    }

    // 5. Reject any other URL or URI (including short links like https://spotify.link/... and non-Jam URIs)
    if lower.contains("://")
        || lower.starts_with("spotify:")
        || lower.contains("spotify.link")
        || lower.contains("spoti.fi")
        || lower.contains("open.spotify.com")
    {
        return None;
    }

    // 6. Bare token (strictly alphanumeric / '_' / '-', 6..=128 chars)
    if is_valid_jam_token(trimmed) {
        return Some(trimmed.to_string());
    }

    None
}

/// Extracts a Spotify Jam join token from:
/// - `https://open.spotify.com/socialsession/<token>` (including `/intl-xx/` and query params)
/// - `spotify:socialsession:<token>`
/// - `hm://social-connect/.../<token>`
/// - a bare join token
/// - or a share message containing one of the above.
///
/// Returns `None` for short redirect links (`https://spotify.link/...`), which must be
/// resolved via [`resolve_jam_invite_token`].
pub fn parse_jam_invite_token(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Scan whitespace-delimited words for explicit Jam URLs/URIs first so pasted chat messages work.
    if trimmed.contains(char::is_whitespace) {
        for word in trimmed.split_whitespace() {
            let low = word.to_ascii_lowercase();
            if low.contains("socialsession") || low.contains("hm://social-connect/") {
                if let Some(tok) = extract_token_from_single_str(word) {
                    return Some(tok);
                }
            }
        }
        return None;
    }

    extract_token_from_single_str(trimmed)
}

fn extract_short_jam_url(input: &str) -> Option<String> {
    for word in input.split_whitespace() {
        let cleaned = word
            .trim()
            .trim_matches(|c| matches!(c, '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | '.' | ',' | ';'));
        let low = cleaned.to_ascii_lowercase();
        let normalized = if low.starts_with("https://spotify.link/")
            || low.starts_with("http://spotify.link/")
            || low.starts_with("https://spoti.fi/")
            || low.starts_with("http://spoti.fi/")
            || low.starts_with("https://spotify.app.link/")
        {
            Some(cleaned.to_string())
        } else if low.starts_with("spotify.link/") || low.starts_with("spoti.fi/") {
            Some(format!("https://{cleaned}"))
        } else {
            None
        };
        if let Some(url) = normalized {
            return Some(url);
        }
    }
    None
}

/// Returns `true` if `input` contains a Spotify short link (`spotify.link` / `spoti.fi`)
/// that needs HTTP redirect resolution to reveal the underlying Jam token.
pub fn is_short_jam_url(input: &str) -> bool {
    extract_short_jam_url(input).is_some()
}

/// Formats a clickable shareable Jam URL (`https://open.spotify.com/socialsession/<token>`).
/// Always upgrades `hm://`, `spotify:`, empty, or missing raw URLs into a standard HTTPS link.
pub fn format_shareable_jam_url(token: &str, raw_url: Option<&str>) -> String {
    if let Some(raw) = raw_url.map(str::trim).filter(|s| !s.is_empty()) {
        let low = raw.to_ascii_lowercase();
        if (low.starts_with("https://") || low.starts_with("http://")) && !low.starts_with("hm://")
        {
            return raw.to_string();
        }
    }
    let clean_tok = token.trim();
    if !clean_tok.is_empty() {
        format!("https://open.spotify.com/socialsession/{clean_tok}")
    } else {
        String::new()
    }
}

/// Resolves a Jam invite string (direct URL, `spotify:socialsession:`, `hm://social-connect/...`,
/// bare token, or `https://spotify.link/...` short redirect URL) into a raw Jam `join_token`.
pub async fn resolve_jam_invite_token(input: &str) -> Result<String, String> {
    if let Some(tok) = parse_jam_invite_token(input) {
        return Ok(tok);
    }

    let Some(short_url) = extract_short_jam_url(input) else {
        return Err("Invalid Spotify Jam link or invite code.".to_string());
    };

    resolve_jam_redirect_url(&short_url).await
}

/// Follows up to 5 HTTP redirects (without auto-redirect) from `url`, inspecting each
/// `Location` header (and any final 200 HTML body) to extract a Spotify Jam join token.
pub async fn resolve_jam_redirect_url(url: &str) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|e| format!("Failed to create HTTP client for Jam link: {e}"))?;

    let mut current_url = url.trim().to_string();
    for _hop in 0..5 {
        let resp = client
            .get(&current_url)
            .header(
                USER_AGENT,
                HeaderValue::from_static("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"),
            )
            .send()
            .await
            .map_err(|e| format!("Failed to resolve Jam short link: {e}"))?;

        let status = resp.status();
        if status.is_redirection() {
            let Some(loc_raw) = resp
                .headers()
                .get(LOCATION)
                .and_then(|h| h.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                break;
            };

            if let Some(tok) = parse_jam_invite_token(loc_raw) {
                return Ok(tok);
            }

            let next_url = if loc_raw.starts_with("https://") || loc_raw.starts_with("http://") {
                loc_raw.to_string()
            } else if loc_raw.starts_with('/') {
                if let Some(scheme_end) = current_url.find("://") {
                    let after_scheme = &current_url[scheme_end + 3..];
                    let host = after_scheme.split('/').next().unwrap_or("");
                    format!("{}{}{}", &current_url[..scheme_end + 3], host, loc_raw)
                } else {
                    break;
                }
            } else {
                break;
            };
            current_url = next_url;
            continue;
        }

        if status.is_success() {
            if let Ok(body) = resp.text().await {
                let mut end = body.len().min(131_072);
                while end > 0 && !body.is_char_boundary(end) {
                    end -= 1;
                }
                let capped = &body[..end];
                for marker in [
                    "https://open.spotify.com/socialsession/",
                    "spotify:socialsession:",
                    "hm://social-connect/",
                ] {
                    if let Some(idx) = capped.find(marker) {
                        let tail = &capped[idx..];
                        let candidate = tail
                            .split(|c: char| {
                                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')')
                            })
                            .next()
                            .unwrap_or("");
                        if let Some(tok) = parse_jam_invite_token(candidate) {
                            return Ok(tok);
                        }
                    }
                }
            }
        }
        break;
    }

    Err("Could not extract Spotify Jam token from short link.".to_string())
}

/// Parses a `social-connect/v2` or `social-connect/v3` JSON payload into a [`SpotifyJamSession`].
/// Supports both top-level session objects and `{ "session": { ... } }` envelopes.
pub fn parse_jam_session_json(
    val: &Value,
    current_username: Option<&str>,
) -> Option<SpotifyJamSession> {
    let obj = val
        .get("session")
        .filter(|v| v.is_object())
        .unwrap_or(val);
    if !obj.is_object() {
        return None;
    }

    let session_id = first_non_empty_str(obj, &["session_id", "sessionId", "id"]).unwrap_or_default();
    let raw_share_url = first_non_empty_str(
        obj,
        &["join_session_url", "joinSessionUrl", "share_url", "shareUrl"],
    );
    let session_uri = first_non_empty_str(
        obj,
        &[
            "join_session_uri",
            "joinSessionUri",
            "session_uri",
            "sessionUri",
        ],
    );
    let mut join_token = first_non_empty_str(
        obj,
        &[
            "join_session_token",
            "joinSessionToken",
            "join_token",
            "joinToken",
        ],
    )
    .unwrap_or_default();

    if join_token.is_empty() {
        join_token = raw_share_url
            .as_deref()
            .and_then(parse_jam_invite_token)
            .or_else(|| session_uri.as_deref().and_then(parse_jam_invite_token))
            .unwrap_or_default();
    }

    if session_id.is_empty() && join_token.is_empty() {
        return None;
    }

    let owner_id = first_non_empty_str(
        obj,
        &[
            "session_owner_id",
            "sessionOwnerId",
            "owner_id",
            "ownerId",
            "host_id",
            "hostId",
        ],
    )
    .unwrap_or_default();

    let host_device_id = first_non_empty_str(
        obj,
        &[
            "host_active_device_id",
            "hostActiveDeviceId",
            "host_device_id",
            "hostDeviceId",
        ],
    );

    let mut members: Vec<SpotifyJamMember> = Vec::new();
    let mut seen_members: HashSet<String> = HashSet::new();
    let members_arr = [
        "session_members",
        "sessionMembers",
        "members",
        "participants",
    ]
    .iter()
    .find_map(|k| obj.get(*k).and_then(Value::as_array));

    if let Some(arr) = members_arr {
        for item in arr {
            if !item.is_object() {
                continue;
            }
            let id = first_non_empty_str(item, &["id", "user_id", "userId", "username"])
                .unwrap_or_default();
            let username = first_non_empty_str(item, &["username", "id", "user_id", "userId"])
                .unwrap_or_else(|| id.clone());
            if id.is_empty() && username.is_empty() {
                continue;
            }
            let dedup_key = if !id.is_empty() {
                id.to_ascii_lowercase()
            } else {
                username.to_ascii_lowercase()
            };
            if !seen_members.insert(dedup_key) {
                continue;
            }
            let display_name = first_non_empty_str(item, &["display_name", "displayName", "name"])
                .unwrap_or_else(|| {
                    if !username.is_empty() {
                        username.clone()
                    } else {
                        id.clone()
                    }
                });
            let image_url = first_non_empty_str(
                item,
                &[
                    "image_url",
                    "imageUrl",
                    "large_image_url",
                    "largeImageUrl",
                ],
            );
            let member_is_owner = first_bool(
                item,
                &[
                    "is_owner",
                    "isOwner",
                    "is_session_owner",
                    "isSessionOwner",
                    "is_host",
                    "isHost",
                ],
            )
            .unwrap_or_else(|| {
                !owner_id.is_empty()
                    && (id.eq_ignore_ascii_case(&owner_id)
                        || username.eq_ignore_ascii_case(&owner_id))
            });
            members.push(SpotifyJamMember {
                id,
                username,
                display_name,
                image_url,
                is_owner: member_is_owner,
            });
        }
    }

    members.sort_by(|a, b| {
        b.is_owner
            .cmp(&a.is_owner)
            .then_with(|| {
                a.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.display_name.to_ascii_lowercase())
            })
    });
    members.shrink_to_fit();

    let current_user_trimmed = current_username.map(str::trim).filter(|s| !s.is_empty());
    let is_owner = first_bool(
        obj,
        &[
            "is_session_owner",
            "isSessionOwner",
            "is_owner",
            "isOwner",
        ],
    )
    .unwrap_or_else(|| {
        if let Some(cur) = current_user_trimmed {
            (!owner_id.is_empty() && owner_id.eq_ignore_ascii_case(cur))
                || members.iter().any(|m| {
                    m.is_owner
                        && (m.username.eq_ignore_ascii_case(cur)
                            || m.id.eq_ignore_ascii_case(cur))
                })
        } else {
            false
        }
    });

    let queue_only_mode = parse_queue_only_flag(obj).unwrap_or_else(|| {
        if !is_owner {
            first_bool(obj, &["is_controlling", "isControlling"]) == Some(false)
        } else {
            false
        }
    });

    let share_url = format_shareable_jam_url(&join_token, raw_share_url.as_deref());

    Some(SpotifyJamSession {
        session_id,
        join_token,
        share_url,
        session_uri,
        owner_id,
        host_device_id,
        is_owner,
        queue_only_mode,
        members,
    })
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers
}

fn is_not_found_error(err: &librespot_core::Error) -> bool {
    if err.kind == ErrorKind::NotFound {
        return true;
    }
    let msg = err.to_string();
    msg.contains("404") || msg.contains("Not Found")
}

fn generate_uuid_v4() -> String {
    static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
        let mixed = nanos ^ (seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        bytes = mixed.to_be_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Fetches the current active Spotify Jam session via `GET /social-connect/v2/sessions/current`.
/// Returns `Ok(None)` when no Jam session is active (HTTP 404 or empty response).
pub async fn fetch_current_jam(
    session: &Session,
    local_device_id: Option<&str>,
) -> Result<Option<SpotifyJamSession>, String> {
    let ep = match local_device_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dev) => format!(
            "/social-connect/v2/sessions/current?local_device_id={}",
            percent_encode(dev)
        ),
        None => "/social-connect/v2/sessions/current".to_string(),
    };

    match session
        .spclient()
        .request_as_json(&Method::GET, &ep, None, None)
        .await
    {
        Ok(bytes) => {
            if bytes.is_empty() {
                return Ok(None);
            }
            let val: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Jam session JSON parse failed: {e}"))?;
            let user = session.username();
            Ok(parse_jam_session_json(&val, Some(&user)))
        }
        Err(e) if is_not_found_error(&e) => Ok(None),
        Err(e) => Err(format!("Failed to fetch Jam session: {e}")),
    }
}

/// Starts (or retrieves) a Spotify Jam session via
/// `GET /social-connect/v2/sessions/current_or_new?activate=true&local_device_id={dev}&type=REMOTE`.
pub async fn start_jam(
    session: &Session,
    local_device_id: &str,
) -> Result<SpotifyJamSession, String> {
    let dev = local_device_id.trim();
    let ep = if dev.is_empty() {
        "/social-connect/v2/sessions/current_or_new?activate=true&type=REMOTE".to_string()
    } else {
        format!(
            "/social-connect/v2/sessions/current_or_new?activate=true&local_device_id={}&type=REMOTE",
            percent_encode(dev)
        )
    };

    let bytes = session
        .spclient()
        .request_as_json(&Method::GET, &ep, None, None)
        .await
        .map_err(|e| format!("Failed to start Spotify Jam: {e}"))?;

    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Start Jam JSON parse failed: {e}"))?;
    let user = session.username();
    parse_jam_session_json(&val, Some(&user))
        .ok_or_else(|| "Spotify returned an empty Jam session.".to_string())
}

/// Joins an existing Spotify Jam by link, URI, short URL, or invite token using
/// `POST /social-connect/v3/sessions/join` with fallback to `POST /social-connect/v2/sessions/join/{token}`.
pub async fn join_jam(
    session: &Session,
    raw_input: &str,
    local_device_id: &str,
) -> Result<SpotifyJamSession, String> {
    let token = resolve_jam_invite_token(raw_input).await?;
    let dev = local_device_id.trim();
    let attempt_id = generate_uuid_v4();

    let mut payload = serde_json::json!({
        "join_token": token,
        "join_type": "deeplinking",
        "playback_control": "LISTEN_AND_CONTROL",
        "join_attempt_id": attempt_id,
        "permission_mode": "FULL"
    });
    if !dev.is_empty() {
        payload["local_device_id"] = Value::String(dev.to_string());
    }
    let body = payload.to_string();

    let v3_res = session
        .spclient()
        .request_as_json(
            &Method::POST,
            "/social-connect/v3/sessions/join",
            Some(json_headers()),
            Some(&body),
        )
        .await;

    let bytes = match v3_res {
        Ok(b) => b,
        Err(v3_err) => {
            let v2_ep = if dev.is_empty() {
                format!("/social-connect/v2/sessions/join/{}", percent_encode(&token))
            } else {
                format!(
                    "/social-connect/v2/sessions/join/{}?local_device_id={}",
                    percent_encode(&token),
                    percent_encode(dev)
                )
            };
            session
                .spclient()
                .request_as_json(&Method::POST, &v2_ep, Some(json_headers()), Some("{}"))
                .await
                .map_err(|v2_err| format!("Failed to join Jam: {v2_err} (v3: {v3_err})"))?
        }
    };

    let user = session.username();
    if !bytes.is_empty() {
        if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(parsed) = parse_jam_session_json(&val, Some(&user)) {
                return Ok(parsed);
            }
        }
    }

    fetch_current_jam(session, if dev.is_empty() { None } else { Some(dev) })
        .await?
        .ok_or_else(|| "Joined Jam, but no active session was returned.".to_string())
}

/// Toggles whether guests can control playback (`allow_control = true` sets `queue_only_mode/disabled`;
/// `allow_control = false` sets `queue_only_mode/enabled`).
pub async fn set_jam_guest_control(
    session: &Session,
    allow_control: bool,
) -> Result<Option<SpotifyJamSession>, String> {
    let mode = if allow_control { "disabled" } else { "enabled" };
    let ep = format!("/social-connect/v2/sessions/current/queue_only_mode/{mode}");

    let bytes = session
        .spclient()
        .request_as_json(&Method::PUT, &ep, Some(json_headers()), Some("{}"))
        .await
        .map_err(|e| format!("Failed to update Jam guest control: {e}"))?;

    if bytes.is_empty() {
        return Ok(None);
    }

    let user = session.username();
    if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
        if let Some(mut parsed) = parse_jam_session_json(&val, Some(&user)) {
            parsed.queue_only_mode = !allow_control;
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

/// Kicks a guest listener from the active Jam session (host only).
/// Uses `POST /social-connect/v3/sessions/{id}/member/{member_id}/kick` with v2 fallback on 404.
pub async fn kick_jam_member(
    session: &Session,
    session_id: &str,
    member_id: &str,
) -> Result<(), String> {
    let sid = session_id.trim();
    let mid = member_id.trim();
    if sid.is_empty() || mid.is_empty() {
        return Err("Missing Jam session ID or member ID.".to_string());
    }

    let v3_ep = format!(
        "/social-connect/v3/sessions/{}/member/{}/kick",
        percent_encode(sid),
        percent_encode(mid)
    );
    match session
        .spclient()
        .request_as_json(&Method::POST, &v3_ep, Some(json_headers()), Some("{}"))
        .await
    {
        Ok(_) => Ok(()),
        Err(e) if is_not_found_error(&e) => {
            let v2_ep = format!(
                "/social-connect/v2/sessions/{}/member/{}/kick",
                percent_encode(sid),
                percent_encode(mid)
            );
            session
                .spclient()
                .request_as_json(&Method::POST, &v2_ep, Some(json_headers()), Some("{}"))
                .await
                .map(|_| ())
                .map_err(|e2| format!("Failed to remove Jam listener: {e2}"))
        }
        Err(e) => Err(format!("Failed to remove Jam listener: {e}")),
    }
}

/// Leaves the current Spotify Jam session as a participant.
/// Uses `POST /social-connect/v3/sessions/{id}/leave` with v2 `/leave?reason=user_left` fallback on 404.
pub async fn leave_jam(session: &Session, session_id: &str) -> Result<(), String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return Err("Missing Jam session ID.".to_string());
    }

    let v3_ep = format!("/social-connect/v3/sessions/{}/leave", percent_encode(sid));
    match session
        .spclient()
        .request_as_json(&Method::POST, &v3_ep, Some(json_headers()), Some("{}"))
        .await
    {
        Ok(_) => Ok(()),
        Err(e) if is_not_found_error(&e) => {
            let v2_ep = format!(
                "/social-connect/v2/sessions/{}/leave?reason=user_left",
                percent_encode(sid)
            );
            session
                .spclient()
                .request_as_json(&Method::POST, &v2_ep, Some(json_headers()), Some("{}"))
                .await
                .map(|_| ())
                .map_err(|e2| format!("Failed to leave Jam: {e2}"))
        }
        Err(e) => Err(format!("Failed to leave Jam: {e}")),
    }
}

/// Ends the active Spotify Jam session as host.
/// Uses `DELETE /social-connect/v3/sessions/{id}` with v2 fallback on 404.
pub async fn end_jam(session: &Session, session_id: &str) -> Result<(), String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return Err("Missing Jam session ID.".to_string());
    }

    let v3_ep = format!("/social-connect/v3/sessions/{}", percent_encode(sid));
    match session
        .spclient()
        .request_as_json(&Method::DELETE, &v3_ep, None, None)
        .await
    {
        Ok(_) => Ok(()),
        Err(e) if is_not_found_error(&e) => {
            let v2_ep = format!("/social-connect/v2/sessions/{}", percent_encode(sid));
            session
                .spclient()
                .request_as_json(&Method::DELETE, &v2_ep, None, None)
                .await
                .map(|_| ())
                .map_err(|e2| format!("Failed to end Jam: {e2}"))
        }
        Err(e) => Err(format!("Failed to end Jam: {e}")),
    }
}
