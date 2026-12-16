use astoria_providers::{ProviderId, QualityTier};
use astoria_youtube::format::{
    parse_adaptive_audio_formats, select_audio_format, AudioCodec, AudioContainer,
};
use astoria_youtube::innertube::{
    parse_account_name, parse_duration_text, parse_player_response, parse_yt_home_feed,
    parse_yt_next_mix, parse_yt_playlist_browse, parse_yt_search_results, parse_ytm_home,
    parse_ytm_tracks, PlayerProfile,
};
use astoria_youtube::oauth::{
    extract_tv_script_url, parse_tv_oauth_configs_from_js, resolve_env_override_from,
};
use astoria_youtube::url_parse::{
    extract_video_id, is_mix_playlist_id, parse_youtube_input, video_uri, YouTubeTarget,
};
use serde_json::json;

#[test]
fn parse_regular_youtube_urls_and_ids() {
    assert_eq!(
        parse_youtube_input("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
        Some(YouTubeTarget::Video {
            video_id: "dQw4w9WgXcQ".to_string(),
            playlist_id: None,
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("https://youtu.be/dQw4w9WgXcQ?t=42"),
        Some(YouTubeTarget::Video {
            video_id: "dQw4w9WgXcQ".to_string(),
            playlist_id: None,
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("youtu.be/dQw4w9WgXcQ?list=RDdQw4w9WgXcQ"),
        Some(YouTubeTarget::Mix {
            playlist_id: "RDdQw4w9WgXcQ".to_string(),
            seed_video_id: Some("dQw4w9WgXcQ".to_string()),
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("https://music.youtube.com/watch?v=NOMa56y_Was&list=RDAMVMNOMa56y_Was"),
        Some(YouTubeTarget::Mix {
            playlist_id: "RDAMVMNOMa56y_Was".to_string(),
            seed_video_id: Some("NOMa56y_Was".to_string()),
            is_music: true,
        })
    );

    assert_eq!(
        parse_youtube_input("https://www.youtube.com/playlist?list=PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i"),
        Some(YouTubeTarget::Playlist {
            playlist_id: "PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i".to_string(),
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("https://www.youtube.com/shorts/abcdefghijk"),
        Some(YouTubeTarget::Video {
            video_id: "abcdefghijk".to_string(),
            playlist_id: None,
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("RDMM"),
        Some(YouTubeTarget::Mix {
            playlist_id: "RDMM".to_string(),
            seed_video_id: None,
            is_music: false,
        })
    );

    assert_eq!(
        parse_youtube_input("LL"),
        Some(YouTubeTarget::Playlist {
            playlist_id: "LL".to_string(),
            is_music: false,
        })
    );

    assert_eq!(
        extract_video_id(&video_uri("dQw4w9WgXcQ")),
        Some("dQw4w9WgXcQ".to_string())
    );
    assert!(is_mix_playlist_id("RDCLAK5uy_kOeihDkxwRjMxrIyvzrY3K"));
    assert!(!is_mix_playlist_id("PL4fGSI1pDJn6puJdseH2Rt9sMvt9E2M4i"));
    assert_eq!(parse_youtube_input("https://example.com/watch?v=dQw4w9WgXcQ"), None);
    assert_eq!(parse_youtube_input(""), None);
}

#[test]
fn select_quality_tiers_for_premium_and_free_streams() {
    let premium_streaming_data = json!({
        "adaptiveFormats": [
            {
                "itag": 137,
                "url": "https://cdn.example.invalid/video_1080p",
                "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                "bitrate": 3500000
            },
            {
                "itag": 141,
                "url": "https://cdn.example.invalid/audio_141",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 258000,
                "averageBitrate": 256000,
                "audioSampleRate": "44100",
                "audioChannels": 2,
                "contentLength": "6400000"
            },
            {
                "itag": 774,
                "url": "https://cdn.example.invalid/audio_774",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 260000,
                "averageBitrate": 256000,
                "audioSampleRate": "48000",
                "audioChannels": 2
            },
            {
                "itag": 251,
                "url": "https://cdn.example.invalid/audio_251",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 162000,
                "averageBitrate": 158000,
                "audioSampleRate": "48000",
                "audioChannels": 2
            },
            {
                "itag": 140,
                "url": "https://cdn.example.invalid/audio_140",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 130677,
                "averageBitrate": 129480,
                "audioSampleRate": "44100",
                "audioChannels": 2
            },
            {
                "itag": 250,
                "url": "https://cdn.example.invalid/audio_250",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 72000,
                "audioSampleRate": "48000",
                "audioChannels": 2
            },
            {
                "itag": 249,
                "url": "https://cdn.example.invalid/audio_249",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 56000,
                "audioSampleRate": "48000",
                "audioChannels": 2
            },
            {
                "itag": 139,
                "url": "https://cdn.example.invalid/audio_139",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 49000,
                "audioSampleRate": "22050",
                "audioChannels": 2
            },
            {
                "itag": 141,
                "signatureCipher": "s=encrypted&url=https://cdn.example.invalid/no_direct_url",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 265000
            }
        ]
    });

    let premium_formats = parse_adaptive_audio_formats(&premium_streaming_data);
    // Video format 137 and signatureCipher-only format must be excluded
    assert_eq!(premium_formats.len(), 7);
    assert!(premium_formats.iter().all(|f| f.mime_type.starts_with("audio/")));

    let highest = select_audio_format(&premium_formats, QualityTier::Highest).unwrap();
    assert_eq!(highest.itag, 141);
    assert_eq!(highest.codec, AudioCodec::Aac);
    assert_eq!(highest.container, AudioContainer::Mp4);
    assert_eq!(highest.bitrate_kbps(), 256);

    let high = select_audio_format(&premium_formats, QualityTier::High).unwrap();
    assert_eq!(high.itag, 251);
    assert_eq!(high.codec, AudioCodec::Opus);
    assert_eq!(high.container, AudioContainer::WebM);
    assert_eq!(high.bitrate_kbps(), 158);

    let medium = select_audio_format(&premium_formats, QualityTier::Medium).unwrap();
    assert_eq!(medium.itag, 140);
    assert_eq!(medium.codec, AudioCodec::Aac);

    let saver = select_audio_format(&premium_formats, QualityTier::DataSaver).unwrap();
    assert_eq!(saver.itag, 249);
    assert_eq!(saver.codec, AudioCodec::Opus);

    // Free account formats (no 141 or 774)
    let free_formats: Vec<_> = premium_formats
        .iter()
        .filter(|f| f.itag != 141 && f.itag != 774)
        .cloned()
        .collect();
    let free_highest = select_audio_format(&free_formats, QualityTier::Highest).unwrap();
    assert_eq!(free_highest.itag, 251);
    assert_eq!(free_highest.codec, AudioCodec::Opus);

    // Default track + non-DRC preference when duplicate itag 140 exists
    let drc_data = json!({
        "adaptiveFormats": [
            {
                "itag": 140,
                "url": "https://cdn.example.invalid/audio_140_dubbed",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 135000,
                "audioTrack": { "audioIsDefault": false }
            },
            {
                "itag": 140,
                "url": "https://cdn.example.invalid/audio_140_drc?xtags=drc%3D1",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 132000,
                "isDrc": true,
                "audioTrack": { "audioIsDefault": true }
            },
            {
                "itag": 140,
                "url": "https://cdn.example.invalid/audio_140_original",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 129000,
                "audioTrack": { "audioIsDefault": true }
            }
        ]
    });
    let drc_formats = parse_adaptive_audio_formats(&drc_data);
    let chosen = select_audio_format(&drc_formats, QualityTier::Highest).unwrap();
    assert_eq!(chosen.url, "https://cdn.example.invalid/audio_140_original");
}

#[test]
fn parse_player_response_ok_and_error() {
    let ok_payload = json!({
        "playabilityStatus": { "status": "OK" },
        "videoDetails": {
            "videoId": "dQw4w9WgXcQ",
            "title": "Never Gonna Give You Up",
            "author": "Rick Astley",
            "lengthSeconds": "213",
            "isLiveContent": false
        },
        "streamingData": {
            "adaptiveFormats": [
                {
                    "itag": 140,
                    "url": "https://cdn.example.invalid/140",
                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                    "bitrate": 130677,
                    "audioSampleRate": "44100",
                    "audioChannels": 2,
                    "contentLength": "3450000"
                }
            ]
        }
    });

    let resolved = parse_player_response(
        "dQw4w9WgXcQ",
        &ok_payload,
        QualityTier::Highest,
        PlayerProfile::AndroidVr,
    )
    .expect("player payload should parse");
    assert_eq!(resolved.title, "Never Gonna Give You Up");
    assert_eq!(resolved.artist, "Rick Astley");
    assert_eq!(resolved.duration_secs, 213.0);
    assert_eq!(resolved.selected.itag, 140);
    assert_eq!(resolved.selected.content_length, Some(3_450_000));

    let err_payload = json!({
        "playabilityStatus": {
            "status": "UNPLAYABLE",
            "reason": "The page needs to be reloaded."
        }
    });
    let err = parse_player_response(
        "dQw4w9WgXcQ",
        &err_payload,
        QualityTier::Highest,
        PlayerProfile::Web,
    )
    .unwrap_err();
    assert!(err.contains("UNPLAYABLE"));
}

#[test]
fn parse_regular_yt_home_mixes_and_endless_next_continuation() {
    let home_fixture = json!({
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "richGridRenderer": {
                                "contents": [
                                    {
                                        "richItemRenderer": {
                                            "content": {
                                                "lockupViewModel": {
                                                    "contentId": "RDCLAK5uy_kOeihDkxwRjMxrIyvzrY3K-iUiWeaxZhY",
                                                    "contentType": "LOCKUP_CONTENT_TYPE_STATION",
                                                    "metadata": {
                                                        "lockupMetadataViewModel": {
                                                            "title": { "content": "Late Night Synthwave Mix" },
                                                            "metadata": {
                                                                "contentMetadataViewModel": {
                                                                    "metadataRows": [{
                                                                        "metadataParts": [
                                                                            { "text": { "content": "YouTube Music" } },
                                                                            { "text": { "content": "Playlist" } }
                                                                        ]
                                                                    }]
                                                                }
                                                            }
                                                        }
                                                    },
                                                    "rendererContext": {
                                                        "commandContext": {
                                                            "onTap": {
                                                                "innertubeCommand": {
                                                                    "watchPlaylistEndpoint": {
                                                                        "playlistId": "RDCLAK5uy_kOeihDkxwRjMxrIyvzrY3K-iUiWeaxZhY"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    {
                                        "richItemRenderer": {
                                            "content": {
                                                "radioRenderer": {
                                                    "playlistId": "RDMM",
                                                    "title": { "simpleText": "My Mix" },
                                                    "longBylineText": { "runs": [{ "text": "Daft Punk, Justice and more" }] },
                                                    "navigationEndpoint": {
                                                        "watchEndpoint": {
                                                            "videoId": "NOMa56y_Was",
                                                            "playlistId": "RDMM"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });

    let feed = parse_yt_home_feed(&home_fixture);
    assert_eq!(feed.mixes.len(), 2);
    assert!(feed.mixes.iter().all(|m| m.is_mix));
    assert_eq!(feed.mixes[0].id, "RDCLAK5uy_kOeihDkxwRjMxrIyvzrY3K-iUiWeaxZhY");
    assert_eq!(feed.mixes[0].title, "Late Night Synthwave Mix");
    assert_eq!(feed.mixes[1].id, "RDMM");
    assert_eq!(feed.mixes[1].seed_video_id.as_deref(), Some("NOMa56y_Was"));

    let next_fixture = json!({
        "contents": {
            "twoColumnWatchNextResults": {
                "playlist": {
                    "playlist": {
                        "playlistPanelRenderer": {
                            "title": { "simpleText": "Mix - Never Gonna Give You Up" },
                            "playlistId": "RDdQw4w9WgXcQ",
                            "contents": [
                                {
                                    "playlistPanelVideoRenderer": {
                                        "videoId": "dQw4w9WgXcQ",
                                        "title": { "simpleText": "Rick Astley - Never Gonna Give You Up" },
                                        "shortBylineText": { "runs": [{ "text": "Rick Astley" }] },
                                        "lengthText": { "simpleText": "3:34" }
                                    }
                                },
                                {
                                    "playlistPanelVideoWrapperRenderer": {
                                        "primaryRenderer": {
                                            "playlistPanelVideoRenderer": {
                                                "videoId": "NOMa56y_Was",
                                                "title": { "runs": [{ "text": "End of Line" }] },
                                                "longBylineText": { "runs": [{ "text": "Daft Punk" }] },
                                                "lengthText": { "simpleText": "2:37" }
                                            }
                                        }
                                    }
                                },
                                {
                                    "continuationItemRenderer": {
                                        "continuationEndpoint": {
                                            "continuationCommand": {
                                                "token": "4qmFsgI_ENDLESS_MIX_CONT_TOKEN"
                                            }
                                        }
                                    }
                                }
                            ]
                        }
                    }
                }
            }
        }
    });

    let mix_page = parse_yt_next_mix(&next_fixture, "RDdQw4w9WgXcQ");
    assert_eq!(mix_page.title, "Mix - Never Gonna Give You Up");
    assert_eq!(mix_page.playlist_id, "RDdQw4w9WgXcQ");
    assert_eq!(mix_page.tracks.len(), 2);
    assert_eq!(mix_page.tracks[0].artist, "Rick Astley");
    assert_eq!(mix_page.tracks[0].duration_secs, Some(214));
    assert_eq!(mix_page.tracks[1].title, "End of Line");
    assert_eq!(mix_page.tracks[1].duration_secs, Some(157));
    assert_eq!(
        mix_page.continuation.as_deref(),
        Some("4qmFsgI_ENDLESS_MIX_CONT_TOKEN")
    );
}

#[test]
fn parse_yt_search_playlist_and_ytm_web_remix_payloads() {
    let yt_search_fixture = json!({
        "contents": {
            "twoColumnSearchResultsRenderer": {
                "primaryContents": {
                    "sectionListRenderer": {
                        "contents": [{
                            "itemSectionRenderer": {
                                "contents": [{
                                    "videoRenderer": {
                                        "videoId": "FGBhQbmPwH8",
                                        "title": { "runs": [{ "text": "Daft Punk - One More Time" }] },
                                        "ownerText": { "runs": [{ "text": "Daft Punk" }] },
                                        "lengthText": { "simpleText": "5:21" }
                                    }
                                }]
                            }
                        }]
                    }
                }
            }
        }
    });

    let yt_tracks = parse_yt_search_results(&yt_search_fixture);
    assert_eq!(yt_tracks.len(), 1);
    assert_eq!(yt_tracks[0].provider, ProviderId::YouTube);
    assert_eq!(yt_tracks[0].title, "Daft Punk - One More Time");
    assert_eq!(yt_tracks[0].artist, "Daft Punk");
    assert_eq!(yt_tracks[0].duration_secs, Some(321));

    let yt_playlist_fixture = json!({
        "header": {
            "playlistHeaderRenderer": {
                "title": { "simpleText": "Liked Videos" }
            }
        },
        "contents": {
            "playlistVideoListRenderer": {
                "contents": [{
                    "playlistVideoRenderer": {
                        "videoId": "y6120QOlsfU",
                        "title": { "runs": [{ "text": "Darude - Sandstorm" }] },
                        "shortBylineText": { "runs": [{ "text": "Darude" }] },
                        "lengthSeconds": "233"
                    }
                }]
            }
        }
    });
    let pl_page = parse_yt_playlist_browse(&yt_playlist_fixture, "LL", ProviderId::YouTube);
    assert_eq!(pl_page.title, "Liked Videos");
    assert_eq!(pl_page.tracks.len(), 1);
    assert_eq!(pl_page.tracks[0].duration_secs, Some(233));

    let ytm_search_fixture = json!({
        "contents": {
            "musicShelfRenderer": {
                "contents": [{
                    "musicResponsiveListItemRenderer": {
                        "playlistItemData": { "videoId": "NOMa56y_Was" },
                        "flexColumns": [
                            {
                                "musicResponsiveListItemFlexColumnRenderer": {
                                    "text": {
                                        "runs": [{ "text": "End of Line (From \"TRON: Legacy\"/Score)" }]
                                    }
                                }
                            },
                            {
                                "musicResponsiveListItemFlexColumnRenderer": {
                                    "text": {
                                        "runs": [
                                            { "text": "Daft Punk" },
                                            { "text": " \u{2022} " },
                                            { "text": "TRON: Legacy" },
                                            { "text": " \u{2022} " },
                                            { "text": "2:37" }
                                        ]
                                    }
                                }
                            }
                        ]
                    }
                }]
            }
        }
    });
    let ytm_tracks = parse_ytm_tracks(&ytm_search_fixture);
    assert_eq!(ytm_tracks.len(), 1);
    assert_eq!(ytm_tracks[0].provider, ProviderId::YouTubeMusic);
    assert_eq!(ytm_tracks[0].artist, "Daft Punk");
    assert_eq!(ytm_tracks[0].album, "TRON: Legacy");
    assert_eq!(ytm_tracks[0].duration_secs, Some(157));

    let ytm_home_fixture = json!({
        "contents": {
            "musicCarouselShelfRenderer": {
                "contents": [{
                    "musicTwoRowItemRenderer": {
                        "title": { "runs": [{ "text": "My Supermix" }] },
                        "subtitle": { "runs": [{ "text": "Daft Punk, Kavinsky, Justice" }] },
                        "navigationEndpoint": {
                            "browseEndpoint": {
                                "browseId": "VLRDTMAK5uy_kset8DisdE7LSD4TNjEVvrKRTmG7a56sY"
                            }
                        }
                    }
                }]
            }
        }
    });
    let ytm_home = parse_ytm_home(&ytm_home_fixture);
    assert_eq!(ytm_home.mixes.len(), 1);
    assert_eq!(ytm_home.mixes[0].id, "RDTMAK5uy_kset8DisdE7LSD4TNjEVvrKRTmG7a56sY");
    assert_eq!(ytm_home.mixes[0].title, "My Supermix");
    assert_eq!(ytm_home.mixes[0].provider, ProviderId::YouTubeMusic);
    assert!(ytm_home.mixes[0].is_mix);

    let acct_fixture = json!({
        "actions": [{
            "openPopupAction": {
                "popup": {
                    "multiPageMenuRenderer": {
                        "header": {
                            "activeAccountHeaderRenderer": {
                                "accountName": { "simpleText": "Astoria Listener" }
                            }
                        }
                    }
                }
            }
        }]
    });
    assert_eq!(
        parse_account_name(&acct_fixture).as_deref(),
        Some("Astoria Listener")
    );
    assert_eq!(parse_duration_text("1:05:10"), Some(3910));
    assert_eq!(parse_duration_text("invalid"), None);
}

#[test]
fn parse_tv_oauth_client_config_from_html_and_js() {
    let html = r#"<html><head><script src="/s/_/kabuki/_/js/k=kabuki.base_cr.en_US/m=base"></script></head></html>"#;
    assert_eq!(
        extract_tv_script_url(html).as_deref(),
        Some("https://www.youtube.com/s/_/kabuki/_/js/k=kabuki.base_cr.en_US/m=base")
    );

    let js = r#"_.S3a={clientId:"111111111111-secondaryplaceholder.apps.googleusercontent.com",Oi:"TEST_SECONDARY_PLACEHOLDER"};Fs={clientId:"222222222222-primaryplaceholder.apps.googleusercontent.com",Oi:"TEST_PRIMARY_PLACEHOLDER"};"#;
    let configs = parse_tv_oauth_configs_from_js(js);
    assert_eq!(configs.len(), 2);
    // Primary Fs config must be prioritized first
    assert_eq!(
        configs[0].client_id,
        "222222222222-primaryplaceholder.apps.googleusercontent.com"
    );
    assert_eq!(configs[0].client_secret, "TEST_PRIMARY_PLACEHOLDER");
}

#[test]
fn parse_tv_oauth_client_config_handles_multibyte_utf8_boundaries() {
    // Place 3-byte and 4-byte UTF-8 chars across the -12 prefix and +160 suffix byte boundaries
    let prefix_pad = "\u{3042}\u{3044}\u{3046}\u{3048}Fs={";
    let suffix_pad = format!(
        ",Oi:\"TEST_UTF8_PLACEHOLDER_SECRET\"}};/*{}*/",
        "\u{1F3B5}".repeat(45)
    );
    let js = format!(
        "{prefix_pad}clientId:\"333333333333-utf8boundarytest.apps.googleusercontent.com\"{suffix_pad}"
    );
    let configs = parse_tv_oauth_configs_from_js(&js);
    assert_eq!(configs.len(), 1);
    assert_eq!(
        configs[0].client_id,
        "333333333333-utf8boundarytest.apps.googleusercontent.com"
    );
    assert_eq!(configs[0].client_secret, "TEST_UTF8_PLACEHOLDER_SECRET");

    // Also test a long string with multi-byte chars straddling exact +160 without closing brace
    let no_brace = format!(
        "var x=\"{}\";Fs={{clientId:\"444444444444-nobraceutf8test.apps.googleusercontent.com\",Oi:\"TEST_UTF8_NO_BRACE_SECRET\"{};",
        "\u{00E9}".repeat(7),
        "\u{4E2D}".repeat(60)
    );
    let configs2 = parse_tv_oauth_configs_from_js(&no_brace);
    assert_eq!(configs2.len(), 1);
    assert_eq!(configs2[0].client_secret, "TEST_UTF8_NO_BRACE_SECRET");
}

#[test]
fn tv_oauth_env_override_prefers_astoria_and_falls_back_to_legacy_audia() {
    // Primary ASTORIA_* wins over legacy AUDIA_*
    let both = resolve_env_override_from(|k| match k {
        "ASTORIA_YT_CLIENT_ID" => Some("astoria-id".to_string()),
        "ASTORIA_YT_CLIENT_SECRET" => Some("astoria-secret".to_string()),
        "AUDIA_YT_CLIENT_ID" => Some("legacy-id".to_string()),
        "AUDIA_YT_CLIENT_SECRET" => Some("legacy-secret".to_string()),
        _ => None,
    })
    .expect("override present");
    assert_eq!(both.client_id, "astoria-id");
    assert_eq!(both.client_secret, "astoria-secret");

    // Legacy AUDIA_* still works when ASTORIA_* is unset or blank
    let legacy_only = resolve_env_override_from(|k| match k {
        "ASTORIA_YT_CLIENT_ID" => Some("   ".to_string()),
        "AUDIA_YT_CLIENT_ID" => Some(" legacy-id ".to_string()),
        "AUDIA_YT_CLIENT_SECRET" => Some(" legacy-secret ".to_string()),
        _ => None,
    })
    .expect("legacy fallback present");
    assert_eq!(legacy_only.client_id, "legacy-id");
    assert_eq!(legacy_only.client_secret, "legacy-secret");

    // Missing secret returns None
    assert_eq!(
        resolve_env_override_from(|k| match k {
            "ASTORIA_YT_CLIENT_ID" => Some("astoria-id".to_string()),
            _ => None,
        }),
        None
    );
}
