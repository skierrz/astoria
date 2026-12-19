//! Resilient Spotify Web API models, safe JSON deserializers, and bounded 429/5xx retry helpers.

use std::collections::HashSet;

use astoria_providers::{ProviderId, Track, TrackSource};
use librespot_core::session::Session;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use serde::Deserialize;

use crate::SpotifyPlaylistSummary;

/// Represents an available Spotify Connect playback target (Astoria itself, desktop app, receiver,
/// smart speaker, or phone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyDevice {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub is_active: bool,
    pub volume_percent: Option<u32>,
    pub audio_output_name: Option<String>,
    pub is_social_connect: bool,
    pub brand: Option<String>,
    pub model: Option<String>,
}

// ---------- Defensive Spotify Web API JSON models ----------

#[derive(Deserialize, Default)]
struct ApiPlaylistsPage {
    #[serde(default)]
    items: Vec<Option<ApiPlaylistItem>>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize, Default)]
struct ApiPlaylistItem {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    owner: Option<ApiOwner>,
    #[serde(default)]
    tracks: Option<ApiTracksMeta>,
    #[serde(default)]
    collaborative: Option<bool>,
}

#[derive(Deserialize, Default)]
struct ApiOwner {
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize, Default)]
struct ApiTracksMeta {
    #[serde(default)]
    total: Option<u32>,
}

#[derive(Deserialize, Default)]
struct ApiTrackWrapperPage {
    #[serde(default)]
    items: Vec<Option<ApiTrackWrapper>>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize, Default)]
struct ApiTrackWrapper {
    #[serde(default)]
    track: Option<ApiTrackItem>,
    #[serde(default)]
    is_local: Option<bool>,
}

#[derive(Deserialize, Default)]
struct ApiSearchResp {
    #[serde(default)]
    tracks: Option<ApiTracksList>,
}

#[derive(Deserialize, Default)]
struct ApiTracksList {
    #[serde(default)]
    items: Vec<Option<ApiTrackItem>>,
}

#[derive(Deserialize, Default)]
struct ApiTrackItem {
    #[serde(default)]
    uri: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    is_local: Option<bool>,
    #[serde(default, rename = "type")]
    item_type: Option<String>,
    #[serde(default)]
    artists: Option<Vec<Option<ApiNamed>>>,
    #[serde(default)]
    album: Option<ApiNamed>,
    #[serde(default)]
    show: Option<ApiNamed>,
}

#[derive(Deserialize, Default)]
struct ApiNamed {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct ApiDevicesResp {
    #[serde(default)]
    devices: Vec<Option<ApiDeviceItem>>,
}

#[derive(Deserialize, Default)]
struct ApiDeviceItem {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "type")]
    device_type: Option<String>,
    #[serde(default)]
    is_active: Option<bool>,
    #[serde(default)]
    volume_percent: Option<u32>,
}

fn api_item_to_track(item: ApiTrackItem, wrapper_is_local: bool) -> Option<Track> {
    if wrapper_is_local || item.is_local.unwrap_or(false) {
        return None;
    }

    let uri = item.uri?.trim().to_string();
    if uri.is_empty() || uri.starts_with("spotify:local:") {
        return None;
    }

    let title = item
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".to_string());

    let is_episode = item.item_type.as_deref() == Some("episode")
        || uri.starts_with("spotify:episode:");

    let artist = if let Some(artists) = item.artists {
        let joined = artists
            .into_iter()
            .flatten()
            .filter_map(|a| a.name)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            joined
        } else if is_episode {
            item.show
                .and_then(|s| s.name)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Podcast".to_string())
        } else {
            String::new()
        }
    } else if is_episode {
        item.show
            .and_then(|s| s.name)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Podcast".to_string())
    } else {
        String::new()
    };

    let album = item
        .album
        .and_then(|a| a.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if is_episode {
                "Podcast".to_string()
            } else {
                String::new()
            }
        });

    let duration_secs = item.duration_ms.map(|ms| (ms / 1000) as u32);

    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album,
        duration_secs,
        provider: ProviderId::Spotify,
        source: TrackSource::RemoteUri {
            provider: ProviderId::Spotify,
            uri,
        },
    })
}

