//! Pure-Rust InnerTube API client and JSON parsers for Regular YouTube (`WEB`)
//! and YouTube Music (`WEB_REMIX`), plus audio-only stream resolution across
//! `ANDROID_VR`, `IOS`, `TVHTML5_SIMPLY_EMBEDDED_PLAYER`, and `WEB` profiles.

use std::collections::HashSet;

use astoria_providers::{ProviderId, QualityTier, Track, TrackSource};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, ORIGIN, REFERER, USER_AGENT};
use serde_json::{json, Value};

use crate::format::{parse_adaptive_audio_formats, select_audio_format, AdaptiveAudioFormat};
use crate::url_parse::{is_mix_playlist_id, is_valid_video_id, video_uri};

const YT_BASE: &str = "https://www.youtube.com";
const YTM_BASE: &str = "https://music.youtube.com";
const YT_MUSIC_HUB_CHANNEL: &str = "UC-9-kyTW8ZkZNDHQJ6FgpwQ";

const WEB_CLIENT_VERSION: &str = "2.20260301.00.00";
const YTM_CLIENT_VERSION: &str = "1.20260301.01.00";
const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36";

/// Summary of a YouTube Mix (`RD...`), Regular YouTube playlist, or YouTube Music mix/playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubeMixSummary {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub seed_video_id: Option<String>,
    pub provider: ProviderId,
    pub is_mix: bool,
}

/// Resolved audio-only adaptive playback stream metadata and direct media URL.
#[derive(Debug, Clone)]
pub struct ResolvedAudioStream {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: f64,
    pub is_live: bool,
    pub profile_name: &'static str,
    pub user_agent: &'static str,
    pub selected: AdaptiveAudioFormat,
    pub all_formats: Vec<AdaptiveAudioFormat>,
}

/// Page of tracks from a Regular YouTube endless Mix (`/next`) or playlist (`/browse`).
#[derive(Debug, Clone)]
pub struct MixQueuePage {
    pub title: String,
    pub playlist_id: String,
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
}

/// Parsed Home / Mixes shelf containing Mix playlists and individual music tracks.
#[derive(Debug, Clone, Default)]
pub struct HomeFeedResult {
    pub mixes: Vec<YouTubeMixSummary>,
    pub tracks: Vec<Track>,
}

/// InnerTube `/youtubei/v1/player` client profiles tried in fallback order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerProfile {
    AndroidVr,
    Ios,
    TvEmbedded,
    Web,
}

impl PlayerProfile {
    pub const FALLBACK_ORDER: [PlayerProfile; 4] = [
        PlayerProfile::AndroidVr,
        PlayerProfile::Ios,
        PlayerProfile::TvEmbedded,
        PlayerProfile::Web,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PlayerProfile::AndroidVr => "ANDROID_VR",
            PlayerProfile::Ios => "IOS",
            PlayerProfile::TvEmbedded => "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
            PlayerProfile::Web => "WEB",
        }
    }

    pub fn user_agent(self) -> &'static str {
        match self {
            PlayerProfile::AndroidVr => {
                "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip"
            }
            PlayerProfile::Ios => {
                "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)"
            }
            PlayerProfile::TvEmbedded => "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version",
            PlayerProfile::Web => WEB_UA,
        }
    }

    pub fn client_context(self) -> Value {
        match self {
            PlayerProfile::AndroidVr => json!({
                "client": {
                    "clientName": "ANDROID_VR",
                    "clientVersion": "1.61.48",
                    "deviceMake": "Oculus",
                    "deviceModel": "Quest 3",
                    "osName": "Android",
                    "osVersion": "12L",
                    "androidSdkVersion": 32,
                    "hl": "en",
                    "gl": "US"
                }
            }),
            PlayerProfile::Ios => json!({
                "client": {
                    "clientName": "IOS",
                    "clientVersion": "20.10.4",
                    "deviceMake": "Apple",
                    "deviceModel": "iPhone16,2",
                    "osName": "iPhone",
                    "osVersion": "18.3.2.22D82",
                    "hl": "en",
                    "gl": "US"
                }
            }),
            PlayerProfile::TvEmbedded => json!({
                "client": {
                    "clientName": "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
                    "clientVersion": "2.0",
                    "hl": "en",
                    "gl": "US"
                },
                "thirdParty": {
                    "embedUrl": "https://www.youtube.com/"
                }
            }),
            PlayerProfile::Web => json!({
                "client": {
                    "clientName": "WEB",
                    "clientVersion": WEB_CLIENT_VERSION,
                    "hl": "en",
                    "gl": "US"
                }
            }),
        }
    }
}

fn web_context() -> Value {
    json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": WEB_CLIENT_VERSION,
            "hl": "en",
            "gl": "US"
        }
    })
}

fn ytm_context() -> Value {
    json!({
        "client": {
            "clientName": "WEB_REMIX",
            "clientVersion": YTM_CLIENT_VERSION,
            "hl": "en",
            "gl": "US"
        }
    })
}

