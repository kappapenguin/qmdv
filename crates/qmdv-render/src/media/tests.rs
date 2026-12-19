use super::decode::*;
use super::probe::*;
use super::*;

#[test]
fn clear_drops_every_cached_raster() {
    let images = SharedImages::new(4096);
    let key = MathKey {
        source_hash: 1,
        width: 1,
        height: 1,
        dark: false,
    };
    let raster = Arc::new(DecodedImage::new(1, 1, vec![255, 255, 255, 255]).expect("image"));
    assert!(images.insert_math(key, raster));
    assert_eq!(images.cached_media_count(), 1);
    images.clear();
    assert_eq!(images.cached_media_count(), 0);
    assert!(images.cached_math(&key).is_none());
}

#[test]
fn stale_decode_results_do_not_repopulate_a_cleared_cache() {
    let images = SharedImages::new(4096);
    let key = ImageKey {
        path: PathBuf::from("stale.png"),
        mtime: 1,
        width: 1,
        height: 1,
    };
    let old_generation = images.inner.lock().map(|book| book.generation).unwrap_or(0);
    images.clear();
    let raster = Arc::new(DecodedImage::new(1, 1, vec![255, 255, 255, 255]).expect("image"));
    // The decode was requested before the clear: its result is stale.
    images.finish_with_generation(old_generation, key.clone(), Ok(raster));
    assert_eq!(images.cached_media_count(), 0);
    assert!(images.cached(&key).is_none());

    // A result from the current generation is accepted normally.
    let current = images.inner.lock().map(|book| book.generation).unwrap_or(0);
    let raster = Arc::new(DecodedImage::new(1, 1, vec![0, 0, 0, 255]).expect("image"));
    images.finish_with_generation(current, key.clone(), Ok(raster));
    assert!(images.cached(&key).is_some());
    assert_eq!(images.cached_media_count(), 1);
}

#[test]
fn resolves_local_remote_data_and_invalid_sources() {
    let base = Path::new("docs");
    assert_eq!(
        resolve_source("assets/sample.png", base),
        ImageSource::Local(PathBuf::from("docs/assets/sample.png"))
    );
    assert!(matches!(
        resolve_source("https://example.com/a.png", base),
        ImageSource::Remote(_)
    ));
    assert!(matches!(
        resolve_source("data:image/png;base64,AAAA", base),
        ImageSource::Data(_)
    ));
    assert_eq!(resolve_source("", base), ImageSource::Invalid);
    assert_eq!(resolve_source("#anchor", base), ImageSource::Invalid);
    // Protocol-relative / UNC paths and unsafe schemes never touch the FS.
    assert_eq!(
        resolve_source("//evil/share/x.png", base),
        ImageSource::Invalid
    );
    assert_eq!(
        resolve_source(r"\\server\share\x.png", base),
        ImageSource::Invalid
    );
    assert_eq!(
        resolve_source("file:///C:/Windows/System32/calc.exe", base),
        ImageSource::Invalid
    );
    assert_eq!(
        resolve_source("javascript:alert(1)", base),
        ImageSource::Invalid
    );
}

#[test]
fn svg_dimensions_use_width_height_then_viewbox() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40"></svg>"#;
    assert_eq!(svg_dimensions(svg), Some((120, 40)));
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 20"></svg>"#;
    assert_eq!(svg_dimensions(svg), Some((30, 20)));
    let svg = br#"<svg viewBox="0 0 0 0"></svg>"#;
    assert_eq!(svg_dimensions(svg), Some((300, 150)));
    // A UTF-8 BOM must not hide the root element.
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(br#"<svg width="64" height="32"></svg>"#);
    assert_eq!(svg_dimensions(&with_bom), Some((64, 32)));
    assert!(looks_like_svg(&with_bom));
}

#[test]
fn decodes_a_raster_image_to_the_requested_size() {
    let png = red_png(8, 4);
    let decoded = decode_bytes(&png, 16, 8).expect("decode");
    assert_eq!((decoded.width(), decoded.height()), (16, 8));
    assert_eq!(decoded.pixels().len(), 16 * 8 * 4);
    assert_eq!(&decoded.pixels()[..4], &[255, 0, 0, 255]);
}

#[test]
fn decodes_the_sample_svg_fixture() {
    let svg = include_bytes!("../../../../fixtures/assets/sample.svg");
    assert_eq!(svg_dimensions(svg), Some((120, 80)));
    let decoded = decode_bytes(svg, 60, 40).expect("decode svg");
    assert_eq!((decoded.width(), decoded.height()), (60, 40));
    assert!(
        decoded.pixels().chunks_exact(4).any(|pixel| pixel[3] > 0),
        "SVG rasterized to a fully transparent image"
    );
}