/// Parses a `/v1/me/playlists` JSON page, safely skipping null or incomplete entries.
/// Returns `(playlists, next_page_url)`.
pub fn parse_playlists_json(
    raw: &str,
) -> Result<(Vec<SpotifyPlaylistSummary>, Option<String>), String> {
    let page: ApiPlaylistsPage =
        serde_json::from_str(raw).map_err(|e| format!("playlists JSON parse failed: {e}"))?;
    let list = page
        .items
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = p.id?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let name = p
                .name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Untitled Playlist".to_string());
            let owner = p
                .owner
                .and_then(|o| o.display_name)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Spotify".to_string());
            let track_count = p.tracks.and_then(|t| t.total).unwrap_or(0);
            let collaborative = p.collaborative.unwrap_or(false);
            Some(SpotifyPlaylistSummary {
                id,
                name,
                owner,
                track_count,
                collaborative,
                can_edit: collaborative,
            })
        })
        .collect();
    let next = page.next.filter(|u| !u.trim().is_empty());
    Ok((list, next))
}

/// Parses a playlist tracks, liked songs, or recently-played wrapper page JSON.
/// Safely skips null rows, null tracks, and unplayable `is_local` entries, and handles podcast
/// episodes or empty/null album objects without panicking.
pub fn parse_track_wrapper_page_json(raw: &str) -> Result<(Vec<Track>, Option<String>), String> {
    let page: ApiTrackWrapperPage =
        serde_json::from_str(raw).map_err(|e| format!("tracks JSON parse failed: {e}"))?;
    let tracks = page
        .items
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let local_flag = w.is_local.unwrap_or(false);
            let item = w.track?;
            api_item_to_track(item, local_flag)
        })
        .collect();
    let next = page.next.filter(|u| !u.trim().is_empty());
    Ok((tracks, next))
}

/// Parses a `/v1/search?type=track` JSON response, skipping null or local items safely.
pub fn parse_search_tracks_json(raw: &str) -> Result<Vec<Track>, String> {
    let resp: ApiSearchResp =
        serde_json::from_str(raw).map_err(|e| format!("search JSON parse failed: {e}"))?;
    let tracks = resp
        .tracks
        .map(|t| {
            t.items
                .into_iter()
                .flatten()
                .filter_map(|it| api_item_to_track(it, false))
                .collect()
        })
        .unwrap_or_default();
    Ok(tracks)
}

/// Parses `/v1/me/player/devices` JSON into clean `SpotifyDevice` descriptors.
pub fn parse_devices_json(raw: &str) -> Result<Vec<SpotifyDevice>, String> {
    let resp: ApiDevicesResp =
        serde_json::from_str(raw).map_err(|e| format!("devices JSON parse failed: {e}"))?;
    let devices = resp
        .devices
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let id = d.id?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let name = d
                .name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Spotify Device".to_string());
            let device_type = d
                .device_type
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Unknown".to_string());
            Some(SpotifyDevice {
                id,
                name,
                device_type,
                is_active: d.is_active.unwrap_or(false),
                volume_percent: d.volume_percent.map(|v| v.min(100)),
                audio_output_name: None,
                is_social_connect: false,
                brand: None,
                model: None,
            })
        })
        .collect();
    Ok(devices)
}

/// Parses an HTTP `Retry-After` header value (in integer seconds), clamped to `1..=15` seconds
/// so transient rate-limit waits stay bounded.
pub fn parse_retry_after_secs(raw: &str) -> Option<u64> {
    let secs = raw.trim().parse::<u64>().ok()?;
    Some(secs.clamp(1, 15))
}