async fn post_innertube(
    http: &reqwest::Client,
    base: &str,
    endpoint: &str,
    body: &Value,
    user_agent: &str,
    bearer_token: Option<&str>,
    is_ytm: bool,
) -> Result<Value, String> {
    let url = format!("{base}/youtubei/v1/{endpoint}?prettyPrint=false");
    let mut req = http
        .post(&url)
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, user_agent);

    if is_ytm {
        req = req
            .header(ORIGIN, YTM_BASE)
            .header(REFERER, format!("{YTM_BASE}/"))
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", YTM_CLIENT_VERSION);
    }

    if let Some(tok) = bearer_token {
        req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
    }

    let resp = req
        .json(body)
        .send()
        .await
        .map_err(|e| format!("InnerTube {endpoint} request failed: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(format!("InnerTube {endpoint} HTTP {status}"));
    }

    resp.json::<Value>()
        .await
        .map_err(|e| format!("InnerTube {endpoint} JSON parse failed: {e}"))
}

/// Parses a `/youtubei/v1/player` JSON payload into metadata and audio-only formats.
pub fn parse_player_response(
    video_id: &str,
    body: &Value,
    tier: QualityTier,
    profile: PlayerProfile,
) -> Result<ResolvedAudioStream, String> {
    let playability = body.get("playabilityStatus");
    let status = playability
        .and_then(|p| p.get("status"))
        .and_then(|s| s.as_str())
        .unwrap_or("UNKNOWN");

    if status != "OK" {
        let reason = playability
            .and_then(|p| p.get("reason"))
            .and_then(|r| r.as_str())
            .unwrap_or("video unavailable");
        return Err(format!("{} returned {status}: {reason}", profile.name()));
    }

    let streaming_data = body
        .get("streamingData")
        .ok_or_else(|| format!("{} response missing streamingData", profile.name()))?;

    let all_formats = parse_adaptive_audio_formats(streaming_data);
    let selected = select_audio_format(&all_formats, tier)
        .ok_or_else(|| format!("{} returned no direct audio-only streams", profile.name()))?;

    let details = body.get("videoDetails");
    let title = details
        .and_then(|d| d.get("title"))
        .and_then(|t| t.as_str())
        .unwrap_or("YouTube Audio")
        .to_string();
    let artist = details
        .and_then(|d| d.get("author"))
        .and_then(|a| a.as_str())
        .unwrap_or_default()
        .to_string();
    let is_live = details
        .and_then(|d| d.get("isLiveContent"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        && details
            .and_then(|d| d.get("lengthSeconds"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1)
            == 0;
    let duration_secs = details
        .and_then(|d| d.get("lengthSeconds"))
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&d| d > 0.0)
        .or_else(|| selected.duration_ms.map(|ms| ms as f64 / 1000.0))
        .unwrap_or(0.0);

    Ok(ResolvedAudioStream {
        video_id: video_id.to_string(),
        title,
        artist,
        duration_secs,
        is_live,
        profile_name: profile.name(),
        user_agent: profile.user_agent(),
        selected,
        all_formats,
    })
}

/// Resolves an audio-only adaptive stream for `video_id`, trying InnerTube player profiles
/// cleanly in fallback order (`ANDROID_VR` -> `IOS` -> `TVHTML5_SIMPLY_EMBEDDED_PLAYER` -> `WEB`).
///
/// When signed in (`bearer_token = Some`), authenticated requests are attempted first so
/// YouTube Premium accounts unlock 256 kbps AAC (`itag 141`) / 256 kbps Opus (`itag 774`),
/// falling back to anonymous profiles if a signed-in attempt fails.
pub async fn resolve_audio_stream(
    http: &reqwest::Client,
    video_id: &str,
    tier: QualityTier,
    bearer_token: Option<&str>,
) -> Result<ResolvedAudioStream, String> {
    let mut attempts: Vec<(PlayerProfile, Option<&str>)> = Vec::new();
    if let Some(tok) = bearer_token {
        attempts.push((PlayerProfile::AndroidVr, Some(tok)));
        attempts.push((PlayerProfile::Ios, Some(tok)));
        attempts.push((PlayerProfile::TvEmbedded, Some(tok)));
    }
    for profile in PlayerProfile::FALLBACK_ORDER {
        attempts.push((profile, None));
    }

    let mut errors = Vec::new();
    for (profile, tok) in attempts {
        let payload = json!({
            "videoId": video_id,
            "context": profile.client_context(),
            "contentCheckOk": true,
            "racyCheckOk": true,
        });

        let body = match post_innertube(
            http,
            YT_BASE,
            "player",
            &payload,
            profile.user_agent(),
            tok,
            false,
        )
        .await
        {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("{}: {e}", profile.name()));
                continue;
            }
        };

        let resolved = match parse_player_response(video_id, &body, tier, profile) {
            Ok(r) => r,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };

        // Quick 1-byte Range probe to ensure the CDN URL is not HTTP 403 before starting decode
        match probe_stream_url(http, &resolved.selected.url, resolved.user_agent).await {
            Ok(()) => return Ok(resolved),
            Err(e) => {
                errors.push(format!("{} probe failed: {e}", profile.name()));
            }
        }
    }

    let summary = errors
        .into_iter()
        .take(3)
        .collect::<Vec<_>>()
        .join("; ");
    Err(format!("Unable to resolve audio stream for {video_id}: {summary}"))
}

