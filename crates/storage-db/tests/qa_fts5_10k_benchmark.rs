use chrono::Utc;
use core_model::{SourceId, SourceKind, SourceRecord, Track, TrackId};
use std::time::{Duration, Instant};
use storage_db::LibraryDb;
use tempfile::tempdir;

fn percentile_ms(sorted: &[Duration], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)].as_secs_f64() * 1000.0
}

fn measure_latencies<F>(iterations: usize, mut op: F) -> (f64, f64, f64)
where
    F: FnMut(),
{
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        op();
        samples.push(t0.elapsed());
    }
    samples.sort_unstable();
    let p50 = percentile_ms(&samples, 0.50);
    let p95 = percentile_ms(&samples, 0.95);
    let max = samples
        .last()
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    (p50, p95, max)
}

#[test]
fn qa_sqlite_fts5_10k_benchmark() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("bench_10k.db");
    let artwork_dir = dir.path().join("artwork");
    let db = LibraryDb::open(&db_path, &artwork_dir).unwrap();

    let source = SourceRecord {
        id: SourceId::new(),
        kind: SourceKind::Local,
        name: "10k Benchmark Library".into(),
        config_json: r#"{"root_path":"/music/lossless"}"#.into(),
        created_at: Utc::now(),
        last_synced_at: None,
    };
    db.upsert_source(&source).unwrap();

    let artists = [
        "Pink Floyd",
        "Miles Davis",
        "Johann Sebastian Bach",
        "Ludwig van Beethoven",
        "Radiohead",
        "Daft Punk",
        "Bill Evans",
        "John Coltrane",
        "Gustav Mahler",
        "Frédéric Chopin",
    ];
    let albums = [
        "Meddle",
        "Kind of Blue",
        "Goldberg Variations",
        "Symphony No. 9",
        "OK Computer",
        "Random Access Memories",
        "Waltz for Debby",
        "A Love Supreme",
        "Symphony No. 5",
        "Complete Nocturnes",
    ];
    let genres = [
        "Progressive Rock",
        "Jazz",
        "Classical",
        "Symphonic",
        "Alternative",
        "Electronic",
    ];

    let now = Utc::now();
    let tracks: Vec<Track> = (0..10_000usize)
        .map(|i| {
            let artist = artists[i % artists.len()];
            let album = albums[i % albums.len()];
            let genre = genres[i % genres.len()];
            let title = if i % 250 == 0 {
                format!("Symphony Movement {i}")
            } else if i == 42 || i == 4242 {
                format!("Echoes Meddle Mix {i}")
            } else {
                format!("Lossless Master Track {i:05}")
            };
            Track {
                id: TrackId::new(),
                source_id: source.id.clone(),
                remote_key: format!("/album_{}/track_{i:05}.flac", i / 12),
                title,
                artist: Some(artist.to_string()),
                album: Some(album.to_string()),
                album_artist: Some(artist.to_string()),
                track_number: Some((i % 12 + 1) as u32),
                disc_number: Some(1),
                year: Some(1970 + (i % 55) as i32),
                genre: Some(genre.to_string()),
                duration_ms: Some(240_000 + (i as u64 % 180) * 1000),
                codec: Some("FLAC".to_string()),
                sample_rate: Some(if i % 3 == 0 { 96_000 } else { 44_100 }),
                bit_depth: Some(if i % 3 == 0 { 24 } else { 16 }),
                channels: Some(2),
                bitrate_kbps: Some(2850),
                file_size: Some(45_000_000 + (i as u64) * 1024),
                etag: Some(format!("\"etag-{i}\"")),
                mtime: Some(1_700_000_000 + i as i64),
                artwork_hash: None,
                rg_track_gain_db: None,
                rg_track_peak: None,
                rg_album_gain_db: None,
                rg_album_peak: None,
                created_at: now,
                updated_at: now,
            }
        })
        .collect();

    // Benchmark 10,000-track transactional batch insert via LibraryDb::upsert_tracks_batch
    let insert_start = Instant::now();
    let inserted = db.upsert_tracks_batch(&tracks).unwrap();
    let insert_elapsed = insert_start.elapsed();
    let insert_ms = insert_elapsed.as_secs_f64() * 1000.0;

    assert_eq!(inserted, 10_000);
    assert_eq!(db.count_tracks_by_source(&source.id).unwrap(), 10_000);

    // Warm up SQLite page cache once
    let _ = db.search_tracks("Symphony", 50).unwrap();
    let _ = db.list_tracks(100, 0).unwrap();

    const ITERATIONS: usize = 60;

    // 1. Single-term FTS5 prefix search
    let (s1_p50, s1_p95, s1_max) = measure_latencies(ITERATIONS, || {
        let hits = db.search_tracks("Symphony", 50).unwrap();
        assert!(!hits.is_empty());
        assert!(hits.len() <= 50);
    });

    // 2. Multi-term FTS5 prefix search
    let (s2_p50, s2_p95, s2_max) = measure_latencies(ITERATIONS, || {
        let hits = db.search_tracks("Pink Medd", 50).unwrap();
        assert!(!hits.is_empty());
        assert!(hits.len() <= 50);
    });

    // 3. Paginated browse offset=0
    let (l0_p50, l0_p95, l0_max) = measure_latencies(ITERATIONS, || {
        let page = db.list_tracks(100, 0).unwrap();
        assert_eq!(page.len(), 100);
    });

    // 4. Paginated browse offset=5000
    let (l5k_p50, l5k_p95, l5k_max) = measure_latencies(ITERATIONS, || {
        let page = db.list_tracks(100, 5000).unwrap();
        assert_eq!(page.len(), 100);
    });

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "[QA 10k SQLite+FTS5 Benchmark ({profile})] insert_10k={insert_ms:.2}ms | \
         fts5_single(Symphony) p50={s1_p50:.3}ms p95={s1_p95:.3}ms max={s1_max:.3}ms | \
         fts5_multi(Pink Medd) p50={s2_p50:.3}ms p95={s2_p95:.3}ms max={s2_max:.3}ms | \
         list(100,0) p50={l0_p50:.3}ms p95={l0_p95:.3}ms max={l0_max:.3}ms | \
         list(100,5000) p50={l5k_p50:.3}ms p95={l5k_p95:.3}ms max={l5k_max:.3}ms"
    );

    assert!(
        s1_p95 <= 25.0,
        "Single-term FTS5 search p95 {s1_p95:.3}ms exceeded 25ms threshold"
    );
    assert!(
        s2_p95 <= 25.0,
        "Multi-term FTS5 search p95 {s2_p95:.3}ms exceeded 25ms threshold"
    );
    assert!(
        l0_p95 <= 20.0,
        "list_tracks(100, 0) p95 {l0_p95:.3}ms exceeded 20ms threshold"
    );
    assert!(
        l5k_p95 <= 20.0,
        "list_tracks(100, 5000) p95 {l5k_p95:.3}ms exceeded 20ms threshold"
    );
    assert!(
        insert_ms <= 5000.0,
        "10k transactional batch insert took {insert_ms:.2}ms, exceeding 5,000ms threshold"
    );
}
