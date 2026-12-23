use axum::extract::Query;
use axum::routing::get;
use axum::Router;
use core_model::SourceId;
use serde_json::json;
use source_youtube::{
    downgrade_quality, parse_format_candidate, select_audio_format_for_quality,
    AdaptiveQualityController, AudioFormatCandidate, AudioQualityPreference, YouTubeConfig,
    YouTubeSource, DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD,
};
use std::collections::HashMap;
use tokio::net::TcpListener;

fn multi_bitrate_adaptive_formats(base: &str, vid: &str, expire_ts: i64) -> serde_json::Value {
    json!([
        {
            "itag": 141,
            "url": format!("{base}/cdn/{vid}?itag=141&tier=high&expire={expire_ts}"),
            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
            "bitrate": 256000,
            "contentLength": "8000000"
        },
        {
            "itag": 140,
            "url": format!("{base}/cdn/{vid}?itag=140&tier=standard&expire={expire_ts}"),
            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
            "bitrate": 128000,
            "contentLength": "4000000"
        },
        {
            "itag": 139,
            "url": format!("{base}/cdn/{vid}?itag=139&tier=low&expire={expire_ts}"),
            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
            "bitrate": 48000,
            "contentLength": "1500000"
        },
        {
            "itag": 251,
            "url": format!("{base}/cdn/{vid}?itag=251&tier=opus_high&expire={expire_ts}"),
            "mimeType": "audio/webm; codecs=\"opus\"",
            "bitrate": 160000,
            "contentLength": "5000000"
        },
        {
            "itag": 249,
            "url": format!("{base}/cdn/{vid}?itag=249&tier=opus_low&expire={expire_ts}"),
            "mimeType": "audio/webm; codecs=\"opus\"",
            "bitrate": 52000,
            "contentLength": "1600000"
        }
    ])
}

#[test]
fn test_select_audio_format_for_quality_wifi_cellular_and_weak_tiers() {
    let expire_ts = chrono::Utc::now().timestamp() + 3600;
    let raw_m4a_and_opus =
        multi_bitrate_adaptive_formats("https://cdn.example", "vid01", expire_ts);
    let candidates: Vec<AudioFormatCandidate> = raw_m4a_and_opus
        .as_array()
        .unwrap()
        .iter()
        .filter_map(parse_format_candidate)
        .collect();
    assert_eq!(candidates.len(), 5);

    // Wi-Fi (High) selects high bitrate (~256 kbps M4A)
    let high = select_audio_format_for_quality(&candidates, AudioQualityPreference::High)
        .expect("High candidate must be selected");
    assert_eq!(high.itag, 141);
    assert!(
        high.bitrate >= 160_000,
        "expected >=160kbps, got {}",
        high.bitrate
    );

    // Cellular (Standard) selects ~128 kbps standard tier
    let standard = select_audio_format_for_quality(&candidates, AudioQualityPreference::Standard)
        .expect("Standard candidate must be selected");
    assert_eq!(standard.itag, 140);
    assert!(
        (96_000..=160_000).contains(&standard.bitrate),
        "expected ~128kbps standard tier, got {}",
        standard.bitrate
    );

    // Weak / Low selects ~48-64 kbps low tier
    let low = select_audio_format_for_quality(&candidates, AudioQualityPreference::Low)
        .expect("Low candidate must be selected");
    assert_eq!(low.itag, 139);
    assert!(
        (32_000..=72_000).contains(&low.bitrate),
        "expected ~48-64kbps low tier, got {}",
        low.bitrate
    );

    // Opus-only fallback (when M4A is absent): High -> ~160kbps Opus, Low -> ~52kbps Opus
    let opus_only: Vec<AudioFormatCandidate> = candidates
        .iter()
        .filter(|c| c.is_opus_webm)
        .cloned()
        .collect();
    let opus_high = select_audio_format_for_quality(&opus_only, AudioQualityPreference::High)
        .expect("Opus High must be selected");
    assert_eq!(opus_high.itag, 251);
    let opus_low = select_audio_format_for_quality(&opus_only, AudioQualityPreference::Low)
        .expect("Opus Low must be selected");
    assert_eq!(opus_low.itag, 249);

    // Downgrade step chain: High -> Standard -> Low -> None
    assert_eq!(
        downgrade_quality(AudioQualityPreference::High),
        Some(AudioQualityPreference::Standard)
    );
    assert_eq!(
        downgrade_quality(AudioQualityPreference::Standard),
        Some(AudioQualityPreference::Low)
    );
    assert_eq!(downgrade_quality(AudioQualityPreference::Low), None);
}