async fn probe_stream_url(
    http: &reqwest::Client,
    url: &str,
    user_agent: &str,
) -> Result<(), String> {
    let resp = http
        .get(url)
        .header(USER_AGENT, user_agent)
        .header("Range", "bytes=0-63")
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 206 {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

/// Fetches Regular YouTube Home Mixes (`FEwhat_to_watch`), falling back to the public
/// YouTube Music Hub channel (`UC-9-kyTW8ZkZNDHQJ6FgpwQ`) when signed out or empty.
pub async fn fetch_yt_home_mixes(
    http: &reqwest::Client,
    bearer_token: Option<&str>,
) -> Result<HomeFeedResult, String> {
    let payload = json!({
        "context": web_context(),
        "browseId": "FEwhat_to_watch"
    });

    let mut feed = match post_innertube(http, YT_BASE, "browse", &payload, WEB_UA, bearer_token, false).await {
        Ok(val) => parse_yt_home_feed(&val),
        Err(_) => HomeFeedResult::default(),
    };

    if feed.mixes.is_empty() {
        let hub_payload = json!({
            "context": web_context(),
            "browseId": YT_MUSIC_HUB_CHANNEL
        });
        if let Ok(val) =
            post_innertube(http, YT_BASE, "browse", &hub_payload, WEB_UA, bearer_token, false).await
        {
            let hub = parse_yt_home_feed(&val);
            let mut seen: HashSet<String> = feed.mixes.iter().map(|m| m.id.clone()).collect();
            for m in hub.mixes {
                if seen.insert(m.id.clone()) {
                    feed.mixes.push(m);
                }
            }
            if feed.tracks.is_empty() {
                feed.tracks = hub.tracks;
            }
        }
    }

    Ok(feed)
}

/// Fetches an endless algorithmic Mix (`RD...`, `RDMM`, `RD<videoId>`) or its next continuation page
/// via Regular YouTube `/youtubei/v1/next`.
pub async fn fetch_yt_mix_page(
    http: &reqwest::Client,
    playlist_id: &str,
    seed_video_id: Option<&str>,
    continuation: Option<&str>,
    bearer_token: Option<&str>,
) -> Result<MixQueuePage, String> {
    let payload = if let Some(token) = continuation {
        json!({
            "context": web_context(),
            "continuation": token
        })
    } else if let Some(vid) = seed_video_id {
        json!({
            "context": web_context(),
            "videoId": vid,
            "playlistId": playlist_id
        })
    } else {
        json!({
            "context": web_context(),
            "playlistId": playlist_id
        })
    };

    let val = post_innertube(http, YT_BASE, "next", &payload, WEB_UA, bearer_token, false).await?;
    Ok(parse_yt_next_mix(&val, playlist_id))
}

/// Fetches tracks from a Regular YouTube playlist (including `LL` Liked Videos, user playlists,
/// or public `RDCLAK5uy_...` / `PL...` lists).
pub async fn fetch_yt_playlist_tracks(
    http: &reqwest::Client,
    playlist_id: &str,
    bearer_token: Option<&str>,
) -> Result<MixQueuePage, String> {
    if is_mix_playlist_id(playlist_id) {
        let next_page = fetch_yt_mix_page(http, playlist_id, None, None, bearer_token).await;
        if let Ok(page) = next_page {
            if !page.tracks.is_empty() {
                return Ok(page);
            }
        }
    }

    let browse_id = if playlist_id.starts_with("VL") {
        playlist_id.to_string()
    } else {
        format!("VL{playlist_id}")
    };

    let payload = json!({
        "context": web_context(),
        "browseId": browse_id
    });
    if let Ok(val) = post_innertube(http, YT_BASE, "browse", &payload, WEB_UA, bearer_token, false).await {
        let page = parse_yt_playlist_browse(&val, playlist_id, ProviderId::YouTube);
        if !page.tracks.is_empty() {
            return Ok(page);
        }
    }

    // Fallback to WEB_REMIX browse (handles RDCLAK5uy_ music playlists cleanly)
    let ytm_payload = json!({
        "context": ytm_context(),
        "browseId": browse_id
    });
    let val = post_innertube(http, YTM_BASE, "browse", &ytm_payload, WEB_UA, bearer_token, true).await?;
    Ok(parse_yt_playlist_browse(&val, playlist_id, ProviderId::YouTubeMusic))
}

/// Fetches Regular YouTube user playlists (`FEplaylist_aggregation`, fallback `FElibrary`).
pub async fn fetch_yt_user_playlists(
    http: &reqwest::Client,
    bearer_token: &str,
) -> Result<Vec<YouTubeMixSummary>, String> {
    let mut playlists = vec![YouTubeMixSummary {
        id: "LL".to_string(),
        title: "Liked Videos".to_string(),
        subtitle: "YouTube".to_string(),
        seed_video_id: None,
        provider: ProviderId::YouTube,
        is_mix: false,
    }];

    let mut seen: HashSet<String> = HashSet::from(["LL".to_string()]);
    for browse_id in ["FEplaylist_aggregation", "FElibrary"] {
        let payload = json!({
            "context": web_context(),
            "browseId": browse_id
        });
        if let Ok(val) =
            post_innertube(http, YT_BASE, "browse", &payload, WEB_UA, Some(bearer_token), false).await
        {
            for pl in parse_yt_playlists_list(&val, ProviderId::YouTube) {
                if seen.insert(pl.id.clone()) {
                    playlists.push(pl);
                }
            }
            if playlists.len() > 1 {
                break;
            }
        }
    }

    Ok(playlists)
}

/// Searches Regular YouTube (`/youtubei/v1/search`, `WEB` profile).
pub async fn search_youtube(
    http: &reqwest::Client,
    query: &str,
    bearer_token: Option<&str>,
) -> Result<Vec<Track>, String> {
    let payload = json!({
        "context": web_context(),
        "query": query
    });
    let val = post_innertube(http, YT_BASE, "search", &payload, WEB_UA, bearer_token, false).await?;
    Ok(parse_yt_search_results(&val))
}

/// Searches YouTube Music songs (`/youtubei/v1/search`, `WEB_REMIX` profile).
pub async fn search_ytm(
    http: &reqwest::Client,
    query: &str,
    bearer_token: Option<&str>,
) -> Result<Vec<Track>, String> {
    let payload = json!({
        "context": ytm_context(),
        "query": query,
        "params": "EgWKAQIIAWoMEAMQBBAJEAoQBRAV"
    });
    let val = post_innertube(http, YTM_BASE, "search", &payload, WEB_UA, bearer_token, true).await?;
    Ok(parse_ytm_tracks(&val))
}

/// Fetches YouTube Music Home (`FEmusic_home`: Quick Picks + Supermix & Mix playlists).
pub async fn fetch_ytm_home(
    http: &reqwest::Client,
    bearer_token: Option<&str>,
) -> Result<HomeFeedResult, String> {
    let payload = json!({
        "context": ytm_context(),
        "browseId": "FEmusic_home"
    });
    let val = post_innertube(http, YTM_BASE, "browse", &payload, WEB_UA, bearer_token, true).await?;
    Ok(parse_ytm_home(&val))
}

/// Fetches YouTube Music Library playlists (`FEmusic_liked_playlists`) when signed in.
pub async fn fetch_ytm_library_playlists(
    http: &reqwest::Client,
    bearer_token: &str,
) -> Result<Vec<YouTubeMixSummary>, String> {
    let mut out = vec![YouTubeMixSummary {
        id: "LM".to_string(),
        title: "Liked Music".to_string(),
        subtitle: "YouTube Music".to_string(),
        seed_video_id: None,
        provider: ProviderId::YouTubeMusic,
        is_mix: false,
    }];
    let mut seen: HashSet<String> = HashSet::from(["LM".to_string()]);

    let payload = json!({
        "context": ytm_context(),
        "browseId": "FEmusic_liked_playlists"
    });
    if let Ok(val) =
        post_innertube(http, YTM_BASE, "browse", &payload, WEB_UA, Some(bearer_token), true).await
    {
        for item in parse_ytm_home(&val).mixes {
            if seen.insert(item.id.clone()) {
                out.push(item);
            }
        }
    }
    Ok(out)
}

/// Fetches the signed-in Google/YouTube account display name via `account/account_menu`.
pub async fn fetch_account_name(http: &reqwest::Client, bearer_token: &str) -> Option<String> {
    let payload = json!({
        "context": web_context(),
        "deviceTheme": "DEVICE_THEME_SUPPORTED"
    });
    let val = post_innertube(
        http,
        YT_BASE,
        "account/account_menu",
        &payload,
        WEB_UA,
        Some(bearer_token),
        false,
    )
    .await
    .ok()?;
    parse_account_name(&val)
}

// ---------- Pure JSON Parsers (unit-tested with fixture payloads) ----------

pub fn parse_account_name(val: &Value) -> Option<String> {
    let mut found = None;
    walk_objects(val, &mut |map| {
        if found.is_some() {
            return;
        }
        if let Some(hdr) = map.get("activeAccountHeaderRenderer") {
            let name = extract_text(hdr.get("accountName"));
            if !name.is_empty() {
                found = Some(name);
            }
        }
    });
    found
}

/// Parses Regular YouTube `FEwhat_to_watch` or Music Hub browse responses into Mixes and tracks.
pub fn parse_yt_home_feed(val: &Value) -> HomeFeedResult {
    let mut mixes = Vec::new();
    let mut seen_mixes = HashSet::new();
    let mut tracks = Vec::new();
    let mut seen_tracks = HashSet::new();

    walk_objects(val, &mut |map| {
        if let Some(lvm) = map.get("lockupViewModel") {
            if let Some(mix) = parse_lockup_as_mix(lvm, ProviderId::YouTube) {
                if seen_mixes.insert(mix.id.clone()) {
                    mixes.push(mix);
                }
            } else if let Some(track) = parse_lockup_as_track(lvm, ProviderId::YouTube) {
                if seen_tracks.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }

        for key in ["radioRenderer", "compactStationRenderer", "playlistRenderer", "gridPlaylistRenderer"] {
            if let Some(node) = map.get(key) {
                if let Some(mix) = parse_legacy_mix_or_playlist(node, ProviderId::YouTube) {
                    if seen_mixes.insert(mix.id.clone()) {
                        mixes.push(mix);
                    }
                }
            }
        }

        for key in ["videoRenderer", "compactVideoRenderer", "gridVideoRenderer"] {
            if let Some(node) = map.get(key) {
                if let Some(track) = parse_video_renderer(node, ProviderId::YouTube) {
                    if seen_tracks.insert(track.id.clone()) {
                        tracks.push(track);
                    }
                }
            }
        }
    });

    // Prioritize algorithmic RD... mixes at the front of the shelf
    mixes.sort_by_key(|m| !m.is_mix);

    HomeFeedResult { mixes, tracks }
}

/// Parses Regular YouTube playlists list (`FEplaylist_aggregation` / `FElibrary`).
pub fn parse_yt_playlists_list(val: &Value, provider: ProviderId) -> Vec<YouTubeMixSummary> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    walk_objects(val, &mut |map| {
        if let Some(lvm) = map.get("lockupViewModel") {
            if let Some(pl) = parse_lockup_as_mix(lvm, provider) {
                if seen.insert(pl.id.clone()) {
                    out.push(pl);
                }
            }
        }
        for key in ["playlistRenderer", "gridPlaylistRenderer", "radioRenderer"] {
            if let Some(node) = map.get(key) {
                if let Some(pl) = parse_legacy_mix_or_playlist(node, provider) {
                    if seen.insert(pl.id.clone()) {
                        out.push(pl);
                    }
                }
            }
        }
    });

    out
}

/// Parses Regular YouTube `/youtubei/v1/next` responses for endless `RD...` Mixes and continuations.
pub fn parse_yt_next_mix(val: &Value, fallback_playlist_id: &str) -> MixQueuePage {
    let mut title = String::new();
    let mut playlist_id = fallback_playlist_id.to_string();
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let mut continuation: Option<String> = None;

    walk_objects(val, &mut |map| {
        if let Some(ppr) = map.get("playlistPanelRenderer") {
            if title.is_empty() {
                let t = extract_text(ppr.get("title"));
                if !t.is_empty() {
                    title = t;
                }
            }
            if let Some(pid) = ppr.get("playlistId").and_then(|v| v.as_str()) {
                if !pid.is_empty() {
                    playlist_id = pid.to_string();
                }
            }
            if continuation.is_none() {
                continuation = extract_panel_continuation(ppr);
            }
        }

        if let Some(ppv) = map.get("playlistPanelVideoRenderer") {
            if let Some(track) = parse_playlist_panel_video(ppv) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }

        if continuation.is_none() {
            if let Some(cir) = map.get("continuationItemRenderer") {
                if let Some(tok) = cir
                    .pointer("/continuationEndpoint/continuationCommand/token")
                    .and_then(|v| v.as_str())
                {
                    if !tok.is_empty() {
                        continuation = Some(tok.to_string());
                    }
                }
            }
        }
    });

    if title.is_empty() {
        title = format!("Mix ({playlist_id})");
    }

    MixQueuePage {
        title,
        playlist_id,
        tracks,
        continuation,
    }
}

/// Parses Regular YouTube `/youtubei/v1/search` responses.
pub fn parse_yt_search_results(val: &Value) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();

    walk_objects(val, &mut |map| {
        if let Some(vr) = map.get("videoRenderer") {
            if let Some(track) = parse_video_renderer(vr, ProviderId::YouTube) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        } else if let Some(lvm) = map.get("lockupViewModel") {
            if let Some(track) = parse_lockup_as_track(lvm, ProviderId::YouTube) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }
    });

    tracks
}

/// Parses playlist browse responses (`playlistVideoRenderer` or `musicResponsiveListItemRenderer`).
pub fn parse_yt_playlist_browse(
    val: &Value,
    playlist_id: &str,
    provider: ProviderId,
) -> MixQueuePage {
    let mut title = String::new();
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let mut continuation = None;

    walk_objects(val, &mut |map| {
        if title.is_empty() {
            if let Some(hdr) = map.get("playlistHeaderRenderer") {
                title = extract_text(hdr.get("title"));
            } else if let Some(hdr) = map.get("musicResponsiveHeaderRenderer") {
                title = extract_text(hdr.get("title"));
            } else if let Some(hdr) = map.get("musicDetailHeaderRenderer") {
                title = extract_text(hdr.get("title"));
            }
        }

        if let Some(pvr) = map.get("playlistVideoRenderer") {
            if let Some(track) = parse_video_renderer(pvr, provider) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }

        if let Some(mrli) = map.get("musicResponsiveListItemRenderer") {
            if let Some(track) = parse_ytm_responsive_item(mrli) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }

        if continuation.is_none() {
            if let Some(cir) = map.get("continuationItemRenderer") {
                if let Some(tok) = cir
                    .pointer("/continuationEndpoint/continuationCommand/token")
                    .and_then(|v| v.as_str())
                {
                    if !tok.is_empty() {
                        continuation = Some(tok.to_string());
                    }
                }
            }
        }
    });

    if title.is_empty() {
        title = playlist_id.to_string();
    }

    MixQueuePage {
        title,
        playlist_id: playlist_id.to_string(),
        tracks,
        continuation,
    }
}

/// Parses YouTube Music (`WEB_REMIX`) search/playlist tracks (`musicResponsiveListItemRenderer`).
pub fn parse_ytm_tracks(val: &Value) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();

    walk_objects(val, &mut |map| {
        if let Some(mrli) = map.get("musicResponsiveListItemRenderer") {
            if let Some(track) = parse_ytm_responsive_item(mrli) {
                if seen.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }
    });

    tracks
}

/// Parses YouTube Music Home (`FEmusic_home`) into Quick Picks tracks and Mixes/Supermix cards.
pub fn parse_ytm_home(val: &Value) -> HomeFeedResult {
    let mut mixes = Vec::new();
    let mut seen_mixes = HashSet::new();
    let mut tracks = Vec::new();
    let mut seen_tracks = HashSet::new();

    walk_objects(val, &mut |map| {
        if let Some(mtri) = map.get("musicTwoRowItemRenderer") {
            if let Some(mix) = parse_ytm_two_row_mix(mtri) {
                if seen_mixes.insert(mix.id.clone()) {
                    mixes.push(mix);
                }
            } else if let Some(track) = parse_ytm_two_row_track(mtri) {
                if seen_tracks.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }

        if let Some(mrli) = map.get("musicResponsiveListItemRenderer") {
            if let Some(track) = parse_ytm_responsive_item(mrli) {
                if seen_tracks.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }
    });

    HomeFeedResult { mixes, tracks }
}

// ---------- Renderer helpers ----------

fn parse_lockup_as_mix(lvm: &Value, provider: ProviderId) -> Option<YouTubeMixSummary> {
    let content_type = lvm
        .get("contentType")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let cmd = lvm.pointer("/rendererContext/commandContext/onTap/innertubeCommand");

    let watch_playlist_id = cmd
        .and_then(|c| c.pointer("/watchPlaylistEndpoint/playlistId"))
        .and_then(|v| v.as_str());
    let watch_ep_playlist_id = cmd
        .and_then(|c| c.pointer("/watchEndpoint/playlistId"))
        .and_then(|v| v.as_str());
    let browse_playlist_id = cmd
        .and_then(|c| c.pointer("/browseEndpoint/browseId"))
        .and_then(|v| v.as_str())
        .and_then(|b| b.strip_prefix("VL"));
    let content_id = lvm.get("contentId").and_then(|v| v.as_str());

    let playlist_id = watch_playlist_id
        .or(watch_ep_playlist_id)
        .or(browse_playlist_id)
        .or_else(|| {
            let id = content_id?;
            let is_pl = content_type.contains("STATION")
                || content_type.contains("PLAYLIST")
                || is_mix_playlist_id(id)
                || id.starts_with("PL")
                || id.starts_with("OLAK5uy_");
            is_pl.then_some(id)
        })?;

    if playlist_id.is_empty() {
        return None;
    }

    let seed_video_id = cmd
        .and_then(|c| {
            c.pointer("/watchEndpoint/videoId")
                .or_else(|| c.pointer("/watchPlaylistEndpoint/videoId"))
        })
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))
        .map(ToString::to_string);

    let title = lvm
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }

    let subtitle = extract_lockup_subtitle(lvm);
    Some(YouTubeMixSummary {
        id: playlist_id.to_string(),
        title,
        subtitle,
        seed_video_id,
        provider,
        is_mix: is_mix_playlist_id(playlist_id) || content_type.contains("STATION"),
    })
}

