use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use audia_providers::{ProviderId, QualityTier, TrackSource};
use audia_spotify::oauth::{
    bind_callback_listener, build_authorize_url, parse_oauth_callback_request_line, percent_encode,
    pkce_code_challenge, wait_for_callback_code, CallbackParseResult, OAuthError,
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