/// Extracts the personalized Spotify Radio playlist URI (`spotify:playlist:...`) from a
/// `get_radio_for_track` (`/inspiredby-mix/v2/seed_to_playlist/...`) JSON payload.
pub fn extract_radio_playlist_uri(raw: &[u8]) -> Option<String> {
    let val = serde_json::from_slice::<serde_json::Value>(raw).ok()?;
    for key in ["mediaItems", "playlists", "items"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(u) = item.get("uri").and_then(|u| u.as_str()) {
                    let trimmed = u.trim();
                    if trimmed.starts_with("spotify:playlist:") {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    if let Some(u) = val.get("uri").and_then(|u| u.as_str()) {
        let trimmed = u.trim();
        if trimmed.starts_with("spotify:playlist:") {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Extracts playable `spotify:track:` URIs and any pagination `next_page_url` from a
/// `spclient::get_next_page` JSON payload (supporting both single-page and multi-page wrappers).
pub fn extract_context_page_uris_and_next(raw: &[u8]) -> (Vec<String>, Option<String>) {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return (Vec::new(), None);
    };
    let mut uris = Vec::new();
    let mut next_url: Option<String> = None;

    let mut collect_page = |page: &serde_json::Value| {
        if let Some(tracks) = page.get("tracks").and_then(|v| v.as_array()) {
            for tr in tracks {
                if let Some(u) = tr.get("uri").and_then(|u| u.as_str()) {
                    let trimmed = u.trim();
                    if trimmed.starts_with("spotify:track:") {
                        uris.push(trimmed.to_string());
                    }
                }
            }
        }
        if next_url.is_none() {
            if let Some(nu) = page
                .get("next_page_url")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                next_url = Some(nu.to_string());
            }
        }
    };

    if let Some(pages) = val.get("pages").and_then(|v| v.as_array()) {
        for page in pages {
            collect_page(page);
        }
    } else {
        collect_page(&val);
    }

    (uris, next_url)
}

/// Extracts deduplicated playable Spotify track URIs from a `get_radio_for_track` JSON payload.
pub fn extract_radio_track_uris(raw: &[u8], exclude_uri: Option<&str>, limit: usize) -> Vec<String> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    if let Some(ex) = exclude_uri {
        seen.insert(ex.to_string());
    }
    let mut out = Vec::new();

    for key in ["tracks", "mediaItems"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(u) = item.get("uri").and_then(|u| u.as_str()) {
                    if u.starts_with("spotify:track:") && seen.insert(u.to_string()) {
                        out.push(u.to_string());
                        if out.len() >= limit {
                            return out;
                        }
                    }
                }
            }
        }
    }
    out
}

/// Extracts deduplicated, order-preserving Spotify URIs of a given entity `kind`
/// (for example `"playlist"`, `"track"`, `"album"`, `"artist"`) from raw protobuf or text
/// `spclient` payloads such as rootlist or recently-played responses.
pub fn extract_spotify_uris(raw: &[u8], kind: &str, limit: usize) -> Vec<String> {
    if kind.is_empty() || limit == 0 {
        return Vec::new();
    }
    let needle = format!("spotify:{kind}:");
    let text = String::from_utf8_lossy(raw);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel) = text[cursor..].find(&needle) {
        let start = cursor + rel;
        let id_start = start + needle.len();
        let id_len = text[id_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();

        if id_len >= 20 && id_len <= 24 {
            let uri = text[start..id_start + id_len].to_string();
            if seen.insert(uri.clone()) {
                out.push(uri);
                if out.len() >= limit {
                    break;
                }
            }
        }
        cursor = id_start + id_len.max(1);
    }

    out
}

#[derive(Deserialize, Default)]
struct SpClusterPlayerState {
    #[serde(default)]
    signals: Vec<String>,
}

#[derive(Deserialize, Default)]
struct SpClusterResp {
    #[serde(default)]
    active_device_id: Option<String>,
    #[serde(default, alias = "device")]
    devices: std::collections::HashMap<String, SpClusterDevice>,
    #[serde(default)]
    player_state: Option<SpClusterPlayerState>,
}

#[derive(Deserialize, Default)]
struct SpAudioOutputDeviceInfo {
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Deserialize, Default)]
struct SpClusterDeviceInfo {
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    device_type: Option<String>,
    #[serde(default)]
    volume: Option<u32>,
    #[serde(default)]
    can_play: Option<bool>,
    #[serde(default)]
    audio_output_device_info: Option<SpAudioOutputDeviceInfo>,
    #[serde(default)]
    is_social_connect: Option<bool>,
    #[serde(default)]
    brand: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Deserialize, Default)]