fn parse_lockup_as_track(lvm: &Value, provider: ProviderId) -> Option<Track> {
    let cmd = lvm.pointer("/rendererContext/commandContext/onTap/innertubeCommand");
    let video_id = cmd
        .and_then(|c| c.pointer("/watchEndpoint/videoId"))
        .and_then(|v| v.as_str())
        .or_else(|| lvm.get("contentId").and_then(|v| v.as_str()))
        .filter(|id| is_valid_video_id(id))?;

    let title = lvm
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }

    let artist = extract_lockup_subtitle(lvm);
    let uri = video_uri(video_id);
    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album: "YouTube".to_string(),
        duration_secs: None,
        provider,
        source: TrackSource::RemoteUri { provider, uri },
    })
}

fn extract_lockup_subtitle(lvm: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(rows) = lvm
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows")
        .and_then(|v| v.as_array())
    {
        for row in rows {
            if let Some(mparts) = row.get("metadataParts").and_then(|v| v.as_array()) {
                for p in mparts {
                    if let Some(txt) = p.pointer("/text/content").and_then(|v| v.as_str()) {
                        let t = txt.trim();
                        if !t.is_empty() && !t.eq_ignore_ascii_case("Playlist") {
                            parts.push(t.to_string());
                        }
                    }
                }
            }
        }
    }
    parts.into_iter().take(2).collect::<Vec<_>>().join(" - ")
}