#[tokio::test]
async fn test_resolve_stream_with_quality_and_consecutive_timeout_downgrade_seek_continuation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let base_for_watch = base_url.clone();

    let router = Router::new().route(
        "/watch",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let base = base_for_watch.clone();
            async move {
                let vid = params.get("v").cloned().unwrap_or_default();
                let expire_ts = chrono::Utc::now().timestamp() + 3600;
                let player = json!({
                    "playabilityStatus": { "status": "OK" },
                    "streamingData": {
                        "adaptiveFormats": multi_bitrate_adaptive_formats(&base, &vid, expire_ts)
                    }
                });
                format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
            }
        }),
    );

    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let source = YouTubeSource::new(
        SourceId::new(),
        YouTubeConfig {
            base_url: Some(base_url),
            user_agent: None,
        },
    )
    .unwrap();

    // 1. Direct tier resolution matches Wi-Fi (High), Cellular (Standard), Weak (Low)
    let wifi_stream = source
        .resolve_stream_with_quality("vid_abr_01", AudioQualityPreference::High)
        .await
        .unwrap();
    assert!(
        wifi_stream.url.contains("itag=141"),
        "Wi-Fi must select high bitrate stream, got {}",
        wifi_stream.url
    );

    let cell_stream = source
        .resolve_stream_with_quality("vid_abr_01", AudioQualityPreference::Standard)
        .await
        .unwrap();
    assert!(
        cell_stream.url.contains("itag=140"),
        "Cellular must select ~128kbps standard stream, got {}",
        cell_stream.url
    );

    let weak_stream = source
        .resolve_stream_with_quality("vid_abr_01", AudioQualityPreference::Low)
        .await
        .unwrap();
    assert!(
        weak_stream.url.contains("itag=139"),
        "Weak/Low must select ~48-64kbps stream, got {}",
        weak_stream.url
    );

    // 2. Consecutive buffering timeouts trigger automatic downgrade & preserve exact seek position_ms
    assert_eq!(DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD, 2);
    let mut ctrl = AdaptiveQualityController::new(AudioQualityPreference::High);
    assert_eq!(ctrl.current_quality(), AudioQualityPreference::High);

    // Single transient timeout does NOT downgrade yet
    let t1 = ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 45_000)
        .await
        .unwrap();
    assert!(t1.is_none());
    assert_eq!(ctrl.consecutive_timeouts(), 1);
    assert_eq!(ctrl.current_quality(), AudioQualityPreference::High);

    // A healthy fetch resets consecutive timeout streak
    ctrl.record_success();
    assert_eq!(ctrl.consecutive_timeouts(), 0);

    // Two consecutive timeouts while playing at position_ms = 84_500 -> downgrades High -> Standard
    assert!(ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 84_000)
        .await
        .unwrap()
        .is_none());
    let downgrade_1 = ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 84_500)
        .await
        .unwrap()
        .expect("2nd consecutive timeout must trigger automatic downgrade High -> Standard");
    assert_eq!(downgrade_1.from_quality, AudioQualityPreference::High);
    assert_eq!(downgrade_1.to_quality, AudioQualityPreference::Standard);
    assert_eq!(downgrade_1.resume_position_ms, 84_500);
    assert!(downgrade_1.stream.url.contains("itag=140"));
    assert_eq!(ctrl.current_quality(), AudioQualityPreference::Standard);
    assert_eq!(ctrl.consecutive_timeouts(), 0);

    // Two more consecutive timeouts at position_ms = 112_250 -> downgrades Standard -> Low
    assert!(ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 112_000)
        .await
        .unwrap()
        .is_none());
    let downgrade_2 = ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 112_250)
        .await
        .unwrap()
        .expect("2nd consecutive timeout at Standard must downgrade to Low");
    assert_eq!(downgrade_2.from_quality, AudioQualityPreference::Standard);
    assert_eq!(downgrade_2.to_quality, AudioQualityPreference::Low);
    assert_eq!(downgrade_2.resume_position_ms, 112_250);
    assert!(downgrade_2.stream.url.contains("itag=139"));
    assert_eq!(ctrl.current_quality(), AudioQualityPreference::Low);

    // Further timeouts when already at Low return Ok(None) cleanly
    assert!(ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 120_000)
        .await
        .unwrap()
        .is_none());
    assert!(ctrl
        .handle_buffering_timeout(&source, "vid_abr_01", 125_000)
        .await
        .unwrap()
        .is_none());
    assert_eq!(ctrl.current_quality(), AudioQualityPreference::Low);
}
