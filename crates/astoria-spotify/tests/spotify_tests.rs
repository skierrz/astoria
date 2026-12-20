use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use astoria_audio::PlayState;
use astoria_providers::{ProviderId, QualityTier, TrackSource};
use astoria_spotify::oauth::{
    bind_callback_listener, build_authorize_url, parse_oauth_callback_request_line, percent_encode,
    pkce_code_challenge, wait_for_callback_code, CallbackParseResult, OAuthError,
};
use astoria_spotify::soloist::{
    build_command_json, extract_soloist_from_tar_bytes, extract_soloist_from_zip_bytes,
    official_cdn_asset_for, parse_event_json, quality_tier_to_soloist_enum,
    quality_tier_to_soloist_telemetry, read_soloist_pid, read_ws_endpoint,
    repeat_commands_for_soloist, validate_binary_magic, write_audio_prefs, write_soloist_pid,
    RunningSoloist, SoloistDriverMsg, SoloistEvent, SoloistStatus, SoloistWsCmd, SOLOIST_PID_FILE,
    WS_ADDR_FILE, WS_PORT_FILE,
};
use astoria_spotify::{
    apply_context_uri_update, apply_shuffle_mode_to_snapshot, build_playlist_add_changes,
    build_playlist_remove_changes, connect_from_device_candidates, encode_collection_write_request,
    encode_query_component, extract_radio_track_uris, extract_spotify_uris,
    format_collection_update_id, format_shareable_jam_url, is_short_jam_url, normalize_playlist_id,
    parse_connect_cluster_json, COLLECTION_V2_PROTO_MIME,
    parse_connect_cluster_with_signals, parse_devices_json, parse_jam_invite_token,
    parse_jam_session_json, parse_playlists_json, parse_retry_after_secs, parse_search_tracks_json,
    parse_track_wrapper_page_json, quality_to_bitrate_kbps, resolve_jam_redirect_url,
    resolve_soloist_playback_state, volume_pct_to_connect_u16, SpotifyAuthState, SpotifyDevice,
    SpotifyJamMember, SpotifyManager, SpotifySnapshot, SPOTIFY_DJ_URI,
};
use futures_util::StreamExt;
use librespot_protocol::playlist4_external::op as playlist_op;

#[test]
fn quality_tier_maps_to_expected_spotify_vorbis_bitrates() {
    assert_eq!(quality_to_bitrate_kbps(QualityTier::Highest), 320);
    assert_eq!(quality_to_bitrate_kbps(QualityTier::High), 160);
    assert_eq!(quality_to_bitrate_kbps(QualityTier::Medium), 96);
    assert_eq!(quality_to_bitrate_kbps(QualityTier::DataSaver), 96);
}

#[test]
fn url_and_query_encoding_handles_ascii_symbols_and_utf8() {
    assert_eq!(encode_query_component("Daft Punk"), "Daft+Punk");
    assert_eq!(
        encode_query_component("AC/DC & R&B: 100%"),
        "AC%2FDC+%26+R%26B%3A+100%25"
    );
    assert_eq!(
        encode_query_component("a-z_0.9~"),
        "a-z_0.9~"
    );
    // Multi-byte UTF-8 ("Bjork" with o-umlaut: U+00F6 -> C3 B6)
    assert_eq!(encode_query_component("Bj\u{00F6}rk"), "Bj%C3%B6rk");

    // Strict percent encoding uses %20 instead of +
    assert_eq!(
        percent_encode("http://127.0.0.1:8898/login"),
        "http%3A%2F%2F127.0.0.1%3A8898%2Flogin"
    );
    assert_eq!(percent_encode("streaming user-top-read"), "streaming%20user-top-read");
}