fn parse_legacy_mix_or_playlist(node: &Value, provider: ProviderId) -> Option<YouTubeMixSummary> {
    let playlist_id = node
        .get("playlistId")
        .and_then(|v| v.as_str())
        .or_else(|| {
            node.pointer("/navigationEndpoint/watchEndpoint/playlistId")
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            node.pointer("/navigationEndpoint/watchPlaylistEndpoint/playlistId")
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            node.pointer("/navigationEndpoint/browseEndpoint/browseId")
                .and_then(|v| v.as_str())
                .and_then(|b| b.strip_prefix("VL"))
        })?;

    if playlist_id.is_empty() {
        return None;
    }

    let title = extract_text(node.get("title"));
    if title.is_empty() {
        return None;
    }

    let subtitle = [
        extract_text(node.get("longBylineText")),
        extract_text(node.get("shortBylineText")),
        extract_text(node.get("description")),
        extract_text(node.get("videoCountShortText")),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_else(|| "YouTube".to_string());

    let seed_video_id = node
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))
        .map(ToString::to_string);

    Some(YouTubeMixSummary {
        id: playlist_id.to_string(),
        title,
        subtitle,
        seed_video_id,
        provider,
        is_mix: is_mix_playlist_id(playlist_id),
    })
}

fn parse_video_renderer(node: &Value, provider: ProviderId) -> Option<Track> {
    let video_id = node
        .get("videoId")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))?;
    let title = extract_text(node.get("title"));
    if title.is_empty() {
        return None;
    }

    let artist = [
        extract_text(node.get("ownerText")),
        extract_text(node.get("shortBylineText")),
        extract_text(node.get("longBylineText")),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();

    let duration_secs = node
        .get("lengthSeconds")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| parse_duration_text(&extract_text(node.get("lengthText"))));

    let uri = video_uri(video_id);
    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album: "YouTube".to_string(),
        duration_secs,
        provider,
        source: TrackSource::RemoteUri { provider, uri },
    })
}