fn red_png(width: u32, height: u32) -> Vec<u8> {
    let mut buffer = image::RgbaImage::new(width, height);
    for pixel in buffer.pixels_mut() {
        *pixel = image::Rgba([255, 0, 0, 255]);
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(buffer)
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encode png");
    png.into_inner()
}

#[test]
fn oversized_headers_are_rejected_before_decoding() {
    // A 1×1 PNG whose IHDR claims 50,000 × 50,000 pixels (2.5 G pixels >
    // the 24 MP limit). The header alone must reject it, without ever
    // allocating a pixel buffer.
    let mut png = red_png(1, 1);
    // IHDR starts at byte 8: length(4) type(4) width(4) height(4) …
    png[16..20].copy_from_slice(&50_000u32.to_be_bytes());
    png[20..24].copy_from_slice(&50_000u32.to_be_bytes());
    let crc = png_crc32(&png[12..29]);
    png[29..33].copy_from_slice(&crc.to_be_bytes());
    assert!(
        decode_bytes(&png, 10, 10).is_err(),
        "huge header must fail before decoding"
    );
    // The same guard applies to the peak-allocation check for 16-bit RGBA.
    assert!(check_source_size(24_000_000, 1, image::ColorType::Rgba16).is_err());
    assert!(check_source_size(8_000, 4_000, image::ColorType::Rgb8).is_err());
    assert!(check_source_size(8_000, 3_000, image::ColorType::Rgb8).is_ok());
}

/// CRC-32/ISO-HDLC (the PNG chunk checksum).
fn png_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[test]
fn a_24mp_rgb_decode_peaks_below_the_memory_budget() {
    // 6000 × 4000 RGB: one 72 MB source buffer + a display-sized RGBA
    // conversion — well under the 128 MB decode budget.
    let peak = decode_peak_bytes(6_000, 4_000, image::ColorType::Rgb8);
    assert!(peak <= MAX_DECODE_ALLOC_BYTES, "peak {peak}");
    assert!(peak < 96 * 1024 * 1024);
    assert!(decode_peak_bytes(6_000, 4_000, image::ColorType::Rgba8) <= MAX_DECODE_ALLOC_BYTES);
    // 16-bit RGBA at 24 MP needs two full-size buffers; reject it.
    assert!(decode_peak_bytes(6_000, 4_000, image::ColorType::Rgba16) > MAX_DECODE_ALLOC_BYTES);
}

#[test]
fn decode_scheduler_never_uses_more_lanes_than_the_limit() {
    assert_eq!(MAX_DECODE_CONCURRENCY, 2);
    let mut scheduler = DecodeScheduler::default();
    assert_eq!(scheduler.lanes(), 2);
    let mut counts = [0usize; MAX_DECODE_CONCURRENCY];
    for _ in 0..5 {
        let lane = scheduler.lane();
        assert!(lane < MAX_DECODE_CONCURRENCY);
        counts[lane] += 1;
    }
    assert_eq!(counts, [3, 2], "requests are distributed round robin");
    // A zero lane count still yields a valid lane.
    let mut scheduler = DecodeScheduler::new(0);
    assert_eq!(scheduler.lane(), 0);
}

#[test]
fn svg_external_image_references_are_ignored() {
    // `<image href="file:///…">` must not be read. The renderer still
    // produces a (transparent where the image would be) raster.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10">
        <rect width="20" height="10" fill="#00ff00"/>
        <image href="file:///C:/Windows/win.ini" x="0" y="0" width="20" height="10"/>
        <image xlink:href="\\server\share\x.png" x="0" y="0" width="20" height="10"/>
        <image href="https://example.com/x.png" x="0" y="0" width="20" height="10"/>
    </svg>"##;
    let decoded = decode_bytes(svg, 20, 10).expect("decode svg");
    assert_eq!((decoded.width(), decoded.height()), (20, 10));
    // The green rectangle is visible; the external images contributed
    // nothing (and were never opened).
    let pixel = &decoded.pixels()[..4];
    assert_eq!(pixel, &[0, 255, 0, 255], "unexpected pixel: {pixel:?}");
}

#[test]
fn svg_raster_targets_are_bounded() {
    let svg = br#"<svg width="10" height="10"></svg>"#;
    assert!(decode_bytes(svg, 20_000, 20_000).is_err());
    assert!(decode_bytes(svg, 0, 10).is_err());
}

#[test]
fn duplicate_decode_requests_are_merged_while_pending() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-shared-images-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("tiny.png");
    std::fs::write(&path, red_png(2, 2)).expect("write png");
    let shared = SharedImages::new(1024 * 1024);
    let source = ImageSource::Local(path.clone());
    let (width, height) = shared.probe(&source).expect("probe");
    assert_eq!((width, height), (2, 2));
    let first = shared
        .request_decode(&source, 2, 2)
        .expect("first request is queued");
    assert!(
        shared.request_decode(&source, 2, 2).is_none(),
        "a pending decode was queued twice"
    );
    let image = decode_image(&first).expect("decode");
    shared.finish(first.key.clone(), Ok(image));
    assert!(shared.cached(&first.key).is_some());
    assert!(
        shared.request_decode(&source, 2, 2).is_none(),
        "a cached image was requested again"
    );
    // Failure entries are remembered, so a broken image is not retried on
    // every frame.
    let failed_key = shared.key_for(&source, 3, 3).expect("key");
    shared.finish(failed_key.clone(), Err("broken".to_owned()));
    assert_eq!(shared.failure(&failed_key).as_deref(), Some("broken"));
    assert!(
        shared.request_decode(&source, 3, 3).is_none(),
        "a failed decode was requested again"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn dimension_and_failure_caches_are_bounded() {
    let shared = SharedImages::new(1024);
    // Directly exercise the bounded maps through the handle's internals.
    {
        let mut book = shared.inner.lock().expect("lock");
        for index in 0..(MAX_CACHE_ENTRIES + 40) {
            book.dimensions
                .insert((format!("p{index}"), 1, 1), (index as u32, 1));
            book.failures.insert(
                ImageKey {
                    path: PathBuf::from(format!("f{index}")),
                    mtime: 1,
                    width: 1,
                    height: 1,
                },
                FailureCacheEntry::permanent("x".to_owned()),
            );
        }
    }
    assert_eq!(shared.cached_dimension_count(), MAX_CACHE_ENTRIES);
    assert_eq!(shared.cached_failure_count(), MAX_CACHE_ENTRIES);
}

#[test]
fn probe_failures_are_cached_and_cleared_on_invalidate_or_clear() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-probe-failures-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let shared = SharedImages::new(1024 * 1024);

    // Missing files cache their failure: repeated probes (e.g. multiple
    // calls per frame: draw_image_tab + image_view_for) do not re-stat.
    let missing = dir.join("missing.png");
    let source = ImageSource::Local(missing.clone());
    assert!(shared.probe(&source).is_err());
    assert_eq!(shared.cached_probe_failure_count(), 1);
    assert!(shared.probe(&source).is_err());
    assert_eq!(
        shared.cached_probe_failure_count(),
        1,
        "missing-file probe failure was not cached"
    );
    // A newly created file is picked up after the reload invalidation.
    std::fs::write(&missing, red_png(2, 2)).expect("write png");
    assert!(
        shared.probe(&source).is_err(),
        "cached failure must persist until invalidation"
    );
    shared.invalidate_path(&missing);
    assert_eq!(shared.cached_probe_failure_count(), 0);
    assert_eq!(shared.probe(&source).expect("probe after reload"), (2, 2));

    // Malformed SVG probe failures are cached per (path, mtime, size)
    // instead of re-reading/parsing the file on every frame.
    let broken = dir.join("broken.svg");
    std::fs::write(&broken, b"not an svg").expect("write broken svg");
    let svg_source = ImageSource::Local(broken.clone());
    assert!(shared.probe(&svg_source).is_err());
    assert!(shared.probe(&svg_source).is_err());
    assert_eq!(shared.cached_probe_failure_count(), 1);
    std::fs::write(&broken, br#"<svg width="8" height="4"></svg>"#).expect("write valid svg");
    shared.invalidate_path(&broken);
    assert_eq!(shared.probe(&svg_source).expect("valid svg"), (8, 4));

    // Clearing the settings cache drops remembered probe failures too.
    let missing_again = dir.join("missing2.png");
    assert!(shared.probe(&ImageSource::Local(missing_again)).is_err());
    assert!(shared.cached_probe_failure_count() >= 1);
    shared.clear();
    assert_eq!(shared.cached_probe_failure_count(), 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn invalidate_path_clears_decode_failures_and_allows_retry() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-decode-failure-invalidate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("image.png");
    std::fs::write(&path, red_png(2, 2)).expect("write png");
    let shared = SharedImages::new(1024 * 1024);
    let source = ImageSource::Local(path.clone());
    let key = shared.key_for(&source, 2, 2).expect("key");
    shared.finish(key.clone(), Err("broken".to_owned()));
    assert_eq!(shared.failure(&key).as_deref(), Some("broken"));
    assert!(shared.request_decode(&source, 2, 2).is_none());
    assert_eq!(shared.cached_failure_count(), 1);

    shared.invalidate_path(&path);
    assert_eq!(shared.failure(&key), None);
    assert_eq!(shared.cached_failure_count(), 0);
    let request = shared
        .request_decode(&source, 2, 2)
        .expect("failure cleared: decode should be queued again");
    let image = decode_image(&request).expect("decode");
    shared.finish(request.key.clone(), Ok(image));
    assert!(shared.cached(&key).is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn transient_io_decode_failures_expire_while_format_failures_stay() {
    let shared = SharedImages::new(1024 * 1024);
    let key = ImageKey {
        path: PathBuf::from("locked.png"),
        mtime: 1,
        width: 2,
        height: 2,
    };
    let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "locked");
    shared.finish(key.clone(), Err(transient_io_error(&error)));
    assert_eq!(shared.failure(&key).as_deref(), Some("locked"));
    {
        let book = shared.inner.lock().expect("lock");
        let entry = book.failures.peek(&key).expect("cached failure");
        assert!(
            entry.expires_at_ms.is_some(),
            "transient I/O failure must expire"
        );
    }
    {
        let mut book = shared.inner.lock().expect("lock");
        book.failures.insert(
            key.clone(),
            FailureCacheEntry {
                reason: "locked".to_owned(),
                expires_at_ms: Some(0),
            },
        );
    }
    assert_eq!(
        shared.failure(&key),
        None,
        "expired I/O failure must be cleared"
    );
    assert_eq!(shared.cached_failure_count(), 0);

    shared.finish(key.clone(), Err("invalid image".to_owned()));
    {
        let book = shared.inner.lock().expect("lock");
        let entry = book.failures.peek(&key).expect("cached failure");
        assert!(
            entry.expires_at_ms.is_none(),
            "format failure must stay cached"
        );
    }
    assert_eq!(shared.failure(&key).as_deref(), Some("invalid image"));
}

#[test]
fn missing_probe_failure_expires_and_recovers_without_invalidation() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-probe-ttl-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let shared = SharedImages::new(1024 * 1024);
    let missing = dir.join("appears-later.png");
    let source = ImageSource::Local(missing.clone());
    assert!(shared.probe(&source).is_err());
    assert_eq!(shared.cached_probe_failure_count(), 1);
    std::fs::write(&missing, red_png(2, 2)).expect("write png");
    // Still cached within the TTL window.
    assert!(shared.probe(&source).is_err());
    std::thread::sleep(std::time::Duration::from_millis(MISSING_PROBE_TTL_MS + 100));
    assert_eq!(
        shared
            .probe(&source)
            .expect("missing failure should expire"),
        (2, 2)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn io_probe_failures_expire_while_invalid_ones_stay_cached() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-probe-io-ttl-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let shared = SharedImages::new(1024 * 1024);

    // Missing/unreadable paths are I/O failures; malformed content is a
    // permanent decode failure.
    let missing = dir.join("missing.png");
    assert!(matches!(
        probe_file_dimensions(&missing, 0),
        Err(ProbeFailure::Io(_))
    ));
    let corrupt = dir.join("corrupt.png");
    std::fs::write(&corrupt, b"not an image").expect("write corrupt");
    assert!(matches!(
        probe_file_dimensions(&corrupt, 11),
        Err(ProbeFailure::Invalid(_))
    ));

    // Cached deadlines: I/O expires after the short TTL, decode stays put.
    let io = ProbeFailure::Io("busy".to_owned()).into_cache(1_000);
    assert_eq!(io.expires_at_ms, Some(1_000 + MISSING_PROBE_TTL_MS));
    let invalid = ProbeFailure::Invalid("bad".to_owned()).into_cache(1_000);
    assert_eq!(invalid.expires_at_ms, None);

    // A malformed SVG stays cached by (mtime, size) with no deadline.
    let broken_svg = dir.join("broken.svg");
    std::fs::write(&broken_svg, b"not an svg").expect("write broken svg");
    let svg_source = ImageSource::Local(broken_svg.clone());
    assert!(shared.probe(&svg_source).is_err());
    let (mtime, size) = shared.identity(&broken_svg).expect("identity");
    let svg_key = (path_key(&broken_svg), mtime, size);
    {
        let book = shared.inner.lock().expect("lock");
        let entry = book
            .probe_failures
            .peek(&svg_key)
            .expect("cached invalid failure");
        assert_eq!(
            entry.expires_at_ms, None,
            "decode failure must not expire while (mtime, size) is unchanged"
        );
    }

    // Keyed failures honour their deadline: expired I/O is retried, an
    // unexpired transient failure keeps returning the cached reason.
    let png = dir.join("ok.png");
    std::fs::write(&png, red_png(2, 2)).expect("write png");
    let png_source = ImageSource::Local(png.clone());
    let (mtime, size) = shared.identity(&png).expect("png identity");
    let png_key = (path_key(&png), mtime, size);
    {
        let mut book = shared.inner.lock().expect("lock");
        book.probe_failures.insert(
            png_key.clone(),
            ProbeCacheEntry {
                reason: "locked".to_owned(),
                expires_at_ms: Some(now_ms().saturating_sub(1)),
            },
        );
    }
    assert_eq!(
        shared.probe(&png_source).expect("expired failure retried"),
        (2, 2)
    );
    {
        let mut book = shared.inner.lock().expect("lock");
        book.dimensions.remove(&png_key);
        book.probe_failures.insert(
            png_key,
            ProbeCacheEntry {
                reason: "locked".to_owned(),
                expires_at_ms: Some(now_ms().saturating_add(10_000)),
            },
        );
    }
    assert_eq!(shared.probe(&png_source).unwrap_err(), "locked");
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(windows)]
#[test]
fn transient_io_probe_failure_expires_and_recovers() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = std::env::temp_dir().join(format!(
        "qmdv-probe-lock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("locked.png");
    std::fs::write(&path, red_png(2, 2)).expect("write png");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .expect("exclusive lock");
    let shared = SharedImages::new(1024 * 1024);
    let source = ImageSource::Local(path.clone());
    assert!(shared.probe(&source).is_err(), "locked file must fail");
    let (mtime, size) = shared.identity(&path).expect("identity");
    let key = (path_key(&path), mtime, size);
    {
        let book = shared.inner.lock().expect("lock");
        let entry = book.probe_failures.peek(&key).expect("cached I/O failure");
        assert!(
            entry.expires_at_ms.is_some(),
            "transient I/O failure must use the short TTL"
        );
    }
    drop(lock);
    std::thread::sleep(std::time::Duration::from_millis(MISSING_PROBE_TTL_MS + 100));
    assert_eq!(shared.probe(&source).expect("recovered"), (2, 2));
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(windows)]
#[test]
fn invalidate_path_matches_normalized_windows_spellings() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-probe-norm-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let shared = SharedImages::new(1024 * 1024);
    let missing = dir.join("normalized.png");
    let source = ImageSource::Local(missing.clone());
    assert!(shared.probe(&source).is_err());
    assert_eq!(shared.cached_probe_failure_count(), 1);
    std::fs::write(&missing, red_png(2, 2)).expect("write png");
    // Invalidate using forward slashes and upper-case ASCII letters: the
    // normalized key must still match the cached failure entry.
    let raw = missing
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_uppercase();
    shared.invalidate_path(Path::new(&raw));
    assert_eq!(shared.cached_probe_failure_count(), 0);
    assert_eq!(
        shared
            .probe(&source)
            .expect("probe after normalized invalidation"),
        (2, 2)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn engine_svg_data_images_are_never_decoded() {
    // A 1×1 transparent PNG embedded as a data URI: mermaid.js output must
    // not be able to smuggle an image bomb through `render_svg`.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==" width="10" height="10"/></svg>"##;
    let image = render_svg(svg, 10, 10).expect("render");
    assert_eq!((image.width(), image.height()), (10, 10));
    assert!(
        image.pixels().chunks_exact(4).all(|pixel| pixel[3] == 0),
        "the data URI image was rasterized"
    );
}

#[test]
fn render_svg_rejects_oversized_targets() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"#;
    assert!(render_svg(svg, MAX_SVG_RASTER_DIMENSION + 1, 10).is_err());
    assert!(render_svg(svg, 10, MAX_SVG_RASTER_DIMENSION + 1).is_err());
    assert!(render_svg(svg, 0, 10).is_err());
}

#[test]
fn remote_decode_size_preserves_aspect_and_bounds_the_lru() {
    assert_eq!(remote_decode_size((100, 20)), (100, 20));
    let (width, height) = remote_decode_size((8000, 4000));
    assert!(width <= MAX_SVG_RASTER_DIMENSION);
    assert!(height <= MAX_SVG_RASTER_DIMENSION);
    assert!(u64::from(width) * u64::from(height) <= MAX_REMOTE_DECODE_PIXELS);
    let ratio = f64::from(width) / f64::from(height);
    assert!((ratio - 2.0).abs() < 0.02, "aspect ratio changed: {ratio}");
}

#[test]
fn probe_and_decode_image_bytes_handle_rasters_and_remote_svg() {
    let png = red_png(8, 4);
    assert_eq!(probe_image_bytes(&png), Ok((8, 4)));
    let decoded = decode_image_bytes(&png, 16, 8).expect("decode raster bytes");
    assert_eq!((decoded.width(), decoded.height()), (16, 8));
    assert_eq!(&decoded.pixels()[..4], &[255, 0, 0, 255]);

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="10"></svg>"#;
    assert_eq!(probe_image_bytes(svg), Ok((40, 10)));
    let decoded = decode_image_bytes(svg, 20, 5).expect("decode svg bytes");
    assert_eq!((decoded.width(), decoded.height()), (20, 5));
    assert!(probe_image_bytes(b"not an image").is_err());
    assert!(decode_image_bytes(b"not an image", 4, 4).is_err());
}

#[test]
fn remote_svg_decode_disables_local_external_and_data_images() {
    // 1×1 opaque red PNG as a data URI.
    let png = red_png(1, 1);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <image href="file:///C:/Windows/win.ini" width="20" height="10"/>
            <image href="\\server\share\x.png" width="20" height="10"/>
            <image href="https://example.com/x.png" width="20" height="10"/>
            <image href="data:image/png;base64,{}" width="20" height="10"/>
        </svg>"##,
        base64_encode(&png)
    );
    let decoded = decode_image_bytes(svg.as_bytes(), 20, 10).expect("decode svg");
    assert!(
        decoded.pixels().chunks_exact(4).all(|pixel| pixel[3] == 0),
        "remote SVG <image> references must not be resolved"
    );
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn remote_results_populate_natural_dimensions_and_shared_lru() {
    let images = SharedImages::new(1024 * 1024);
    let url = "https://example.com/badge.svg";
    let source = ImageSource::Remote(url.to_owned());
    let request = images
        .request_decode(&source, 480, 200)
        .expect("first remote request is queued");
    assert_eq!(request.key.path, PathBuf::from(url));
    assert_eq!(request.key.mtime, REMOTE_MTIME);
    assert_eq!((request.key.width, request.key.height), (480, 200));
    assert!(
        images.request_decode(&source, 480, 200).is_none(),
        "pending remote request must be merged"
    );

    let natural = (100, 20);
    let (width, height) = remote_decode_size(natural);
    assert_eq!((width, height), (100, 20));
    let image = Arc::new(
        DecodedImage::new(width, height, vec![255; (width * height * 4) as usize])
            .expect("decoded image"),
    );
    let generation = images.inner.lock().expect("lock").generation;
    images.finish_remote_success(generation, &request.key, url, natural, image);
    assert_eq!(images.remote_dimensions(url), Some((100, 20)));
    let key = images.key_for(&source, width, height).expect("remote key");
    assert!(images.cached(&key).is_some());
    assert!(
        images.request_decode(&source, width, height).is_none(),
        "cached remote image must not be fetched again"
    );

    images.clear();
    assert_eq!(images.remote_dimensions(url), None);
    assert!(images.cached(&key).is_none());
}

#[test]
fn remote_network_failures_expire_while_permanent_failures_stay() {
    let images = SharedImages::new(1024 * 1024);
    let url = "https://example.com/flaky.png";
    let source = ImageSource::Remote(url.to_owned());
    let request = images.request_decode(&source, 320, 180).expect("queued");
    let generation = images.inner.lock().expect("lock").generation;

    images.finish_remote_failure(generation, &request.key, true, "timeout".to_owned());
    assert_eq!(images.failure(&request.key).as_deref(), Some("timeout"));
    assert!(images.request_decode(&source, 320, 180).is_none());
    {
        let book = images.inner.lock().expect("lock");
        let entry = book.failures.peek(&request.key).expect("cached failure");
        assert!(
            entry.expires_at_ms.is_some(),
            "network failure must carry a TTL"
        );
    }
    // Simulate expiry: the next request retries.
    {
        let mut book = images.inner.lock().expect("lock");
        book.failures.insert(
            request.key.clone(),
            FailureCacheEntry {
                reason: "timeout".to_owned(),
                expires_at_ms: Some(0),
            },
        );
    }
    assert_eq!(images.failure(&request.key), None);
    let retry = images
        .request_decode(&source, 320, 180)
        .expect("expired transient failure retries");

    images.finish_remote_failure(generation, &retry.key, false, "HTTP 404".to_owned());
    assert_eq!(images.failure(&retry.key).as_deref(), Some("HTTP 404"));
    {
        let book = images.inner.lock().expect("lock");
        let entry = book.failures.peek(&retry.key).expect("cached failure");
        assert!(
            entry.expires_at_ms.is_none(),
            "4xx/invalid failures stay cached until clear"
        );
    }
    assert!(
        images.request_decode(&source, 320, 180).is_none(),
        "permanent failure must not refetch"
    );
    images.clear();
    assert!(images.failure(&retry.key).is_none());
}

fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn webview_iso_image(brand: &[u8; 4], width: u32, height: u32) -> Vec<u8> {
    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(brand);
    ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"mif1");
    let ftyp = box_bytes(b"ftyp", &ftyp_payload);
    let mut ispe_payload = vec![0u8; 4];
    ispe_payload.extend_from_slice(&width.to_be_bytes());
    ispe_payload.extend_from_slice(&height.to_be_bytes());
    let ispe = box_bytes(b"ispe", &ispe_payload);
    let ipco = box_bytes(b"ipco", &ispe);
    let iprp = box_bytes(b"iprp", &ipco);
    let mut meta_payload = vec![0u8; 4];
    meta_payload.extend_from_slice(&iprp);
    let meta = box_bytes(b"meta", &meta_payload);
    [ftyp, meta].concat()
}

fn webview_cur(width: u8, height: u8) -> Vec<u8> {
    let mut out = vec![0u8, 0, 2, 0, 1, 0];
    out.extend_from_slice(&[width, height, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.push(0);
    out
}

#[test]
fn feature_enabled_pure_rust_formats_probe_and_decode() {
    let source = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        4,
        2,
        image::Rgba([255, 0, 0, 255]),
    ));
    for format in [
        image::ImageFormat::Bmp,
        image::ImageFormat::Ico,
        image::ImageFormat::Tiff,
        image::ImageFormat::Tga,
        image::ImageFormat::Qoi,
        image::ImageFormat::Pnm,
    ] {
        let mut encoded = std::io::Cursor::new(Vec::new());
        source
            .write_to(&mut encoded, format)
            .unwrap_or_else(|error| panic!("encode {format:?}: {error}"));
        let bytes = encoded.into_inner();
        assert_eq!(probe_image_bytes(&bytes), Ok((4, 2)), "probe {format:?}");
        let status = decode_image_bytes_status(&bytes, 8, 4)
            .unwrap_or_else(|error| panic!("decode {format:?}: {error}"));
        match status {
            ImageDecodeStatus::Decoded(image) => {
                assert_eq!((image.width(), image.height()), (8, 4));
            }
            ImageDecodeStatus::NeedsWebView => panic!("{format:?} must stay Pure Rust"),
        }
    }
    // Non-image text/HTML/JS must still be rejected.
    for text in [
        b"<html><body>hello</body></html>".as_slice(),
        b"console.log('hi');".as_slice(),
        b"plain text file\n".as_slice(),
    ] {
        assert!(!is_webview_image_bytes(text));
        assert!(probe_image_bytes(text).is_err(), "accepted {text:?}");
        assert!(decode_image_bytes_status(text, 8, 8).is_err());
    }
}

#[test]
fn webview_fallback_formats_probe_and_report_needs_webview() {
    for (brand, expected) in [
        (b"avif", (64, 32)),
        (b"avis", (64, 32)),
        (b"heic", (64, 32)),
        (b"heix", (64, 32)),
        (b"hevc", (64, 32)),
        (b"mif1", (64, 32)),
        (b"msf1", (64, 32)),
    ] {
        let bytes = webview_iso_image(brand, expected.0, expected.1);
        assert!(is_iso_bmff_image_bytes(&bytes), "{brand:?}");
        assert!(is_webview_image_bytes(&bytes), "{brand:?}");
        assert_eq!(
            webview_image_dimensions(&bytes),
            Some(expected),
            "{brand:?}"
        );
        assert_eq!(probe_image_bytes(&bytes), Ok(expected), "{brand:?}");
        match decode_image_bytes_status(&bytes, 32, 16).expect("status") {
            ImageDecodeStatus::NeedsWebView => {}
            ImageDecodeStatus::Decoded(_) => panic!("{brand:?} must need WebView"),
        }
    }
    let cur = webview_cur(32, 16);
    assert!(is_webview_image_bytes(&cur));
    assert_eq!(webview_image_dimensions(&cur), Some((32, 16)));
    assert_eq!(probe_image_bytes(&cur), Ok((32, 16)));
    assert!(matches!(
        decode_image_bytes_status(&cur, 32, 16),
        Ok(ImageDecodeStatus::NeedsWebView)
    ));
    // A plain MP4 brand with no image-compatible brand is not an image.
    let mut mp4_payload = Vec::new();
    mp4_payload.extend_from_slice(b"isom");
    mp4_payload.extend_from_slice(&0u32.to_be_bytes());
    mp4_payload.extend_from_slice(b"mp42");
    let mp4 = box_bytes(b"ftyp", &mp4_payload);
    assert!(!is_iso_bmff_image_bytes(&mp4));
    assert!(probe_image_bytes(&mp4).is_err());
}

#[test]
fn local_webview_image_requests_queue_once_and_finish_into_cache() {
    let dir = std::env::temp_dir().join(format!(
        "qmdv-webview-media-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("photo.avif");
    let avif = webview_iso_image(b"avif", 64, 32);
    std::fs::write(&path, &avif).expect("write avif");
    let images = SharedImages::new(1024 * 1024);
    let source = ImageSource::Local(path.clone());
    assert_eq!(images.probe(&source), Ok((64, 32)));
    assert!(
        images.request_decode(&source, 64, 32).is_none(),
        "webview fallback must not create a worker decode request"
    );
    let requests = images.take_webview_image_requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.natural, (64, 32));
    let key = request.key.clone();
    // Duplicate layout frames do not queue a second request while pending.
    assert!(images.request_decode(&source, 64, 32).is_none());
    assert!(images.take_webview_image_requests().is_empty());

    let png = red_png(8, 4);
    assert!(images.finish_webview_image_success(&key, 64, 32, &png));
    let cached = images.cached(&key).expect("cached webview raster");
    assert_eq!((cached.width(), cached.height()), (64, 32));
    assert!(images.request_decode(&source, 64, 32).is_none());
    assert!(images.take_webview_image_requests().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn webview_remote_success_stores_natural_dimensions_and_canonical_cache() {
    let images = SharedImages::new(1024 * 1024);
    let url = "https://example.com/photo.avif";
    let source = ImageSource::Remote(url.to_owned());
    assert!(images.request_decode(&source, 480, 200).is_none());
    let requests = images.take_webview_image_requests();
    assert_eq!(requests.len(), 1);
    let request_key = requests[0].key.clone();
    let png = red_png(8, 4);
    assert!(images.finish_webview_image_success(&request_key, 200, 100, &png));
    assert_eq!(images.remote_dimensions(url), Some((200, 100)));
    let canonical = ImageKey {
        path: PathBuf::from(url),
        mtime: REMOTE_MTIME,
        width: 200,
        height: 100,
    };
    let cached = images.cached(&canonical).expect("canonical remote cache");
    assert_eq!((cached.width(), cached.height()), (200, 100));
}

#[test]
fn webview_remote_failure_records_target_key_to_avoid_refetch_loop() {
    let url = "https://example.com/broken.avif";
    let source = ImageSource::Remote(url.to_owned());

    // Decode failure records failure on both the placeholder key and the
    // canonical target key (after remote_dimensions is updated).
    let images = SharedImages::new(1024 * 1024);
    assert!(images.request_decode(&source, 480, 200).is_none());
    let requests = images.take_webview_image_requests();
    assert_eq!(requests.len(), 1);
    let request_key = requests[0].key.clone();
    assert!(!images.finish_webview_image_success(&request_key, 200, 100, b"not a png"));
    let target_key = remote_image_key(url, 200, 100);
    assert!(images.failure(&target_key).is_some());
    assert!(images.failure(&request_key).is_some());
    assert!(images.request_decode(&source, 200, 100).is_none());
    assert!(images.take_webview_image_requests().is_empty());

    // LRU overflow also records failure on the canonical target key.
    let tiny = SharedImages::new(64);
    assert!(tiny.request_decode(&source, 480, 200).is_none());
    let requests = tiny.take_webview_image_requests();
    assert_eq!(requests.len(), 1);
    let request_key = requests[0].key.clone();
    let png = red_png(8, 4);
    assert!(!tiny.finish_webview_image_success(&request_key, 200, 100, &png));
    assert!(tiny.failure(&target_key).is_some());
    assert!(tiny.failure(&request_key).is_some());
    assert!(tiny.request_decode(&source, 200, 100).is_none());
    assert!(tiny.take_webview_image_requests().is_empty());
}

#[test]
fn webview_failure_is_cached_and_never_retried() {
    let images = SharedImages::new(1024 * 1024);
    let key = ImageKey {
        path: PathBuf::from("broken.avif"),
        mtime: 1,
        width: 32,
        height: 32,
    };
    assert!(images.finish_webview_image_failure(&key, "decode failed"));
    assert!(images.failure(&key).is_some());
    // The failed key blocks future decode queues for the same identity.
    assert!(
        images
            .request_decode(&ImageSource::Local(PathBuf::from("broken.avif")), 32, 32)
            .is_none()
    );
    assert!(images.take_webview_image_requests().is_empty());
}

#[test]
fn image_data_urls_use_image_mimes_and_reject_non_images() {
    let avif = webview_iso_image(b"avif", 64, 32);
    let url = image_data_url(&avif).expect("avif data url");
    assert!(url.starts_with("data:image/avif;base64,"));
    let cur = webview_cur(32, 16);
    assert!(
        image_data_url(&cur)
            .expect("cur data url")
            .starts_with("data:image/x-icon;base64,")
    );
    let png = red_png(4, 2);
    let png_url = image_data_url(&png).expect("png data url");
    assert!(png_url.starts_with("data:image/png;base64,"));
    let encoded = png_url.split_once(',').expect("comma").1;
    assert_eq!(
        crate::math::decode_base64(encoded).expect("base64 roundtrip"),
        png
    );
    assert!(image_data_url(b"<html>not an image</html>").is_err());
    assert!(image_data_url(b"console.log(1)").is_err());
}

fn synthetic_two_frame_gif(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut buf);
        let f1 = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 255]));
        let f2 = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 255, 255]));
        encoder
            .encode_frames([
                image::Frame::from_parts(f1, 0, 0, image::Delay::from_numer_denom_ms(50, 1)),
                image::Frame::from_parts(f2, 0, 0, image::Delay::from_numer_denom_ms(80, 1)),
            ])
            .expect("encode gif");
    }
    buf
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(&crc_input).to_be_bytes());
}