#[test]
fn pkce_challenge_matches_rfc7636_test_vector_and_callback_parsing() {
    // Official RFC 7636 Appendix B test vector
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    assert_eq!(
        pkce_code_challenge(verifier),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );

    let url = build_authorize_url(
        "test_client",
        "http://127.0.0.1:8898/login",
        &["streaming", "user-read-private"],
        "csrf_123",
        "chal_456",
    );
    assert!(url.starts_with("https://accounts.spotify.com/authorize?"));
    assert!(url.contains("client_id=test_client"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state=csrf_123"));

    // Valid callback
    assert_eq!(
        parse_oauth_callback_request_line("GET /login?code=abc123&state=csrf_123 HTTP/1.1", "csrf_123"),
        CallbackParseResult::Code("abc123".to_string())
    );
    // Browser favicon noise must be ignored without aborting login
    assert_eq!(
        parse_oauth_callback_request_line("GET /favicon.ico HTTP/1.1", "csrf_123"),
        CallbackParseResult::IgnorePath
    );
    // Consent denied
    assert_eq!(
        parse_oauth_callback_request_line("GET /login?error=access_denied&state=csrf_123 HTTP/1.1", "csrf_123"),
        CallbackParseResult::Denied("access_denied".to_string())
    );
    // State mismatch rejected
    assert!(matches!(
        parse_oauth_callback_request_line("GET /login?code=abc123&state=wrong HTTP/1.1", "csrf_123"),
        CallbackParseResult::Invalid(_)
    ));
}

#[test]
fn playlist_tracks_deserialization_handles_nulls_local_podcasts_and_empty_albums() {
    let payload = r#"{
        "next": "https://api.spotify.com/v1/playlists/abc/tracks?offset=100",
        "items": [
            null,
            { "track": null },
            {
                "is_local": true,
                "track": {
                    "uri": "spotify:local:Artist:Album:Local+Song:180",
                    "name": "Local Song",
                    "duration_ms": 180000,
                    "is_local": true,
                    "artists": [{ "name": "Artist" }],
                    "album": { "name": "Album" }
                }
            },
            {
                "is_local": false,
                "track": {
                    "uri": "spotify:track:111",
                    "name": "Clean Track",
                    "duration_ms": 215000,
                    "artists": [null, { "name": "Artist A" }, { "name": null }, { "name": "Artist B" }],
                    "album": { "name": "Great Album" }
                }
            },
            {
                "track": {
                    "uri": "spotify:track:222",
                    "name": "Empty Album Track",
                    "duration_ms": null,
                    "artists": [],
                    "album": null
                }
            },
            {
                "track": {
                    "uri": "spotify:track:333",
                    "name": "Null Album Name",
                    "duration_ms": 95000,
                    "artists": [{ "name": "Solo" }],
                    "album": { "name": null }
                }
            },
            {
                "track": {
                    "uri": "spotify:episode:ep999",
                    "name": "Podcast Episode 1",
                    "type": "episode",
                    "duration_ms": 1800000,
                    "show": { "name": "Audio Tech Show" }
                }
            },
            {
                "track": {
                    "uri": "spotify:local:::UnmarkedLocal:120",
                    "name": "Unmarked Local"
                }
            }
        ]
    }"#;

    let (tracks, next) = parse_track_wrapper_page_json(payload).expect("parse edge playlist JSON");
    assert_eq!(
        next.as_deref(),
        Some("https://api.spotify.com/v1/playlists/abc/tracks?offset=100")
    );
    // Local items and null entries are skipped; 3 tracks + 1 podcast episode survive cleanly
    assert_eq!(tracks.len(), 4);

    assert_eq!(tracks[0].title, "Clean Track");
    assert_eq!(tracks[0].artist, "Artist A, Artist B");
    assert_eq!(tracks[0].album, "Great Album");
    assert_eq!(tracks[0].duration_secs, Some(215));
    assert_eq!(tracks[0].provider, ProviderId::Spotify);
    assert!(matches!(
        tracks[0].source,
        TrackSource::RemoteUri {
            provider: ProviderId::Spotify,
            ref uri
        } if uri == "spotify:track:111"
    ));

    assert_eq!(tracks[1].title, "Empty Album Track");
    assert_eq!(tracks[1].artist, "");
    assert_eq!(tracks[1].album, "");
    assert_eq!(tracks[1].duration_secs, None);

    assert_eq!(tracks[2].title, "Null Album Name");
    assert_eq!(tracks[2].album, "");

    assert_eq!(tracks[3].title, "Podcast Episode 1");
    assert_eq!(tracks[3].artist, "Audio Tech Show");
    assert_eq!(tracks[3].album, "Podcast");
    assert_eq!(tracks[3].duration_secs, Some(1800));
}

#[test]
fn search_playlists_and_devices_deserialization_handles_edge_cases() {
    // Search with null tracks object and null items
    assert!(parse_search_tracks_json(r#"{ "tracks": null }"#).unwrap().is_empty());
    let search_tracks = parse_search_tracks_json(
        r#"{
            "tracks": {
                "items": [
                    null,
                    { "uri": "", "name": "Missing URI" },
                    { "uri": "spotify:track:s1", "name": "Valid Hit", "duration_ms": 184000, "artists": [{ "name": "Band" }], "album": {} }
                ]
            }
        }"#,
    )
    .unwrap();
    assert_eq!(search_tracks.len(), 1);
    assert_eq!(search_tracks[0].title, "Valid Hit");
    assert_eq!(search_tracks[0].album, "");

    // Playlists with null items and missing owner/total
    let (playlists, next) = parse_playlists_json(
        r#"{
            "items": [
                null,
                { "id": null, "name": "No ID" },
                { "id": "pl1", "name": "Focus Mix", "owner": null, "tracks": null },
                { "id": "pl2", "name": "HiFi Test", "owner": { "display_name": "skier" }, "tracks": { "total": 42 } }
            ],
            "next": null
        }"#,
    )
    .unwrap();
    assert!(next.is_none());
    assert_eq!(playlists.len(), 2);
    assert_eq!(playlists[0].owner, "Spotify");
    assert_eq!(playlists[0].track_count, 0);
    assert_eq!(playlists[1].owner, "skier");
    assert_eq!(playlists[1].track_count, 42);

    // Connect devices with null id, null volume, and lossless receiver target
    let devices = parse_devices_json(
        r#"{
            "devices": [
                null,
                { "id": null, "name": "Broken", "type": "Speaker", "is_active": false },
                { "id": "dev_astoria", "name": "Astoria", "type": "Computer", "is_active": false, "volume_percent": 80 },
                { "id": "dev_dac", "name": "Living Room Streamer", "type": "AVR", "is_active": true, "volume_percent": null }
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(
        devices,
        vec![
            SpotifyDevice {
                id: "dev_astoria".to_string(),
                name: "Astoria".to_string(),
                device_type: "Computer".to_string(),
                is_active: false,
                volume_percent: Some(80),
                audio_output_name: None,
                is_social_connect: false,
                brand: None,
                model: None,
            },
            SpotifyDevice {
                id: "dev_dac".to_string(),
                name: "Living Room Streamer".to_string(),
                device_type: "AVR".to_string(),
                is_active: true,
                volume_percent: None,
                audio_output_name: None,
                is_social_connect: false,
                brand: None,
                model: None,
            },
        ]
    );
}

#[test]
fn retry_after_and_radio_uri_extraction_helpers() {
    assert_eq!(parse_retry_after_secs("3"), Some(3));
    assert_eq!(parse_retry_after_secs("0"), Some(1));
    assert_eq!(parse_retry_after_secs("120"), Some(15));
    assert_eq!(parse_retry_after_secs("not-a-number"), None);

    let radio_json = br#"{
        "tracks": [
            { "uri": "spotify:track:seed" },
            { "uri": "spotify:track:a" },
            { "uri": "spotify:track:a" },
            { "uri": "spotify:episode:skip_ep" },
            { "uri": "spotify:track:b" },
            { "uri": "spotify:track:c" }
        ]
    }"#;
    let uris = extract_radio_track_uris(radio_json, Some("spotify:track:seed"), 2);
    assert_eq!(
        uris,
        vec!["spotify:track:a".to_string(), "spotify:track:b".to_string()]
    );

    let snap = SpotifySnapshot::default();
    assert_eq!(snap.auth, SpotifyAuthState::SignedOut);
    assert_eq!(snap.owner_username, None);
    assert_eq!(snap.context_uri, None);
    assert!(!snap.is_dj_active);
    assert_eq!(snap.active_playlist_id, None);
    assert!(snap.liked_uris.is_empty());
    assert!(snap.autoplay_enabled);
    assert!(snap.devices.is_empty());
    assert!(!snap.shuffle);
    assert!(!snap.smart_shuffle);
    assert!(!snap.repeat_context);
    assert!(!snap.repeat_track);
    assert_eq!(snap.soloist_pid, None);
    assert!(snap.queue_previous.is_empty());
    assert!(snap.queue_upcoming.is_empty());
    assert!(snap.queue_upcoming_sources.is_empty());
    assert_eq!(snap.queue_rev, 0);
    assert_eq!(snap.jam, None);
    assert!(!snap.jam_loading);
    assert_eq!(
        astoria_spotify::normalize_spotify_image_url("spotify:image:ab67616d00001e02abcd1234"),
        Some("https://i.scdn.co/image/ab67616d00001e02abcd1234".to_string())
    );
}

#[test]
fn oauth_loopback_listener_supports_cancel_timeout_port_conflict_and_favicon_skip() {
    // 1. Port conflict returns a clear PortInUse error
    let occupied = bind_callback_listener("127.0.0.1:0").expect("bind ephemeral port");
    let addr = occupied.local_addr().unwrap().to_string();
    let conflict = bind_callback_listener(&addr);
    assert!(matches!(conflict, Err(OAuthError::PortInUse(_))));
    drop(occupied);

    // 2. Timeout returns TimedOut promptly without hanging
    let listener = bind_callback_listener("127.0.0.1:0").expect("bind for timeout");
    let cancel = AtomicBool::new(false);
    let timed_out = wait_for_callback_code(listener, "st_timeout", Duration::from_millis(90), &cancel);
    assert_eq!(timed_out, Err(OAuthError::TimedOut));

    // 3. Cancel flag aborts wait cleanly and frees socket
    let listener = bind_callback_listener("127.0.0.1:0").expect("bind for cancel");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let bg = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        cancel_bg.store(true, Ordering::Relaxed);
    });
    let cancelled = wait_for_callback_code(listener, "st_cancel", Duration::from_secs(5), &cancel);
    bg.join().unwrap();
    assert_eq!(cancelled, Err(OAuthError::Cancelled));

    // 4. Ignores stray /favicon.ico and accepts subsequent /login?code=...&state=...
    let listener = bind_callback_listener("127.0.0.1:0").expect("bind for callback");
    let addr = listener.local_addr().unwrap();
    let cancel = AtomicBool::new(false);
    let client = std::thread::spawn(move || {
        let mut s1 = TcpStream::connect(addr).unwrap();
        s1.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut buf1 = String::new();
        let _ = s1.read_to_string(&mut buf1);
        assert!(buf1.contains("404 Not Found"));

        let mut s2 = TcpStream::connect(addr).unwrap();
        s2.write_all(b"GET /login?code=my_auth_code&state=st_ok HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut buf2 = String::new();
        let _ = s2.read_to_string(&mut buf2);
        assert!(buf2.contains("200 OK"));
    });
    let code = wait_for_callback_code(listener, "st_ok", Duration::from_secs(5), &cancel)
        .expect("receive OAuth code");
    client.join().unwrap();
    assert_eq!(code, "my_auth_code");
}

#[test]
fn spclient_uri_extraction_and_connect_cluster_parsing() {
    // Raw protobuf-like bytes containing duplicate playlist URIs, track URIs, and short junk
    let raw = b"\x0a\x28spotify:playlist:37i9dQZF1DXcBWIGoYBM5M\x12\x00spotify:playlist:short\x0a\x28spotify:playlist:37i9dQZF1DXcBWIGoYBM5M\x0a\x28spotify:playlist:5ABHKGoOzxkaa28ttQV9sE\x0a\x25spotify:track:4cOdK2wGLETKBW3PvgPWqT";
    let playlists = extract_spotify_uris(raw, "playlist", 10);
    assert_eq!(
        playlists,
        vec![
            "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M".to_string(),
            "spotify:playlist:5ABHKGoOzxkaa28ttQV9sE".to_string(),
        ]
    );
    let tracks = extract_spotify_uris(raw, "track", 10);
    assert_eq!(
        tracks,
        vec!["spotify:track:4cOdK2wGLETKBW3PvgPWqT".to_string()]
    );

    // Connect cluster JSON from /connect-state/v1/cluster
    let cluster = r#"{
        "active_device_id": "dev_avr",
        "devices": {
            "dev_astoria": {
                "device_id": "dev_astoria",
                "name": "Astoria",
                "device_type": "COMPUTER",
                "volume": 32768,
                "can_play": true
            },
            "dev_avr": {
                "device_id": "dev_avr",
                "name": "HiFi DAC",
                "device_type": "AVR",
                "volume": 65535,
                "can_play": true
            },
            "dev_hidden": {
                "device_id": "dev_hidden",
                "name": "NoPlay",
                "device_type": "CAST",
                "can_play": false
            }
        }
    }"#;
    let (devices, active_id) = parse_connect_cluster_json(cluster).expect("parse cluster");
    assert_eq!(active_id.as_deref(), Some("dev_avr"));
    assert_eq!(devices.len(), 2);
    // Active device sorts first
    assert_eq!(devices[0].id, "dev_avr");
    assert!(devices[0].is_active);
    assert_eq!(devices[0].volume_percent, Some(100));
    assert_eq!(devices[1].id, "dev_astoria");
    assert!(!devices[1].is_active);
    assert_eq!(devices[1].volume_percent, Some(50));
}

fn make_tar_entry(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    header[..name_bytes.len()].copy_from_slice(name_bytes);
    header[100..108].copy_from_slice(b"0000755\0");
    let size_octal = format!("{:011o}\0", payload.len());
    header[124..136].copy_from_slice(size_octal.as_bytes());
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");

    let mut out = Vec::new();
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    let rem = payload.len() % 512;
    if rem != 0 {
        out.extend(std::iter::repeat(0u8).take(512 - rem));
    }
    out
}

#[test]
fn soloist_cdn_assets_quality_mapping_and_binary_magic_validation() {
    assert_eq!(
        official_cdn_asset_for("macos", "aarch64"),
        Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_osx_arm64.tar.gz",
            "tar.gz"
        ))
    );
    assert_eq!(
        official_cdn_asset_for("windows", "x86_64"),
        Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip",
            "zip"
        ))
    );
    assert_eq!(
        official_cdn_asset_for("linux", "x86_64"),
        Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_x86_64.tar.gz",
            "tar.gz"
        ))
    );
    assert_eq!(
        official_cdn_asset_for("linux", "aarch64"),
        Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz",
            "tar.gz"
        ))
    );
    assert_eq!(
        official_cdn_asset_for("linux", "arm"),
        Some((
            "https://soloist-builds.spotifycdn.com/soloist_release_arm32.tar.gz",
            "tar.gz"
        ))
    );
    assert_eq!(official_cdn_asset_for("macos", "x86_64"), None);
    assert_eq!(official_cdn_asset_for("freebsd", "x86_64"), None);

    assert_eq!(quality_tier_to_soloist_enum(QualityTier::Highest), 5);
    assert_eq!(quality_tier_to_soloist_enum(QualityTier::High), 4);
    assert_eq!(quality_tier_to_soloist_enum(QualityTier::Medium), 3);
    assert_eq!(quality_tier_to_soloist_enum(QualityTier::DataSaver), 2);

    assert_eq!(
        quality_tier_to_soloist_telemetry(QualityTier::Highest),
        ("FLAC", 1411)
    );
    assert_eq!(
        quality_tier_to_soloist_telemetry(QualityTier::High),
        ("OGG", 320)
    );

    assert!(validate_binary_magic(b"MZ\x90\x00\x03\x00", "windows").is_ok());
    assert!(validate_binary_magic(b"\x7FELF\x02\x01", "windows").is_err());
    assert!(validate_binary_magic(b"\x7FELF\x02\x01", "linux").is_ok());
    assert!(validate_binary_magic(b"MZ\x90\x00", "linux").is_err());
    assert!(validate_binary_magic(&[0xCF, 0xFA, 0xED, 0xFE, 0x00], "macos").is_ok());
    assert!(validate_binary_magic(&[0xFE, 0xED, 0xFA, 0xCF, 0x00], "macos").is_ok());
    assert!(validate_binary_magic(b"NOPE", "macos").is_err());
    assert!(validate_binary_magic(b"MZ", "windows").is_err());

    let snap = SpotifySnapshot::default();
    assert_eq!(snap.codec, "VORBIS");
    assert_eq!(snap.soloist_status, SoloistStatus::NotConfigured);
    assert_ne!(SoloistStatus::Stopped, SoloistStatus::NotConfigured);
    assert_ne!(SoloistStatus::Stopped, SoloistStatus::Ready);
    assert!(!snap.audio_key_blocked);
}

struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn soloist_tar_and_zip_extraction_and_prefs_writer_roundtrip() {
    // 1. Synthetic POSIX tar archive with decoy file + ./soloist binary
    let fake_macho = [0xCF, 0xFA, 0xED, 0xFE, 0x11, 0x22, 0x33, 0x44];
    let mut tar_bytes = make_tar_entry("README.txt", b"hello");
    tar_bytes.extend_from_slice(&make_tar_entry("./soloist", &fake_macho));
    tar_bytes.extend_from_slice(&[0u8; 1024]);
    let extracted_tar = extract_soloist_from_tar_bytes(&tar_bytes).expect("extract from tar");
    assert_eq!(extracted_tar, fake_macho);
    assert!(extract_soloist_from_tar_bytes(&make_tar_entry("other", b"abc")).is_err());

    // 2. Synthetic ZIP archive with directory named `soloist/` skipped cleanly + real soloist.exe
    let fake_pe = b"MZ\x90\x00SOLOIST_TEST_PAYLOAD";
    let mut zip_buf = std::io::Cursor::new(Vec::<u8>::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zip_buf);
        let opts = zip::write::SimpleFileOptions::default();
        zw.add_directory("soloist/", opts).unwrap();
        zw.start_file("bin/soloist.exe", opts).unwrap();
        zw.write_all(fake_pe).unwrap();
        zw.finish().unwrap();
    }
    let extracted_zip =
        extract_soloist_from_zip_bytes(zip_buf.get_ref()).expect("extract from zip");
    assert_eq!(extracted_zip.as_slice(), fake_pe);

    // Directory-only `soloist/` entry must never be returned as an executable
    let mut dir_only_zip = std::io::Cursor::new(Vec::<u8>::new());
    {
        let mut zw = zip::ZipWriter::new(&mut dir_only_zip);
        let opts = zip::write::SimpleFileOptions::default();
        zw.add_directory("soloist/", opts).unwrap();
        zw.finish().unwrap();
    }
    assert!(extract_soloist_from_zip_bytes(dir_only_zip.get_ref()).is_err());

    // 3. Atomic prefs writer updates both global and per-user prefs while preserving unrelated keys
    let unique = format!(
        "astoria_soloist_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let tmp_guard = TempDirGuard(std::env::temp_dir().join(unique));
    let tmp_dir = &tmp_guard.0;
    let user_dir = tmp_dir.join("settings").join("Users").join("alice-user");
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::write(
        tmp_dir.join("settings").join("prefs"),
        "storage.size=512\naudio.play_bitrate_enumeration=3\n",
    )
    .unwrap();
    std::fs::write(
        user_dir.join("prefs"),
        "autologin.username=\"alice\"\naudio.normalize_v2=false\n",
    )
    .unwrap();

    write_audio_prefs(tmp_dir, QualityTier::Highest, true).expect("write soloist prefs");

    let global_prefs = std::fs::read_to_string(tmp_dir.join("settings").join("prefs")).unwrap();
    assert!(global_prefs.contains("storage.size=512"));
    assert!(global_prefs.contains("audio.play_bitrate_enumeration=5"));
    assert!(global_prefs.contains("audio.play_bitrate_non_metered_enumeration=5"));
    assert!(global_prefs.contains("audio.play_bitrate_non_metered_migrated=true"));
    assert!(global_prefs.contains("audio.normalize_v2=true"));
    assert!(global_prefs.contains("audio.crossfade_v2=false"));
    assert!(!global_prefs.contains("audio.play_bitrate_enumeration=3"));

    let user_prefs = std::fs::read_to_string(user_dir.join("prefs")).unwrap();
    assert!(user_prefs.contains("autologin.username=\"alice\""));
    assert!(user_prefs.contains("audio.play_bitrate_enumeration=5"));
    assert!(user_prefs.contains("audio.normalize_v2=true"));

    // 4. ws.addr / ws.port discovery
    std::fs::write(tmp_dir.join(WS_ADDR_FILE), "127.0.0.1\n").unwrap();
    std::fs::write(tmp_dir.join(WS_PORT_FILE), "49152\n").unwrap();
    assert_eq!(
        read_ws_endpoint(tmp_dir),
        Some(("127.0.0.1".to_string(), 49152))
    );
}