fn parse_playlist_panel_video(node: &Value) -> Option<Track> {
    let video_id = node
        .get("videoId")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))?;
    let title = extract_text(node.get("title"));
    if title.is_empty() {
        return None;
    }
    let artist = [
        extract_text(node.get("shortBylineText")),
        extract_text(node.get("longBylineText")),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();

    let duration_secs = parse_duration_text(&extract_text(node.get("lengthText")));
    let uri = video_uri(video_id);
    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album: "YouTube Mix".to_string(),
        duration_secs,
        provider: ProviderId::YouTube,
        source: TrackSource::RemoteUri {
            provider: ProviderId::YouTube,
            uri,
        },
    })
}

fn extract_panel_continuation(ppr: &Value) -> Option<String> {
    if let Some(conts) = ppr.get("continuations").and_then(|v| v.as_array()) {
        for c in conts {
            for key in ["nextRadioContinuationData", "nextContinuationData"] {
                if let Some(tok) = c
                    .get(key)
                    .and_then(|d| d.get("continuation"))
                    .and_then(|v| v.as_str())
                {
                    if !tok.is_empty() {
                        return Some(tok.to_string());
                    }
                }
            }
        }
    }
    if let Some(contents) = ppr.get("contents").and_then(|v| v.as_array()) {
        for item in contents.iter().rev() {
            if let Some(tok) = item
                .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                .and_then(|v| v.as_str())
            {
                if !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
    }
    None
}

fn parse_ytm_responsive_item(mrli: &Value) -> Option<Track> {
    let video_id = mrli
        .pointer("/playlistItemData/videoId")
        .and_then(|v| v.as_str())
        .or_else(|| {
            mrli.pointer(
                "/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
            )
            .and_then(|v| v.as_str())
        })
        .or_else(|| {
            mrli.pointer(
                "/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId",
            )
            .and_then(|v| v.as_str())
        })
        .filter(|s| is_valid_video_id(s))?;

    let flex = mrli.get("flexColumns").and_then(|v| v.as_array())?;
    let title = flex
        .first()
        .map(|c| extract_text(c.pointer("/musicResponsiveListItemFlexColumnRenderer/text")))
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }

    let mut artist = String::new();
    let mut album = String::new();
    let mut duration_secs: Option<u32> = None;

    if let Some(col1) = flex.get(1) {
        if let Some(runs) = col1
            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(|v| v.as_array())
        {
            let mut segments: Vec<String> = Vec::new();
            for run in runs {
                let txt = run
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .trim();
                if txt.is_empty() || txt == "\u{2022}" || txt == "&" || txt == "," {
                    continue;
                }
                if let Some(secs) = parse_duration_text(txt) {
                    duration_secs = Some(secs);
                    continue;
                }
                if matches!(txt, "Song" | "Video" | "Episode")
                    || txt.ends_with(" plays")
                    || txt.ends_with(" views")
                {
                    continue;
                }
                segments.push(txt.to_string());
            }
            if let Some(first) = segments.first() {
                artist = first.clone();
            }
            if let Some(second) = segments.get(1) {
                album = second.clone();
            }
        }
    }

    if duration_secs.is_none() {
        if let Some(fixed) = mrli.get("fixedColumns").and_then(|v| v.as_array()) {
            for col in fixed {
                let txt = extract_text(
                    col.pointer("/musicResponsiveListItemFixedColumnRenderer/text"),
                );
                if let Some(secs) = parse_duration_text(&txt) {
                    duration_secs = Some(secs);
                    break;
                }
            }
        }
    }

    let uri = video_uri(video_id);
    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album: if album.is_empty() {
            "YouTube Music".to_string()
        } else {
            album
        },
        duration_secs,
        provider: ProviderId::YouTubeMusic,
        source: TrackSource::RemoteUri {
            provider: ProviderId::YouTubeMusic,
            uri,
        },
    })
}