fn extract_png_idat(png: &[u8]) -> Vec<u8> {
    let mut pos = 8;
    let mut idat = Vec::new();
    while pos + 8 <= png.len() {
        let len = u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
        let ty = &png[pos + 4..pos + 8];
        let data = &png[pos + 8..pos + 8 + len];
        if ty == b"IDAT" {
            idat.extend_from_slice(data);
        }
        pos += 12 + len;
    }
    idat
}

fn synthetic_two_frame_apng(w: u32, h: u32) -> Vec<u8> {
    let encode_png = |rgba: [u8; 4]| -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    };
    let p1 = encode_png([255, 0, 0, 255]);
    let p2 = encode_png([0, 255, 0, 255]);
    let idat1 = extract_png_idat(&p1);
    let idat2 = extract_png_idat(&p2);

    let mut apng = Vec::from(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_png_chunk(&mut apng, b"IHDR", &ihdr);

    let mut actl = Vec::with_capacity(8);
    actl.extend_from_slice(&2u32.to_be_bytes()); // num_frames = 2
    actl.extend_from_slice(&0u32.to_be_bytes()); // num_plays = infinite
    push_png_chunk(&mut apng, b"acTL", &actl);

    let make_fctl = |seq: u32, delay_num: u16, delay_den: u16| -> Vec<u8> {
        let mut d = Vec::with_capacity(26);
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&w.to_be_bytes());
        d.extend_from_slice(&h.to_be_bytes());
        d.extend_from_slice(&0u32.to_be_bytes());
        d.extend_from_slice(&0u32.to_be_bytes());
        d.extend_from_slice(&delay_num.to_be_bytes());
        d.extend_from_slice(&delay_den.to_be_bytes());
        d.push(0); // dispose_op: none
        d.push(0); // blend_op: source
        d
    };

    push_png_chunk(&mut apng, b"fcTL", &make_fctl(0, 40, 1000));
    push_png_chunk(&mut apng, b"IDAT", &idat1);
    push_png_chunk(&mut apng, b"fcTL", &make_fctl(1, 70, 1000));
    let mut fdat = Vec::with_capacity(4 + idat2.len());
    fdat.extend_from_slice(&2u32.to_be_bytes());
    fdat.extend_from_slice(&idat2);
    push_png_chunk(&mut apng, b"fdAT", &fdat);
    push_png_chunk(&mut apng, b"IEND", &[]);
    apng
}