struct SpClusterDevice {
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    device_type: Option<String>,
    #[serde(default)]
    volume: Option<u32>,
    #[serde(default)]
    can_play: Option<bool>,
    #[serde(default)]
    audio_output_device_info: Option<SpAudioOutputDeviceInfo>,
    #[serde(default)]
    is_social_connect: Option<bool>,
    #[serde(default)]
    brand: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    device_info: Option<Box<SpClusterDeviceInfo>>,
}

fn clean_opt_str(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Maps a 0..=100 volume percentage onto Spotify Connect's 0..=65535 unsigned 16-bit scale.
pub fn volume_pct_to_connect_u16(vol_pct: u8) -> u16 {
    let clamped = vol_pct.min(100);
    if clamped == 0 {
        0
    } else if clamped == 100 {
        65535
    } else {
        ((clamped as f32 / 100.0) * 65535.0).round() as u16
    }
}

fn is_safe_connect_device_id(id: &str) -> bool {
    !id.is_empty()
        && !id
            .chars()
            .any(|c| c == '/' || c == '\\' || c == '?' || c == '#' || c.is_whitespace())
}

/// Computes an ordered, deduplicated list of `from` device IDs for Spotify Connect
/// transfer and volume requests, staying resilient when the local librespot device is not
/// registered in the cluster (e.g. when Official Soloist owns the Connect device).
pub fn connect_from_device_candidates(
    active_device_id: Option<&str>,
    target_device_id: &str,
    local_device_id: &str,
    local_registered: bool,
    cluster_devices: &[SpotifyDevice],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim();
        if is_safe_connect_device_id(trimmed) && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    };

    if let Some(aid) = active_device_id.map(str::trim).filter(|s| !s.is_empty()) {
        let aid_trustworthy = cluster_devices.is_empty()
            || cluster_devices.iter().any(|d| d.id == aid)
            || (local_registered && aid == local_device_id.trim());
        if aid_trustworthy {
            push_unique(aid);
        }
    }

    for dev in cluster_devices {
        if dev.is_active {
            push_unique(&dev.id);
        }
    }

    if local_registered {
        push_unique(local_device_id);
    }

    push_unique(target_device_id);

    for dev in cluster_devices {
        if dev.name.eq_ignore_ascii_case("Astoria") {
            push_unique(&dev.id);
        }
    }

    push_unique(local_device_id);
    out
}