fn parse_ytm_two_row_mix(mtri: &Value) -> Option<YouTubeMixSummary> {
    let nav = mtri.get("navigationEndpoint");
    let overlay_nav = mtri.pointer(
        "/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint",
    );

    let playlist_id = nav
        .and_then(|n| n.pointer("/watchPlaylistEndpoint/playlistId"))
        .or_else(|| nav.and_then(|n| n.pointer("/watchEndpoint/playlistId")))
        .or_else(|| overlay_nav.and_then(|n| n.pointer("/watchPlaylistEndpoint/playlistId")))
        .or_else(|| overlay_nav.and_then(|n| n.pointer("/watchEndpoint/playlistId")))
        .and_then(|v| v.as_str())
        .or_else(|| {
            nav.and_then(|n| n.pointer("/browseEndpoint/browseId"))
                .and_then(|v| v.as_str())
                .and_then(|b| b.strip_prefix("VL"))
        })?;

    if playlist_id.is_empty() {
        return None;
    }

    let title = extract_text(mtri.get("title"));
    if title.is_empty() {
        return None;
    }
    let subtitle = extract_text(mtri.get("subtitle"));
    let seed_video_id = nav
        .and_then(|n| n.pointer("/watchEndpoint/videoId"))
        .or_else(|| overlay_nav.and_then(|n| n.pointer("/watchEndpoint/videoId")))
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))
        .map(ToString::to_string);

    Some(YouTubeMixSummary {
        id: playlist_id.to_string(),
        title,
        subtitle: if subtitle.is_empty() {
            "YouTube Music".to_string()
        } else {
            subtitle
        },
        seed_video_id,
        provider: ProviderId::YouTubeMusic,
        is_mix: is_mix_playlist_id(playlist_id),
    })
}

