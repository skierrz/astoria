use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use audia_audio::PlayState;
use audia_providers::{ProviderId, QualityTier, TrackSource};
use audia_spotify::oauth::{
    bind_callback_listener, build_authorize_url, parse_oauth_callback_request_line, percent_encode,
    pkce_code_challenge, wait_for_callback_code, CallbackParseResult, OAuthError,
};
use audia_spotify::soloist::{
    build_command_json, extract_soloist_from_tar_bytes, extract_soloist_from_zip_bytes,
    official_cdn_asset_for, parse_event_json, quality_tier_to_soloist_enum,
    quality_tier_to_soloist_telemetry, read_ws_endpoint, validate_binary_magic, write_audio_prefs,
    SoloistEvent, SoloistStatus, SoloistWsCmd, WS_ADDR_FILE, WS_PORT_FILE,
};
use audia_spotify::{
    encode_query_component, extract_radio_track_uris, extract_spotify_uris,
    parse_connect_cluster_json, parse_devices_json, parse_playlists_json, parse_retry_after_secs,
    parse_search_tracks_json, parse_track_wrapper_page_json, quality_to_bitrate_kbps,
    SpotifyAuthState, SpotifyDevice, SpotifySnapshot,
};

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
                { "id": "dev_audia", "name": "Audia", "type": "Computer", "is_active": false, "volume_percent": 80 },
                { "id": "dev_dac", "name": "Living Room Streamer", "type": "AVR", "is_active": true, "volume_percent": null }
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(
        devices,
        vec![
            SpotifyDevice {
                id: "dev_audia".to_string(),
                name: "Audia".to_string(),
                device_type: "Computer".to_string(),
                is_active: false,
                volume_percent: Some(80),
            },
            SpotifyDevice {
                id: "dev_dac".to_string(),
                name: "Living Room Streamer".to_string(),
                device_type: "AVR".to_string(),
                is_active: true,
                volume_percent: None,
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
    assert!(snap.autoplay_enabled);
    assert!(snap.devices.is_empty());
    assert!(!snap.shuffle);
    assert!(!snap.repeat_context);
    assert!(!snap.repeat_track);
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
            "dev_audia": {
                "device_id": "dev_audia",
                "name": "Audia",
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
    assert_eq!(devices[1].id, "dev_audia");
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
        "audia_soloist_test_{}_{}",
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
        r#"{"type":"auth_state","logged_in":true,"is_active":false,"device_name":"Audia"}"#,
    )
    .unwrap();
    assert_eq!(
        auth_ev,
        SoloistEvent::AuthState {
            logged_in: true,
            is_active: false,
            device_name: Some("Audia".to_string()),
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
            position,
            volume_pct,
            is_active,
            shuffle,
            repeat_context,
            repeat_track,
        } => {
            assert_eq!(play_state, PlayState::Playing);
            assert!(!buffering);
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