/// Sends a Spotify Connect remote volume command (`PUT /connect-state/v1/connect/volume/from/{from}/to/{target}`)
/// using `0..=65535` scaling and resilient `from`-device fallback.
pub async fn set_remote_device_volume_on_session(
    session: &Session,
    from_candidates: &[String],
    target_device_id: &str,
    vol_pct: u8,
) -> Result<(), String> {
    let target = target_device_id.trim();
    if !is_safe_connect_device_id(target) {
        return Err("Invalid Connect device ID.".to_string());
    }

    let vol_raw = volume_pct_to_connect_u16(vol_pct);
    let body = serde_json::json!({ "volume": vol_raw }).to_string();

    let fallback_single;
    let candidates: &[String] = if from_candidates.is_empty() {
        fallback_single = [target.to_string()];
        &fallback_single
    } else {
        from_candidates
    };

    let mut last_err = String::new();
    for from_id in candidates {
        let from = from_id.trim();
        if !is_safe_connect_device_id(from) {
            continue;
        }
        let ep = format!("/connect-state/v1/connect/volume/from/{from}/to/{target}");
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        match session
            .spclient()
            .request_as_json(&Method::PUT, &ep, Some(headers), Some(&body))
            .await
        {
            Ok(_) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }

    Err(if last_err.is_empty() {
        "Connect volume update failed.".to_string()
    } else {
        format!("Connect volume update failed: {last_err}")
    })
}

/// Parses a native `spclient` `/connect-state/v1/cluster` JSON payload into
/// `(devices, active_device_id, player_state_signals)`.
pub fn parse_connect_cluster_with_signals(
    raw: &str,
) -> Result<(Vec<SpotifyDevice>, Option<String>, Vec<String>), String> {
    let cluster: SpClusterResp =
        serde_json::from_str(raw).map_err(|e| format!("cluster JSON parse failed: {e}"))?;
    let active_id = cluster
        .active_device_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let signals: Vec<String> = cluster
        .player_state
        .map(|ps| {
            ps.signals
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let mut devices: Vec<SpotifyDevice> = cluster
        .devices
        .into_iter()
        .filter_map(|(map_key, d)| {
            let info = d.device_info;
            let can_play = d
                .can_play
                .or_else(|| info.as_ref().and_then(|di| di.can_play));
            if can_play == Some(false) {
                return None;
            }
            let id = clean_opt_str(d.device_id)
                .or_else(|| clean_opt_str(info.as_ref().and_then(|di| di.device_id.clone())))
                .unwrap_or(map_key);
            if id.is_empty() {
                return None;
            }
            let name = clean_opt_str(d.name)
                .or_else(|| clean_opt_str(info.as_ref().and_then(|di| di.name.clone())))
                .unwrap_or_else(|| "Spotify Device".to_string());
            let device_type = clean_opt_str(d.device_type)
                .or_else(|| clean_opt_str(info.as_ref().and_then(|di| di.device_type.clone())))
                .unwrap_or_else(|| "Unknown".to_string());
            let volume_percent = d
                .volume
                .or_else(|| info.as_ref().and_then(|di| di.volume))
                .map(|v| ((v.min(65535) as f32 / 65535.0) * 100.0).round() as u32);
            let audio_output_name = clean_opt_str(
                info.as_ref()
                    .and_then(|di| di.audio_output_device_info.as_ref())
                    .and_then(|ao| ao.device_name.clone()),
            )
            .or_else(|| {
                clean_opt_str(
                    d.audio_output_device_info
                        .and_then(|ao| ao.device_name),
                )
            });
            let is_social_connect = d
                .is_social_connect
                .or_else(|| info.as_ref().and_then(|di| di.is_social_connect))
                .unwrap_or(false);
            let brand = clean_opt_str(d.brand)
                .or_else(|| clean_opt_str(info.as_ref().and_then(|di| di.brand.clone())));
            let model = clean_opt_str(d.model)
                .or_else(|| clean_opt_str(info.as_ref().and_then(|di| di.model.clone())));
            let is_active = active_id.as_deref() == Some(id.as_str());
            Some(SpotifyDevice {
                id,
                name,
                device_type,
                is_active,
                volume_percent,
                audio_output_name,
                is_social_connect,
                brand,
                model,
            })
        })
        .collect();

    devices.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    devices.shrink_to_fit();

    Ok((devices, active_id, signals))
}

/// Parses a native `spclient` `/connect-state/v1/cluster` JSON payload into
/// `(devices, active_device_id)`.
pub fn parse_connect_cluster_json(
    raw: &str,
) -> Result<(Vec<SpotifyDevice>, Option<String>), String> {
    let (devices, active_id, _signals) = parse_connect_cluster_with_signals(raw)?;
    Ok((devices, active_id))
}