fn parse_ytm_two_row_track(mtri: &Value) -> Option<Track> {
    let video_id = mtri
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_video_id(s))?;
    let title = extract_text(mtri.get("title"));
    if title.is_empty() {
        return None;
    }
    let artist = extract_text(mtri.get("subtitle"));
    let uri = video_uri(video_id);
    Some(Track {
        id: uri.clone(),
        title,
        artist,
        album: "YouTube Music".to_string(),
        duration_secs: None,
        provider: ProviderId::YouTubeMusic,
        source: TrackSource::RemoteUri {
            provider: ProviderId::YouTubeMusic,
            uri,
        },
    })
}

fn extract_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(|s| s.as_str()) {
        return s.trim().to_string();
    }
    if let Some(runs) = v.get("runs").and_then(|r| r.as_array()) {
        let mut out = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(|s| s.as_str()) {
                out.push_str(t);
            }
        }
        return out.trim().to_string();
    }
    String::new()
}

/// Parses `"3:34"` or `"1:02:15"` into total seconds.
pub fn parse_duration_text(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.contains(':') {
        return None;
    }
    let mut total: u32 = 0;
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    for part in parts {
        let n = part.trim().parse::<u32>().ok()?;
        total = total.checked_mul(60)?.checked_add(n)?;
    }
    Some(total)
}

fn walk_objects<F>(val: &Value, f: &mut F)
where
    F: FnMut(&serde_json::Map<String, Value>),
{
    match val {
        Value::Object(map) => {
            f(map);
            for v in map.values() {
                walk_objects(v, f);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                walk_objects(v, f);
            }
        }
        _ => {}
    }
}