#[test]
fn decodes_animated_gif_and_apng_with_delays_and_deadlines() {
    let gif = synthetic_two_frame_gif(4, 4);
    let decoded_gif = decode_bytes(&gif, 4, 4).expect("decode animated gif");
    assert!(decoded_gif.is_animated());
    assert_eq!(decoded_gif.frame_count(), 2);
    assert_eq!(decoded_gif.byte_len(), 2 * 4 * 4 * 4);
    assert_eq!(decoded_gif.frame_delay_ms(0), Some(50));
    assert_eq!(decoded_gif.frame_delay_ms(1), Some(80));
    assert_eq!(decoded_gif.pixels_at(0)[0], 255);
    assert_eq!(decoded_gif.pixels_at(60)[2], 255);

    let apng = synthetic_two_frame_apng(4, 4);
    let decoded_apng = decode_bytes(&apng, 4, 4).expect("decode animated apng");
    assert!(decoded_apng.is_animated());
    assert_eq!(decoded_apng.frame_count(), 2);
    assert_eq!(decoded_apng.byte_len(), 2 * 4 * 4 * 4);
    assert_eq!(decoded_apng.frame_delay_ms(0), Some(40));
    assert_eq!(decoded_apng.frame_delay_ms(1), Some(70));
    assert_eq!(decoded_apng.pixels_at(0)[0], 255);
    assert_eq!(decoded_apng.pixels_at(50)[1], 255);

    // SharedImages deadline reports None when static, Some(deadline) when animated.
    let images = SharedImages::new(1024);
    let key = ImageKey {
        path: PathBuf::from("anim.gif"),
        mtime: 1,
        width: 4,
        height: 4,
    };
    let now = Instant::now();
    assert!(images.next_animation_deadline(now).is_none());
    images.finish(key.clone(), Ok(decoded_gif));
    assert_eq!(images.cache_used_bytes(), 2 * 4 * 4 * 4);
    assert!(images.next_animation_deadline(now).is_none());
    images.mark_visible_animation(key);
    let deadline = images.next_animation_deadline(now).expect("deadline");
    assert!(deadline > now);
    images.clear_visible_animations();
    assert!(images.next_animation_deadline(now).is_none());
}