#[test]
fn soloist_ws_commands_and_event_parsing_cover_protocol_messages() {
    let play_json = build_command_json(&SoloistWsCmd::Play {
        uri: Some("spotify:track:4cOdK2wGLETKBW3PvgPWqT".to_string()),
    });
    let parsed_cmd: serde_json::Value = serde_json::from_str(&play_json).unwrap();
    assert_eq!(parsed_cmd["type"], "command");
    assert_eq!(parsed_cmd["command"], "play");
    assert_eq!(parsed_cmd["uri"], "spotify:track:4cOdK2wGLETKBW3PvgPWqT");

    let vol_json = build_command_json(&SoloistWsCmd::SetVolume(135));
    let parsed_vol: serde_json::Value = serde_json::from_str(&vol_json).unwrap();
    assert_eq!(parsed_vol["command"], "set_volume");
    assert_eq!(parsed_vol["volume"], 100);

    let seek_json = build_command_json(&SoloistWsCmd::SeekMs(42500));
    let parsed_seek: serde_json::Value = serde_json::from_str(&seek_json).unwrap();
    assert_eq!(parsed_seek["command"], "seek");
    assert_eq!(parsed_seek["position_ms"], 42500);

    // auth_state
    let auth_ev = parse_event_json(
        r#"{"type":"auth_state","logged_in":true,"is_active":false,"device_name":"Astoria"}"#,
    )
    .unwrap();
    assert_eq!(
        auth_ev,
        SoloistEvent::AuthState {
            logged_in: true,
            is_active: false,
            device_name: Some("Astoria".to_string()),
        }
    );

    // playback_state with rich nested item.decorations
    let pb_ev = parse_event_json(
        r#"{
            "type": "playback_state",
            "status": "playing",
            "is_active": true,
            "volume": 85,
            "position": { "position_ms": 12500, "timestamp_ms": 0, "speed": 1.0 },
            "options": { "shuffle": true, "repeat": "context" },
            "item": {
                "uri": "spotify:track:abc123",
                "decorations": {
                    "identity": { "name": "Lossless Track" },
                    "creators": [
                        { "entity": { "identity": { "name": "Artist One" } } },
                        { "entity": { "name": "Artist Two" } }
                    ],
                    "parent": { "entity": { "identity": { "name": "Master Album" } } },
                    "playback": { "duration_ms": 240000 }
                }
            }
        }"#,
    )
    .unwrap();
    match pb_ev {
        SoloistEvent::PlaybackState {
            play_state,
            buffering,
            item,
            context_uri,
            position,
            volume_pct,
            is_active,
            shuffle,
            smart_shuffle,
            repeat_context,
            repeat_track,
        } => {
            assert_eq!(play_state, PlayState::Playing);
            assert!(!buffering);
            assert_eq!(context_uri, None);
            let tr = item.expect("parsed item");
            assert_eq!(tr.uri, "spotify:track:abc123");
            assert_eq!(tr.title, "Lossless Track");
            assert_eq!(tr.artist, "Artist One, Artist Two");
            assert_eq!(tr.album, "Master Album");
            assert!((tr.duration_secs - 240.0).abs() < 0.01);
            assert_eq!(position.unwrap().position_ms, 12500);
            assert_eq!(volume_pct, Some(85));
            assert_eq!(is_active, Some(true));
            assert_eq!(shuffle, Some(true));
            assert_eq!(smart_shuffle, None);
            assert_eq!(repeat_context, Some(true));
            assert_eq!(repeat_track, Some(false));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    assert_eq!(
        parse_event_json(r#"{"type":"volume_changed","volume":72}"#).unwrap(),
        SoloistEvent::VolumeChanged(72)
    );
    assert_eq!(
        parse_event_json(r#"{"type":"device_changed","is_active":true}"#).unwrap(),
        SoloistEvent::DeviceChanged { is_active: true }
    );
    assert_eq!(
        parse_event_json(r#"{"type":"options_changed","options":{"shuffle":false,"repeat":"track"}}"#)
            .unwrap(),
        SoloistEvent::OptionsChanged {
            shuffle: false,
            smart_shuffle: None,
            repeat_context: false,
            repeat_track: true,
        }
    );
    assert_eq!(
        parse_event_json(r#"{"type":"error","message":"Not logged in"}"#).unwrap(),
        SoloistEvent::Error("Not logged in".to_string())
    );
    // Float position_ms and timestamp_ms parsed defensively
    match parse_event_json(
        r#"{"type":"position_sync","position":{"position_ms":12345.6,"timestamp_ms":1700000000000.0,"speed":1.0}}"#,
    )
    .unwrap()
    {
        SoloistEvent::PositionSync(pos) => {
            assert_eq!(pos.position_ms, 12346);
            assert_eq!(pos.timestamp_ms, 1_700_000_000_000);
            assert!((pos.speed - 1.0).abs() < 1e-6);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(parse_event_json("{bad json").is_err());
}

#[test]
fn soloist_queue_changed_and_get_queue_and_add_to_queue_protocol() {
    let get_q_json = build_command_json(&SoloistWsCmd::GetQueue);
    let parsed_get_q: serde_json::Value = serde_json::from_str(&get_q_json).unwrap();
    assert_eq!(parsed_get_q["type"], "command");
    assert_eq!(parsed_get_q["command"], "get_queue");

    let add_q_json = build_command_json(&SoloistWsCmd::AddToQueue(
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT".to_string(),
    ));
    let parsed_add_q: serde_json::Value = serde_json::from_str(&add_q_json).unwrap();
    assert_eq!(parsed_add_q["type"], "command");
    assert_eq!(parsed_add_q["command"], "add_to_queue");
    assert_eq!(parsed_add_q["uri"], "spotify:track:4cOdK2wGLETKBW3PvgPWqT");

    let queue_ev = parse_event_json(
        r#"{
            "type": "queue_changed",
            "previous": [
                null,
                { "uid": "bad", "source": "context", "item": null },
                {
                    "uid": "prev-1",
                    "source": "context",
                    "item": {
                        "uri": "spotify:track:prev111",
                        "decorations": {
                            "identity": { "name": "Previous Song" },
                            "creators": [{ "entity": { "identity": { "name": "Prev Artist" } } }],
                            "parent": { "entity": { "identity": { "name": "Prev Album" } } },
                            "playback": { "duration_ms": 185400 }
                        }
                    }
                }
            ],
            "upcoming": [
                {
                    "uid": "up-1",
                    "source": "queue",
                    "item": {
                        "uri": "spotify:track:up111",
                        "decorations": {
                            "identity": { "name": "Queued Track" },
                            "creators": [{ "entity": { "name": "Manual Queue Artist" } }],
                            "parent": { "entity": { "name": "Queue Album" } },
                            "playback": { "duration_ms": 210000 }
                        }
                    }
                },
                {
                    "uid": "delim",
                    "source": "context",
                    "item": { "uri": "spotify:delimiter" }
                },
                {
                    "uid": "up-2",
                    "source": "context",
                    "item": {
                        "uri": "spotify:track:up222",
                        "decorations": {
                            "identity": { "name": "Context Track" },
                            "creators": [{ "entity": { "identity": { "name": "Band" } } }],
                            "playback": { "duration_ms": 150000 }
                        }
                    }
                },
                {
                    "uid": "up-3",
                    "source": "autoplay",
                    "item": {
                        "uri": "spotify:track:up333",
                        "name": "Autoplay Rec"
                    }
                }
            ]
        }"#,
    )
    .expect("parse queue_changed");

    match queue_ev {
        SoloistEvent::QueueChanged { previous, upcoming } => {
            assert_eq!(previous.len(), 1);
            assert_eq!(previous[0].uid, "prev-1");
            assert_eq!(previous[0].source, "context");
            let prev_tr = previous[0].to_track();
            assert_eq!(prev_tr.id, "spotify:track:prev111");
            assert_eq!(prev_tr.title, "Previous Song");
            assert_eq!(prev_tr.artist, "Prev Artist");
            assert_eq!(prev_tr.album, "Prev Album");
            assert_eq!(prev_tr.duration_secs, Some(185));
            assert_eq!(prev_tr.provider, ProviderId::Spotify);

            assert_eq!(upcoming.len(), 3);
            assert_eq!(upcoming[0].source, "queue");
            assert_eq!(upcoming[1].source, "context");
            assert_eq!(upcoming[2].source, "autoplay");
            let up0 = upcoming[0].to_track();
            assert_eq!(up0.title, "Queued Track");
            assert_eq!(up0.duration_secs, Some(210));
            assert!(matches!(
                up0.source,
                TrackSource::RemoteUri {
                    provider: ProviderId::Spotify,
                    ref uri
                } if uri == "spotify:track:up111"
            ));
            let up2 = upcoming[2].to_track();
            assert_eq!(up2.title, "Autoplay Rec");
            assert_eq!(up2.duration_secs, None);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Missing or null previous/upcoming arrays still parse cleanly to empty vecs
    assert_eq!(
        parse_event_json(r#"{"type":"queue_changed","previous":null}"#).unwrap(),
        SoloistEvent::QueueChanged {
            previous: Vec::new(),
            upcoming: Vec::new(),
        }
    );
}

#[test]
fn soloist_smart_shuffle_context_enhancement_and_three_state_repeat() {
    // PlaybackState with Smart Shuffle RECOMMENDATION
    match parse_event_json(
        r#"{
            "type": "playback_state",
            "status": "playing",
            "options": {
                "shuffle": true,
                "repeat": "off",
                "modes": { "context_enhancement": "RECOMMENDATION" }
            }
        }"#,
    )
    .unwrap()
    {
        SoloistEvent::PlaybackState {
            shuffle,
            smart_shuffle,
            repeat_context,
            repeat_track,
            ..
        } => {
            assert_eq!(shuffle, Some(true));
            assert_eq!(smart_shuffle, Some(true));
            assert_eq!(repeat_context, Some(false));
            assert_eq!(repeat_track, Some(false));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // PlaybackState with explicit NONE enhancement
    match parse_event_json(
        r#"{
            "type": "playback_state",
            "status": "paused",
            "options": {
                "shuffle": true,
                "repeat": "context",
                "modes": { "context_enhancement": "NONE" }
            }
        }"#,
    )
    .unwrap()
    {
        SoloistEvent::PlaybackState {
            shuffle,
            smart_shuffle,
            ..
        } => {
            assert_eq!(shuffle, Some(true));
            assert_eq!(smart_shuffle, Some(false));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // OptionsChanged with RECOMMENDATION vs NONE
    assert_eq!(
        parse_event_json(
            r#"{"type":"options_changed","options":{"shuffle":true,"repeat":"off","modes":{"context_enhancement":"RECOMMENDATION"}}}"#
        )
        .unwrap(),
        SoloistEvent::OptionsChanged {
            shuffle: true,
            smart_shuffle: Some(true),
            repeat_context: false,
            repeat_track: false,
        }
    );
    assert_eq!(
        parse_event_json(
            r#"{"type":"options_changed","options":{"shuffle":true,"repeat":"context","modes":{"context_enhancement":"NONE"}}}"#
        )
        .unwrap(),
        SoloistEvent::OptionsChanged {
            shuffle: true,
            smart_shuffle: Some(false),
            repeat_context: true,
            repeat_track: false,
        }
    );

    // 3-state Repeat command ordering for Soloist
    // Track repeat must NOT send SetRepeatContext(false) after SetRepeatTrack(true)
    assert_eq!(
        repeat_commands_for_soloist(false, true),
        vec![SoloistWsCmd::SetRepeatTrack(true)]
    );
    assert_eq!(
        repeat_commands_for_soloist(true, true),
        vec![SoloistWsCmd::SetRepeatTrack(true)]
    );
    assert_eq!(
        repeat_commands_for_soloist(true, false),
        vec![
            SoloistWsCmd::SetRepeatTrack(false),
            SoloistWsCmd::SetRepeatContext(true),
        ]
    );
    assert_eq!(
        repeat_commands_for_soloist(false, false),
        vec![
            SoloistWsCmd::SetRepeatTrack(false),
            SoloistWsCmd::SetRepeatContext(false),
        ]
    );

    let rt_json: serde_json::Value =
        serde_json::from_str(&build_command_json(&SoloistWsCmd::SetRepeatTrack(true))).unwrap();
    assert_eq!(rt_json["command"], "set_repeat_track");
    assert_eq!(rt_json["enabled"], true);
    let rc_json: serde_json::Value =
        serde_json::from_str(&build_command_json(&SoloistWsCmd::SetRepeatContext(true))).unwrap();
    assert_eq!(rc_json["command"], "set_repeat_context");
    assert_eq!(rc_json["enabled"], true);
}

fn read_proto_varint(bytes: &[u8], pos: &mut usize) -> u64 {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let b = bytes[*pos];
        *pos += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    result
}

#[test]
fn spclient_liked_collection_write_and_playlist_changes_builders() {
    // 1. collection2v2.WriteRequest protobuf wire encoding (save + remove)
    let add_bytes = encode_collection_write_request(
        "alice",
        "collection",
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
        1_700_000_123,
        false,
        "astoria-123",
    );
    let mut pos = 0usize;
    let mut username = String::new();
    let mut set_name = String::new();
    let mut item_buf = Vec::new();
    let mut client_id = String::new();
    while pos < add_bytes.len() {
        let key = read_proto_varint(&add_bytes, &mut pos);
        let field = key >> 3;
        let wire = key & 7;
        assert_eq!(wire, 2);
        let len = read_proto_varint(&add_bytes, &mut pos) as usize;
        let slice = &add_bytes[pos..pos + len];
        pos += len;
        match field {
            1 => username = std::str::from_utf8(slice).unwrap().to_string(),
            2 => set_name = std::str::from_utf8(slice).unwrap().to_string(),
            3 => item_buf = slice.to_vec(),
            4 => client_id = std::str::from_utf8(slice).unwrap().to_string(),
            other => panic!("unexpected WriteRequest field {other}"),
        }
    }
    assert_eq!(username, "alice");
    assert_eq!(set_name, "collection");
    assert_eq!(client_id, "astoria-123");

    let mut ipos = 0usize;
    let mut item_uri = String::new();
    let mut added_at = 0u64;
    let mut is_removed = false;
    while ipos < item_buf.len() {
        let key = read_proto_varint(&item_buf, &mut ipos);
        let field = key >> 3;
        let wire = key & 7;
        match (field, wire) {
            (1, 2) => {
                let len = read_proto_varint(&item_buf, &mut ipos) as usize;
                item_uri = std::str::from_utf8(&item_buf[ipos..ipos + len])
                    .unwrap()
                    .to_string();
                ipos += len;
            }
            (2, 0) => added_at = read_proto_varint(&item_buf, &mut ipos),
            (3, 0) => is_removed = read_proto_varint(&item_buf, &mut ipos) != 0,
            other => panic!("unexpected CollectionItem field/wire {other:?}"),
        }
    }
    assert_eq!(item_uri, "spotify:track:4cOdK2wGLETKBW3PvgPWqT");
    assert_eq!(added_at, 1_700_000_123);
    assert!(!is_removed);

    let rem_bytes = encode_collection_write_request(
        "alice",
        "collection",
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
        1_700_000_200,
        true,
        "astoria-124",
    );
    // Field 3 (is_removed = true -> tag 0x18, val 0x01) must appear inside the embedded item
    assert!(rem_bytes.windows(2).any(|w| w == [0x18, 0x01]));
    assert_eq!(
        COLLECTION_V2_PROTO_MIME,
        "application/vnd.collection-v2.spotify.proto"
    );
    let hex_id = format_collection_update_id(0x0123_4567_89ab_cdef);
    assert_eq!(hex_id, "0123456789abcdef");
    assert_eq!(format_collection_update_id(42).len(), 16);

    // 2. Playlist ID normalization and validation
    assert_eq!(
        normalize_playlist_id("37i9dQZF1DXcBWIGoYBM5M"),
        Some("37i9dQZF1DXcBWIGoYBM5M".to_string())
    );
    assert_eq!(
        normalize_playlist_id("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"),
        Some("37i9dQZF1DXcBWIGoYBM5M".to_string())
    );
    assert_eq!(
        normalize_playlist_id("spotify:user:alice:playlist:5ABHKGoOzxkaa28ttQV9sE?si=abc"),
        Some("5ABHKGoOzxkaa28ttQV9sE".to_string())
    );
    assert_eq!(normalize_playlist_id("spotify:track:111"), None);
    assert_eq!(normalize_playlist_id("../evil"), None);
    assert_eq!(normalize_playlist_id("   "), None);

    // 3. playlist4_external::ListChanges add & remove protobuf builders
    let rev = [0x01u8, 0x02, 0x03, 0x04];
    let add_changes = build_playlist_add_changes(
        Some(&rev),
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
        "alice",
        1_700_000_000_000,
    );
    assert_eq!(add_changes.base_revision(), &rev);
    assert!(add_changes.want_resulting_revisions());
    assert_eq!(add_changes.deltas.len(), 1);
    assert_eq!(add_changes.deltas[0].base_version(), &rev);
    assert_eq!(add_changes.deltas[0].info.user(), "alice");
    assert_eq!(add_changes.deltas[0].info.timestamp(), 1_700_000_000_000);
    assert_eq!(add_changes.deltas[0].ops.len(), 1);
    assert_eq!(add_changes.deltas[0].ops[0].kind(), playlist_op::Kind::ADD);
    assert!(add_changes.deltas[0].ops[0].add.add_last());
    assert_eq!(
        add_changes.deltas[0].ops[0].add.items[0].uri(),
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT"
    );

    let rem_changes = build_playlist_remove_changes(
        Some(&rev),
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
        "alice",
        1_700_000_000_500,
    );
    assert_eq!(rem_changes.base_revision(), &rev);
    assert!(rem_changes.want_resulting_revisions());
    assert_eq!(rem_changes.deltas.len(), 1);
    assert_eq!(rem_changes.deltas[0].ops[0].kind(), playlist_op::Kind::REM);
    assert!(rem_changes.deltas[0].ops[0].rem.items_as_key());
    assert_eq!(
        rem_changes.deltas[0].ops[0].rem.items[0].uri(),
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT"
    );
}

#[test]
fn soloist_pid_file_write_read_and_attach_probe() {
    let unique = format!(
        "astoria_soloist_pid_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let tmp_guard = TempDirGuard(std::env::temp_dir().join(unique));
    let dir = &tmp_guard.0;

    assert_eq!(read_soloist_pid(dir), None);
    assert!(write_soloist_pid(dir, 0).is_err());

    write_soloist_pid(dir, 42424).expect("write soloist pid");
    assert_eq!(read_soloist_pid(dir), Some(42424));

    write_soloist_pid(dir, 51515).expect("overwrite soloist pid");
    assert_eq!(read_soloist_pid(dir), Some(51515));

    std::fs::write(dir.join(SOLOIST_PID_FILE), "0\n").unwrap();
    assert_eq!(read_soloist_pid(dir), None);

    std::fs::write(dir.join(SOLOIST_PID_FILE), "not-a-pid\n").unwrap();
    assert_eq!(read_soloist_pid(dir), None);

    // Unreachable loopback port in isolated temp dir returns None cleanly from attach probe
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    std::fs::write(dir.join(WS_ADDR_FILE), "127.0.0.1\n").unwrap();
    std::fs::write(dir.join(WS_PORT_FILE), format!("{dead_port}\n")).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (ev_tx, _ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let attached = rt.block_on(RunningSoloist::try_attach_existing_in_dir(dir, ev_tx));
    assert!(attached.is_none());
}

#[test]
fn soloist_stop_vs_pause_state_resolution_and_atomic_shuffle_mode() {
    // Explicit Stop latch keeps Stopped @ 0.0 when Soloist echoes Paused/Stopped
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Paused, 42.5, true),
        (PlayState::Stopped, 0.0, true)
    );
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Paused, 0.0, true),
        (PlayState::Stopped, 0.0, true)
    );
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Stopped, 12.0, true),
        (PlayState::Stopped, 0.0, true)
    );
    // Resuming playback clears Stop latch
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Playing, 0.15, true),
        (PlayState::Playing, 0.15, false)
    );

    // Pause (latch false) preserves exact playhead position
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Paused, 83.25, false),
        (PlayState::Paused, 83.25, false)
    );
    assert_eq!(
        resolve_soloist_playback_state(PlayState::Playing, f64::NAN, false),
        (PlayState::Playing, 0.0, false)
    );

    // Atomic 3-state shuffle mode updates (Off -> On -> Smart -> Off)
    let mut snap = SpotifySnapshot::default();
    snap.autoplay_enabled = false;
    apply_shuffle_mode_to_snapshot(&mut snap, true, false);
    assert!(snap.shuffle);
    assert!(!snap.smart_shuffle);
    assert!(!snap.autoplay_enabled);

    apply_shuffle_mode_to_snapshot(&mut snap, true, true);
    assert!(snap.shuffle);
    assert!(snap.smart_shuffle);
    assert!(snap.autoplay_enabled);

    apply_shuffle_mode_to_snapshot(&mut snap, false, false);
    assert!(!snap.shuffle);
    assert!(!snap.smart_shuffle);

    // Smart=true implies shuffle=true even if shuffle param was false
    apply_shuffle_mode_to_snapshot(&mut snap, false, true);
    assert!(snap.shuffle);
    assert!(snap.smart_shuffle);
}

#[test]
fn soloist_dj_context_uri_parsing_and_snapshot_defaults() {
    assert_eq!(SPOTIFY_DJ_URI, "spotify:playlist:37i9dQZF1EYkqdzj48dyYq");

    let mut snap = SpotifySnapshot::default();
    assert_eq!(snap.context_uri, None);
    assert!(!snap.is_dj_active);

    // (a) playback_state with Spotify AI DJ context URI -> Some(Some(SPOTIFY_DJ_URI))
    let dj_payload = format!(
        r#"{{
            "type": "playback_state",
            "status": "playing",
            "is_active": true,
            "context": {{ "uri": "{SPOTIFY_DJ_URI}" }}
        }}"#
    );
    match parse_event_json(&dj_payload).expect("parse DJ playback_state") {
        SoloistEvent::PlaybackState {
            play_state,
            context_uri,
            ..
        } => {
            assert_eq!(play_state, PlayState::Playing);
            assert_eq!(context_uri, Some(Some(SPOTIFY_DJ_URI.to_string())));
            apply_context_uri_update(&mut snap, context_uri);
            assert_eq!(snap.context_uri.as_deref(), Some(SPOTIFY_DJ_URI));
            assert!(snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // (b) Omitted "context" key in partial playback_changed -> None (preserves DJ state!)
    match parse_event_json(r#"{"type":"playback_changed","status":"playing","volume":80}"#)
        .expect("parse omitted context")
    {
        SoloistEvent::PlaybackState { context_uri, .. } => {
            assert_eq!(context_uri, None);
            apply_context_uri_update(&mut snap, context_uri);
            assert_eq!(snap.context_uri.as_deref(), Some(SPOTIFY_DJ_URI));
            assert!(snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // (c) Explicit "context": null -> Some(None) (clears DJ state!)
    match parse_event_json(
        r#"{"type":"playback_changed","status":"paused","context":null}"#,
    )
    .expect("parse null context")
    {
        SoloistEvent::PlaybackState { context_uri, .. } => {
            assert_eq!(context_uri, Some(None));
            apply_context_uri_update(&mut snap, context_uri);
            assert_eq!(snap.context_uri, None);
            assert!(!snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Top-level "context_uri" fallback when "context" key is absent
    let flat_dj_payload = format!(
        r#"{{"type":"playback_changed","status":"playing","context_uri":"{SPOTIFY_DJ_URI}"}}"#
    );
    match parse_event_json(&flat_dj_payload).expect("parse top-level context_uri") {
        SoloistEvent::PlaybackState { context_uri, .. } => {
            assert_eq!(context_uri, Some(Some(SPOTIFY_DJ_URI.to_string())));
            apply_context_uri_update(&mut snap, context_uri);
            assert!(snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Blank context.uri explicitly clears context -> Some(None)
    match parse_event_json(
        r#"{"type":"playback_changed","status":"paused","context":{"uri":"   "}}"#,
    )
    .expect("parse blank context uri")
    {
        SoloistEvent::PlaybackState { context_uri, .. } => {
            assert_eq!(context_uri, Some(None));
            apply_context_uri_update(&mut snap, context_uri);
            assert_eq!(snap.context_uri, None);
            assert!(!snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // playback_changed with non-DJ album context URI -> Some(Some(album)) and is_dj_active=false
    match parse_event_json(
        r#"{
            "type": "playback_changed",
            "status": "playing",
            "context": { "uri": "spotify:album:4aawyAB9vmqN3uQ7FjRGTy" }
        }"#,
    )
    .expect("parse album context playback_changed")
    {
        SoloistEvent::PlaybackState { context_uri, .. } => {
            assert_eq!(
                context_uri,
                Some(Some("spotify:album:4aawyAB9vmqN3uQ7FjRGTy".to_string()))
            );
            apply_context_uri_update(&mut snap, context_uri);
            assert_eq!(
                snap.context_uri.as_deref(),
                Some("spotify:album:4aawyAB9vmqN3uQ7FjRGTy")
            );
            assert!(!snap.is_dj_active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Command JSON for starting DJ context on Soloist
    let dj_cmd: serde_json::Value = serde_json::from_str(&build_command_json(
        &SoloistWsCmd::Play {
            uri: Some(SPOTIFY_DJ_URI.to_string()),
        },
    ))
    .unwrap();
    assert_eq!(dj_cmd["type"], "command");
    assert_eq!(dj_cmd["command"], "play");
    assert_eq!(dj_cmd["uri"], SPOTIFY_DJ_URI);
}

#[test]
fn soloist_attach_rejects_raw_tcp_and_accepts_real_websocket() {
    let unique = format!(
        "astoria_soloist_ws_attach_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let tmp_guard = TempDirGuard(std::env::temp_dir().join(unique));
    let dir = &tmp_guard.0;
    std::fs::create_dir_all(dir).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        // 1. Plain raw TCP listener that accepts and never performs a WebSocket handshake
        let raw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raw_port = raw_listener.local_addr().unwrap().port();
        let raw_task = tokio::spawn(async move {
            if let Ok((_sock, _)) = raw_listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        std::fs::write(dir.join(WS_ADDR_FILE), "127.0.0.1\n").unwrap();
        std::fs::write(dir.join(WS_PORT_FILE), format!("{raw_port}\n")).unwrap();
        let (ev_tx, _ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let raw_res = RunningSoloist::try_attach_existing_in_dir(dir, ev_tx).await;
        assert!(
            raw_res.is_none(),
            "plain TCP socket without WebSocket handshake must not attach"
        );
        raw_task.abort();

        // 2. Non-WebSocket HTTP server returning 200 OK instead of 101 Switching Protocols
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http_listener.local_addr().unwrap().port();
        let http_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut sock, _)) = http_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                    .await;
            }
        });
        std::fs::write(dir.join(WS_PORT_FILE), format!("{http_port}\n")).unwrap();
        let (ev_tx2, _ev_rx2) = tokio::sync::mpsc::unbounded_channel();
        let http_res = RunningSoloist::try_attach_existing_in_dir(dir, ev_tx2).await;
        assert!(
            http_res.is_none(),
            "plain HTTP 200 endpoint must not falsely attach"
        );
        http_task.abort();

        // 3. Real WebSocket server attaches over a single connection and receives initial commands
        let ws_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_port = ws_listener.local_addr().unwrap().port();
        let accept_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accept_count_srv = Arc::clone(&accept_count);
        let (srv_cmd_tx, mut srv_cmd_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let ws_task = tokio::spawn(async move {
            while let Ok((stream, _)) = ws_listener.accept().await {
                accept_count_srv.fetch_add(1, Ordering::SeqCst);
                let tx = srv_cmd_tx.clone();
                tokio::spawn(async move {
                    if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                        while let Some(Ok(msg)) = ws.next().await {
                            if let tokio_tungstenite::tungstenite::Message::Text(txt) = msg {
                                let _ = tx.send(txt.to_string());
                            }
                        }
                    }
                });
            }
        });
        std::fs::write(dir.join(WS_PORT_FILE), format!("{ws_port}\n")).unwrap();
        let (ev_tx3, mut ev_rx3) = tokio::sync::mpsc::unbounded_channel();
        let attached = RunningSoloist::try_attach_existing_in_dir(dir, ev_tx3)
            .await
            .expect("real WebSocket server must attach cleanly");
        assert!(attached.is_attached());

        let first_msg = tokio::time::timeout(Duration::from_secs(1), ev_rx3.recv())
            .await
            .expect("wait for Connected event")
            .expect("channel open");
        assert!(matches!(first_msg, SoloistDriverMsg::Connected));

        let mut received_cmds = Vec::new();
        for _ in 0..3 {
            let txt = tokio::time::timeout(Duration::from_secs(1), srv_cmd_rx.recv())
                .await
                .expect("wait for initial command")
                .expect("server cmd channel open");
            let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
            received_cmds.push(v["command"].as_str().unwrap_or("").to_string());
        }
        assert_eq!(
            received_cmds,
            vec!["get_auth_state", "get_state", "get_queue"]
        );
        assert_eq!(
            accept_count.load(Ordering::SeqCst),
            1,
            "attach must reuse the handshaked WS stream without double-connecting"
        );

        attached.detach_keep_running();
        ws_task.abort();
    });
}

#[test]
fn track_id_extraction_and_synced_lyrics_parsing() {
    use astoria_spotify::{
        active_lyric_line_index, extract_spotify_track_id, parse_spotify_lyrics_json,
    };

    assert_eq!(
        extract_spotify_track_id("spotify:track:4cOdK2wGLETKBW3PvgPWqT"),
        Some("4cOdK2wGLETKBW3PvgPWqT")
    );
    assert_eq!(
        extract_spotify_track_id("4cOdK2wGLETKBW3PvgPWqT"),
        Some("4cOdK2wGLETKBW3PvgPWqT")
    );
    assert_eq!(extract_spotify_track_id("spotify:playlist:37i9dQZF1EYkqdzj48dyYq"), None);
    assert_eq!(extract_spotify_track_id("spotify:track:short"), None);

    let json = br#"{
        "lyrics": {
            "syncType": "LINE_SYNCED",
            "lines": [
                { "startTimeMs": "1200", "words": "First line" },
                { "startTimeMs": "5400", "words": "Second line" },
                { "startTimeMs": 9800, "words": "Third line" }
            ]
        }
    }"#;
    let (synced, lines) = parse_spotify_lyrics_json(json).expect("valid synced lyrics");
    assert!(synced);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].start_time_ms, 1200);
    assert_eq!(lines[1].words, "Second line");
    assert_eq!(active_lyric_line_index(&lines, true, 500), None);
    assert_eq!(active_lyric_line_index(&lines, true, 1200), Some(0));
    assert_eq!(active_lyric_line_index(&lines, true, 7000), Some(1));
    assert_eq!(active_lyric_line_index(&lines, true, 15000), Some(2));
    assert_eq!(active_lyric_line_index(&lines, false, 7000), None);
}

#[test]
fn connect_context_track_playback_radio_list_and_official_dj_signals() {
    use astoria_spotify::{
        build_connect_context_play_track_cmd, build_connect_track_list_play_cmd,
        order_dj_signal_candidates, parse_connect_cluster_with_signals,
    };

    let ctx_cmd = build_connect_context_play_track_cmd(
        "spotify:user:alice:collection",
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
    );
    assert_eq!(ctx_cmd["endpoint"], "play");
    assert_eq!(ctx_cmd["context"]["uri"], "spotify:user:alice:collection");
    assert_eq!(
        ctx_cmd["options"]["skip_to"]["track_uri"],
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT"
    );

    let list_cmd = build_connect_track_list_play_cmd(
        "spotify:station:track:abc",
        &[
            "spotify:track:111".to_string(),
            "spotify:track:222".to_string(),
        ],
        "spotify:track:222",
    );
    assert_eq!(list_cmd["endpoint"], "play");
    assert_eq!(list_cmd["context"]["pages"][0]["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(list_cmd["options"]["skip_to"]["track_uri"], "spotify:track:222");

    let cluster = r#"{
        "active_device_id": "dev_soloist",
        "devices": {
            "dev_soloist": {
                "device_id": "dev_soloist",
                "name": "Astoria",
                "device_type": "COMPUTER",
                "volume": 65535,
                "can_play": true
            }
        },
        "player_state": {
            "signals": ["fade", "dj-switch-set", "jump"]
        }
    }"#;
    let (devices, active_id, signals) =
        parse_connect_cluster_with_signals(cluster).expect("cluster with signals");
    assert_eq!(active_id.as_deref(), Some("dev_soloist"));
    assert_eq!(devices.len(), 1);
    assert_eq!(signals, vec!["fade", "dj-switch-set", "jump"]);

    let ordered = order_dj_signal_candidates(&signals);
    assert_eq!(ordered, vec!["dj-switch-set", "jump", "fade"]);
    assert_eq!(order_dj_signal_candidates(&[]), vec!["jump", "dj-next-set"]);
}

#[test]
fn personalized_radio_playlist_steering_chips_tsv_cache_pagination_and_play_origin() {
    use std::collections::HashMap;
    use astoria_spotify::{
        build_connect_context_play_cmd, build_connect_context_play_track_cmd,
        build_connect_track_list_play_cmd, extract_context_page_uris_and_next,
        extract_radio_playlist_uri, parse_radio_playlist_content, parse_track_meta_tsv,
        prepend_seed_uri_dedup, serialize_track_meta_tsv, CachedTrackMeta, SpotifyRadioChip,
    };
    use librespot_protocol::playlist4_external::{
        FormatListAttribute, Item as PlaylistItem, SelectedListContent,
    };
    use librespot_protocol::signal_model::Signal as PlaylistSignal;

    // 1. Official PlayCommand includes required play_origin, options, and logging_params
    let ctx_only = build_connect_context_play_cmd("spotify:user:alice:collection");
    assert_eq!(ctx_only["play_origin"]["feature_identifier"], "astoria");
    assert_eq!(ctx_only["play_origin"]["view_uri"], "spotify:user:alice:collection");
    assert!(ctx_only["options"].is_object());
    assert!(ctx_only["logging_params"]["command_id"].is_string());

    let ctx_trk = build_connect_context_play_track_cmd(
        "spotify:user:alice:collection",
        "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
    );
    assert_eq!(ctx_trk["play_origin"]["feature_identifier"], "astoria");
    assert!(ctx_trk["logging_params"]["command_initiated_time"].is_i64());

    let trk_list = build_connect_track_list_play_cmd(
        "spotify:playlist:37i9dQZF1E8ABC",
        &["spotify:track:seed111".to_string()],
        "spotify:track:seed111",
    );
    assert_eq!(trk_list["play_origin"]["view_uri"], "spotify:playlist:37i9dQZF1E8ABC");
    assert!(trk_list["logging_params"]["command_id"].is_string());

    // 2. extract_radio_playlist_uri parses real /inspiredby-mix/v2/seed_to_playlist payload
    let seed_resp = br#"{
        "total": 1,
        "mediaItems": [{ "uri": "spotify:playlist:37i9dQZF1E87X2abcDEF12" }]
    }"#;
    assert_eq!(
        extract_radio_playlist_uri(seed_resp).as_deref(),
        Some("spotify:playlist:37i9dQZF1E87X2abcDEF12")
    );
    assert_eq!(extract_radio_playlist_uri(br#"{"mediaItems":[]}"#), None);

    // 3. extract_context_page_uris_and_next parses unlimited collection pagination pages
    let page_json = br#"{
        "tracks": [
            { "uri": "spotify:track:4cOdK2wGLETKBW3PvgPWqT" },
            { "uri": "spotify:episode:ignored123" },
            { "uri": "spotify:track:1111111111111111111111" }
        ],
        "next_page_url": "hm://context-resolve/v1/next?page=2"
    }"#;
    let (page_uris, next_url) = extract_context_page_uris_and_next(page_json);
    assert_eq!(
        page_uris,
        vec![
            "spotify:track:4cOdK2wGLETKBW3PvgPWqT".to_string(),
            "spotify:track:1111111111111111111111".to_string()
        ]
    );
    assert_eq!(next_url.as_deref(), Some("hm://context-resolve/v1/next?page=2"));

    // 4. parse_radio_playlist_content decodes SelectedListContent steering signals & selected state
    let mut slc = SelectedListContent::new();
    slc.set_revision(vec![1, 2, 3, 4]);
    {
        let attrs = slc.attributes.mut_or_insert_default();
        attrs.set_name("Never Gonna Give You Up Radio".to_string());
        for (k, v) in [
            ("session_control_display.displayName.unpersonalized_fresh", "Make it non-personalized"),
            ("session_control_display.displayName.more_discovery", "More discovery tracks"),
            ("session_control_display.displayName.bedroom_pop:nl_genre", "Lean into bedroom pop"),
            ("session_control.selected_signals", "session_control_display$abc$more_discovery"),
        ] {
            let mut fa = FormatListAttribute::new();
            fa.set_key(k.to_string());
            fa.set_value(v.to_string());
            attrs.format_attributes.push(fa);
        }
    }
    {
        let contents = slc.contents.mut_or_insert_default();
        for u in ["spotify:track:r1", "spotify:track:r2"] {
            let mut it = PlaylistItem::new();
            it.set_uri(u.to_string());
            contents.items.push(it);
        }
        for sig_id in [
            "session_control_display$abc$unpersonalized_fresh",
            "session_control_display$abc$more_discovery",
            "session_control_display$abc$bedroom_pop:nl_genre",
            "session-control-reset",
        ] {
            let mut s = PlaylistSignal::new();
            s.identifier = sig_id.to_string();
            contents.available_signals.push(s);
        }
    }
    let parsed = parse_radio_playlist_content(&slc);
    assert_eq!(parsed.title.as_deref(), Some("Never Gonna Give You Up Radio"));
    assert_eq!(parsed.revision, vec![1, 2, 3, 4]);
    assert_eq!(parsed.track_uris, vec!["spotify:track:r1", "spotify:track:r2"]);
    assert!(parsed.has_reset);
    assert_eq!(
        parsed.chips,
        vec![
            SpotifyRadioChip {
                signal_id: "session_control_display$abc$unpersonalized_fresh".to_string(),
                label: "Make it non-personalized".to_string(),
                selected: false,
            },
            SpotifyRadioChip {
                signal_id: "session_control_display$abc$more_discovery".to_string(),
                label: "More discovery tracks".to_string(),
                selected: true,
            },
            SpotifyRadioChip {
                signal_id: "session_control_display$abc$bedroom_pop:nl_genre".to_string(),
                label: "Lean into bedroom pop".to_string(),
                selected: false,
            },
        ]
    );

    // 5. Seed song is always prepended at #1 and deduplicated
    let with_seed = prepend_seed_uri_dedup(
        Some("spotify:track:seed"),
        vec![
            "spotify:track:r1".to_string(),
            "spotify:track:seed".to_string(),
            "spotify:track:r2".to_string(),
            "spotify:track:r1".to_string(),
        ],
    );
    assert_eq!(
        with_seed,
        vec![
            "spotify:track:seed".to_string(),
            "spotify:track:r1".to_string(),
            "spotify:track:r2".to_string(),
        ]
    );

    // 6. TSV metadata cache roundtrips UTF-8 and sanitizes embedded tabs/newlines
    let mut cache_map = HashMap::new();
    cache_map.insert(
        "4cOdK2wGLETKBW3PvgPWqT".to_string(),
        CachedTrackMeta {
            title: "Track\tWith\nBreaks".to_string(),
            artist: "Bj\u{00F6}rk".to_string(),
            album: "Album\rName".to_string(),
            duration_secs: 213,
        },
    );
    let tsv = serialize_track_meta_tsv(&cache_map);
    let parsed_cache = parse_track_meta_tsv(&tsv);
    let got = parsed_cache.get("4cOdK2wGLETKBW3PvgPWqT").expect("cached entry");
    assert_eq!(got.title, "Track With Breaks");
    assert_eq!(got.artist, "Bj\u{00F6}rk");
    assert_eq!(got.album, "Album Name");
    assert_eq!(got.duration_secs, 213);
}

#[test]
fn enriched_connect_cluster_devices_volume_scaling_and_from_candidates() {
    let cluster = r#"{
        "active_device_id": "dev_soloist",
        "devices": {
            "dev_soloist": {
                "device_id": "dev_soloist",
                "name": "Astoria",
                "device_type": "COMPUTER",
                "volume": 65535,
                "can_play": true,
                "is_social_connect": true,
                "brand": "Spotify",
                "model": "Soloist",
                "audio_output_device_info": {
                    "audio_output_device_type": "LINE_OUT",
                    "device_name": "Wired Connection"
                }
            },
            "dev_nested": {
                "device_info": {
                    "device_id": "dev_nested",
                    "name": "Living Room Receiver",
                    "device_type": "AVR",
                    "volume": 32768,
                    "can_play": true,
                    "is_social_connect": false,
                    "brand": "Denon",
                    "model": "AVR-X3800H",
                    "audio_output_device_info": {
                        "device_name": "HDMI eARC"
                    }
                }
            },
            "dev_blank_meta": {
                "device_id": "dev_blank_meta",
                "name": "Phone",
                "device_type": "SMARTPHONE",
                "volume": 0,
                "can_play": true,
                "brand": "   ",
                "model": "",
                "audio_output_device_info": { "device_name": "  " }
            }
        }
    }"#;

    let (devices, active_id, _signals) =
        parse_connect_cluster_with_signals(cluster).expect("parse enriched cluster");
    assert_eq!(active_id.as_deref(), Some("dev_soloist"));
    assert_eq!(devices.len(), 3);

    assert_eq!(devices[0].id, "dev_soloist");
    assert!(devices[0].is_active);
    assert!(devices[0].is_social_connect);
    assert_eq!(devices[0].audio_output_name.as_deref(), Some("Wired Connection"));
    assert_eq!(devices[0].brand.as_deref(), Some("Spotify"));
    assert_eq!(devices[0].model.as_deref(), Some("Soloist"));
    assert_eq!(devices[0].volume_percent, Some(100));

    assert_eq!(devices[1].id, "dev_nested");
    assert!(!devices[1].is_active);
    assert!(!devices[1].is_social_connect);
    assert_eq!(devices[1].audio_output_name.as_deref(), Some("HDMI eARC"));
    assert_eq!(devices[1].brand.as_deref(), Some("Denon"));
    assert_eq!(devices[1].model.as_deref(), Some("AVR-X3800H"));
    assert_eq!(devices[1].volume_percent, Some(50));

    assert_eq!(devices[2].id, "dev_blank_meta");
    assert_eq!(devices[2].audio_output_name, None);
    assert_eq!(devices[2].brand, None);
    assert_eq!(devices[2].model, None);
    assert_eq!(devices[2].volume_percent, Some(0));

    // Volume percent -> Connect u16 scaling
    assert_eq!(volume_pct_to_connect_u16(0), 0);
    assert_eq!(volume_pct_to_connect_u16(50), 32768);
    assert_eq!(volume_pct_to_connect_u16(100), 65535);
    assert_eq!(volume_pct_to_connect_u16(200), 65535);

    // Resilient from-device selection when Soloist owns Connect (local librespot device unregistered)
    let cands_with_active = connect_from_device_candidates(
        Some("dev_soloist"),
        "dev_nested",
        "unreg_local",
        false,
        &devices,
    );
    assert_eq!(
        cands_with_active,
        vec![
            "dev_soloist".to_string(),
            "dev_nested".to_string(),
            "unreg_local".to_string()
        ]
    );

    // When stale unregistered active_device_id is supplied, skip it ahead of real cluster devices
    let cands_stale_active = connect_from_device_candidates(
        Some("stale_unregistered"),
        "dev_nested",
        "unreg_local",
        false,
        &devices,
    );
    assert_eq!(
        cands_stale_active,
        vec![
            "dev_soloist".to_string(),
            "dev_nested".to_string(),
            "unreg_local".to_string()
        ]
    );

    // When no device is active and local is unregistered, target self-fallback comes before unregistered local
    let inactive_devices: Vec<SpotifyDevice> = devices
        .iter()
        .cloned()
        .map(|mut d| {
            d.is_active = false;
            d
        })
        .collect();
    let cands_no_active = connect_from_device_candidates(
        None,
        "dev_nested",
        "unreg_local",
        false,
        &inactive_devices,
    );
    assert_eq!(
        cands_no_active,
        vec![
            "dev_nested".to_string(),
            "dev_soloist".to_string(),
            "unreg_local".to_string()
        ]
    );
}

#[test]
fn spotify_jam_json_parsing_invite_tokens_and_shareable_urls() {
    // 1. Shareable URL normalization upgrades hm://, spotify:, and missing URLs
    assert_eq!(
        format_shareable_jam_url("TokAbc123456", Some("hm://social-connect/v2/sessions/join/TokAbc123456")),
        "https://open.spotify.com/socialsession/TokAbc123456"
    );
    assert_eq!(
        format_shareable_jam_url("TokAbc123456", None),
        "https://open.spotify.com/socialsession/TokAbc123456"
    );
    assert_eq!(
        format_shareable_jam_url("TokAbc123456", Some("spotify:socialsession:TokAbc123456")),
        "https://open.spotify.com/socialsession/TokAbc123456"
    );
    assert_eq!(
        format_shareable_jam_url(
            "TokAbc123456",
            Some("https://open.spotify.com/socialsession/TokAbc123456?si=123")
        ),
        "https://open.spotify.com/socialsession/TokAbc123456?si=123"
    );

    // 2. Invite token parsing across all supported link/URI/code formats
    assert_eq!(
        parse_jam_invite_token("https://open.spotify.com/socialsession/AbCdEf123456"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("https://open.spotify.com/intl-en/socialsession/AbCdEf123456?si=xyz&pt=1"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("spotify:socialsession:AbCdEf123456"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("hm://social-connect/v2/sessions/join/AbCdEf123456"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("hm://social-connect/v3/sessions/join/AbCdEf123456?local=1"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("Join my Jam! https://open.spotify.com/socialsession/AbCdEf123456?si=99"),
        Some("AbCdEf123456".to_string())
    );
    assert_eq!(
        parse_jam_invite_token("AbCdEf123456_xyz-99"),
        Some("AbCdEf123456_xyz-99".to_string())
    );

    // Rejects non-Jam URIs, short links (handled async), and junk
    assert_eq!(parse_jam_invite_token("spotify:track:4cOdK2wGLETKBW3PvgPWqT"), None);
    assert_eq!(parse_jam_invite_token("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT"), None);
    assert_eq!(parse_jam_invite_token("https://spotify.link/ShortJam99"), None);
    assert!(is_short_jam_url("https://spotify.link/ShortJam99"));
    assert!(is_short_jam_url("Join here: https://spoti.fi/abc123"));
    assert!(!is_short_jam_url("https://open.spotify.com/socialsession/AbCdEf123456"));
    assert_eq!(parse_jam_invite_token("short"), None);
    assert_eq!(parse_jam_invite_token("   "), None);

    // 3. Parse v2 Jam session JSON (hm:// URL upgraded, host sorted first, deduped members)
    let v2_json: serde_json::Value = serde_json::from_str(
        r#"{
            "session_id": "jam-sess-001",
            "join_session_token": "JoinTok987654",
            "join_session_url": "hm://social-connect/v2/sessions/join/JoinTok987654",
            "join_session_uri": "spotify:socialsession:JoinTok987654",
            "session_owner_id": "host_user",
            "host_active_device_id": "dev_soloist",
            "is_session_owner": true,
            "queue_only_mode": false,
            "session_members": [
                {
                    "id": "mem_zoe",
                    "username": "zoe",
                    "display_name": "Zoe",
                    "image_url": "https://img.example/zoe.jpg"
                },
                {
                    "id": "host_user",
                    "username": "host_user",
                    "display_name": "Alex",
                    "image_url": null
                },
                {
                    "id": "mem_bob",
                    "username": "bob",
                    "display_name": ""
                },
                {
                    "id": "mem_zoe",
                    "username": "zoe",
                    "display_name": "Zoe Duplicate"
                }
            ]
        }"#,
    )
    .unwrap();

    let sess = parse_jam_session_json(&v2_json, Some("host_user")).expect("parse v2 Jam");
    assert_eq!(sess.session_id, "jam-sess-001");
    assert_eq!(sess.join_token, "JoinTok987654");
    assert_eq!(
        sess.share_url,
        "https://open.spotify.com/socialsession/JoinTok987654"
    );
    assert_eq!(
        sess.session_uri.as_deref(),
        Some("spotify:socialsession:JoinTok987654")
    );
    assert_eq!(sess.owner_id, "host_user");
    assert_eq!(sess.host_device_id.as_deref(), Some("dev_soloist"));
    assert!(sess.is_owner);
    assert!(!sess.queue_only_mode);
    assert_eq!(
        sess.members,
        vec![
            SpotifyJamMember {
                id: "host_user".to_string(),
                username: "host_user".to_string(),
                display_name: "Alex".to_string(),
                image_url: None,
                is_owner: true,
            },
            SpotifyJamMember {
                id: "mem_bob".to_string(),
                username: "bob".to_string(),
                display_name: "bob".to_string(),
                image_url: None,
                is_owner: false,
            },
            SpotifyJamMember {
                id: "mem_zoe".to_string(),
                username: "zoe".to_string(),
                display_name: "Zoe".to_string(),
                image_url: Some("https://img.example/zoe.jpg".to_string()),
                is_owner: false,
            },
        ]
    );

    // 4. Parse wrapped v3/camelCase envelope as guest with queue_only_mode enabled
    let v3_wrapped: serde_json::Value = serde_json::from_str(
        r#"{
            "session": {
                "sessionId": "jam-v3-222",
                "joinSessionUri": "spotify:socialsession:V3TokenABCDEF",
                "sessionOwnerId": "dj_host",
                "hostActiveDeviceId": "dev_host",
                "queueOnlyMode": "enabled",
                "sessionMembers": [
                    { "id": "dj_host", "username": "dj_host", "displayName": "DJ Host" },
                    { "id": "guest1", "username": "guest1", "displayName": "Guest One" }
                ]
            }
        }"#,
    )
    .unwrap();
    let guest_sess = parse_jam_session_json(&v3_wrapped, Some("guest1")).expect("parse v3 Jam");
    assert_eq!(guest_sess.session_id, "jam-v3-222");
    assert_eq!(guest_sess.join_token, "V3TokenABCDEF");
    assert_eq!(
        guest_sess.share_url,
        "https://open.spotify.com/socialsession/V3TokenABCDEF"
    );
    assert!(!guest_sess.is_owner);
    assert!(guest_sess.queue_only_mode);
    assert_eq!(guest_sess.members.len(), 2);

    // Host inferred via current_username when is_session_owner is absent
    let host_inferred = parse_jam_session_json(&v3_wrapped, Some("dj_host")).expect("host inferred");
    assert!(host_inferred.is_owner);

    // Empty JSON returns None
    assert_eq!(parse_jam_session_json(&serde_json::json!({}), None), None);
}

#[test]
fn spotify_jam_short_url_redirect_resolution_and_offline_manager_safety() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 2-hop loopback redirect: /short -> /step2 -> https://open.spotify.com/socialsession/RedirectTok777?si=1
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.starts_with("GET /short ") {
                        "HTTP/1.1 302 Found\r\nLocation: /step2\r\nContent-Length: 0\r\n\r\n"
                    } else {
                        "HTTP/1.1 302 Found\r\nLocation: https://open.spotify.com/socialsession/RedirectTok777?si=1\r\nContent-Length: 0\r\n\r\n"
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let resolved = resolve_jam_redirect_url(&format!("http://{addr}/short"))
            .await
            .expect("resolve redirected Jam token");
        assert_eq!(resolved, "RedirectTok777");
        server.abort();
    });

    // Offline manager must start signed-out without spawning/attaching Soloist and shut down cleanly
    let bus = astoria_audio::SharedAudioBus::new();
    let mgr = SpotifyManager::start_with_config_offline(bus, QualityTier::Highest, false, 0.8);
    let snap = mgr.snapshot();
    assert_eq!(snap.auth, SpotifyAuthState::SignedOut);
    assert_eq!(snap.soloist_pid, None);
    assert_eq!(snap.jam, None);
    assert!(!snap.jam_loading);
    mgr.shutdown();
}
