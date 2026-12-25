use wooble_lang::WoobleRuntime;
use wooble_types::ScriptEngine;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Test,
    Playback,
    Search,
}

/// Jumps back to the second second, which the rest of the check then has to play through again.
const SEEK_CHECK: &str = r#"
const seek = () => {
    const video = document.querySelector("video.html5-main-video");
    if (!video || video.readyState < 2) return setTimeout(seek, 500);
    window.woobleSeek = "pending";
    video.addEventListener("seeked", () => { window.woobleSeek = "done at " + video.currentTime; }, { once: true });
    video.currentTime = 2;
};
seek();
"#;

pub fn run(mode: Mode) {
    use std::time::{Duration, Instant};
    let packaged_check = mode != Mode::Test;
    let mut engine = super::create_backend(true);
    if std::env::var_os("WOOBLE_TEST_NO_SHIELD").is_none() {
        engine.set_request_filter(WoobleRuntime::default_runtime().snapshot_request_filter());
    }
    engine.set_visible_views(&[1]);
    if std::env::var_os("WOOBLE_TEST_GPU").is_some() {
        engine.set_tab_renderer(1, wooble_types::RendererMode::Gpu);
    }
    let local_media = if packaged_check {
        None
    } else {
        std::env::var("WOOBLE_TEST_MEDIA_URL").ok()
    };
    let video = mode == Mode::Playback
        || (mode == Mode::Test && std::env::var_os("WOOBLE_TEST_YOUTUBE_VIDEO").is_some());
    let search = mode == Mode::Search
        || (mode == Mode::Test && std::env::var_os("WOOBLE_TEST_YOUTUBE_SEARCH").is_some());
    let test_url = (mode != Mode::Search)
        .then(|| std::env::var("WOOBLE_TEST_URL").ok())
        .flatten();
    let url = if let Some(url) = test_url.as_deref() {
        url
    } else if search {
        "https://www.youtube.com/results?search_query=windy31"
    } else if let Some(url) = local_media.as_deref() {
        url
    } else if video {
        "https://www.youtube.com/watch?v=jNQXAC9IVRw"
    } else {
        "https://www.youtube.com/"
    };
    // WOOBLE_TEST_SIZE=1920x1080 profiles a realistic window instead of the small default.
    let (width, height) = std::env::var("WOOBLE_TEST_SIZE")
        .ok()
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1200, 800));
    if let Some(mib) = std::env::var("WOOBLE_TEST_RAM_BUDGET").ok().and_then(|v| v.parse().ok()) {
        engine.set_ram_budget_mib(Some(mib));
    }
    engine.set_screen([width as i32, height as i32], [0, 0, width as i32, height as i32]);
    engine.create_view(1, url, width, height, true);
    // WOOBLE_TEST_SCRIPT=path runs a page script after 16 seconds, e.g. to seek or change videos.
    let mut script = std::env::var("WOOBLE_TEST_SCRIPT")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .or_else(|| (mode == Mode::Playback).then(|| SEEK_CHECK.to_string()));
    let mut busy = Duration::ZERO;
    let mut tick_times = Vec::new();
    let mut frame_intervals = Vec::new();
    let mut last_frame = None;
    let mut last_generation = None;
    let start = Instant::now();
    let timeout = std::env::var("WOOBLE_SMOKE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(if packaged_check {
            40
        } else if search {
            24
        } else {
            15
        })
        .max(5);
    let mut probes = (3..timeout)
        .step_by(if packaged_check { 2 } else { 5 })
        .peekable();
    let action_at = if packaged_check {
        16
    } else {
        timeout.saturating_sub(4).clamp(4, 16)
    };
    let mut clicked = false;
    let profile_memory = std::env::var_os("WOOBLE_TEST_MEMORY_PROFILE").is_some();
    let mut memory_monitor = wooble_core::ram::RamMonitor::new();
    let mut next_memory_probe = 10u64;
    let mut memory_report_requested = false;
    while start.elapsed() < Duration::from_secs(timeout) {
        let tick = Instant::now();
        engine.tick();
        let tick_time = tick.elapsed();
        busy += tick_time;
        tick_times.push(tick_time);
        if let Some(generation) = engine.frame_buffer(1).map(|frame| frame.generation)
            && last_generation != Some(generation)
        {
            let now = Instant::now();
            if let Some(previous) = last_frame {
                frame_intervals.push(now.duration_since(previous));
            }
            last_frame = Some(now);
            last_generation = Some(generation);
        }
        let _ = engine.drain_events();
        let elapsed_secs = start.elapsed().as_secs();
        if profile_memory
            && !memory_report_requested
            && elapsed_secs >= next_memory_probe.saturating_sub(1)
        {
            engine.request_memory_report();
            memory_report_requested = true;
        }
        if profile_memory && elapsed_secs >= next_memory_probe {
            println!(
                "MEMORY {elapsed_secs}s RSS {:.1} MiB report {:?}",
                memory_monitor.process_ram_mb(),
                engine.memory_report()
            );
            if std::env::var_os("WOOBLE_TEST_MEMORY_PRESSURE").is_some() {
                engine.trigger_memory_pressure();
            }
            memory_report_requested = false;
            next_memory_probe += 10;
        }
        if !video && !search && local_media.is_none() && !clicked && elapsed_secs >= action_at
        {
            use wooble_engine::{EngineInput, EngineModifiers, EngineMouseButton};
            let (x, y) = (36.0, 28.0);
            let button = EngineMouseButton::Left;
            let modifiers = EngineModifiers::default();
            engine.send_input(1, EngineInput::MouseMove { x, y });
            engine.send_input(
                1,
                EngineInput::MouseDown {
                    x,
                    y,
                    button,
                    modifiers,
                },
            );
            engine.send_input(
                1,
                EngineInput::MouseUp {
                    x,
                    y,
                    button,
                    modifiers,
                },
            );
            clicked = true;
        }
        if probes
            .next_if(|t| elapsed_secs >= *t)
            .is_some()
        {
            engine.probe_page(1);
        }
        if elapsed_secs >= action_at
            && let Some(source) = script.take()
        {
            let current = engine.view_info(1).map_or_else(|| url.to_string(), |view| view.url.clone());
            engine.inject_page_content(1, &current, vec![wooble_engine::PageInjection::JavaScript(source)]);
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    let rows = engine.diagnostics(1);
    println!("{}", rows.join("\n"));
    if let Some(path) = std::env::var_os("WOOBLE_TEST_FRAME") {
        let frame = engine
            .frame_buffer(1)
            .expect("no rendered frame buffer available");
        println!("Frame {}x{}", frame.width, frame.height);
        std::fs::write(path, &frame.rgba).unwrap();
    }
    println!(
        "Renderer {:?}, frames {}, time inside tick() {busy:?}",
        engine.view_info(1).map(|v| v.renderer),
        engine.frame_buffer(1).map_or(0, |f| f.generation),
    );
    tick_times.sort_unstable();
    frame_intervals.sort_unstable();
    if let (Some(tick_p95), Some(frame_p95)) = (
        tick_times.get(tick_times.len().saturating_sub(1) * 95 / 100),
        frame_intervals.get(frame_intervals.len().saturating_sub(1) * 95 / 100),
    ) {
        println!(
            "Tick p95 {tick_p95:?}, page frame interval p95 {frame_p95:?}; frame intervals include loading and idle time"
        );
    }
    let closing = Instant::now();
    engine.destroy_view(1);
    println!("View closed in {:?}", closing.elapsed());
    assert!(rows.iter().any(|r| r.contains("[Probe] Document:")));
    if search {
        assert!(
            rows.iter().any(|row| {
                row.split_once("[Probe] YouTube search cards: ")
                    .and_then(|(_, visible)| visible.parse::<usize>().ok())
                    .is_some_and(|visible| visible > 0)
            }),
            "YouTube returned no visible search cards"
        );
    }
    if video || local_media.is_some() {
        let minimum_time = if packaged_check {
            16.0
        } else if video {
            8.0
        } else {
            1.0
        };
        let check_rows = if packaged_check {
            assert!(
                rows.iter()
                    .any(|row| row.contains("[Probe] YouTube title: Me at the zoo")),
                "the requested YouTube video did not load"
            );
            let seek_idx = rows
                .iter()
                .position(|row| row.contains("[Probe] Seek: done"))
                .expect("seeking in the YouTube video never finished");
            &rows[seek_idx + 1..]
        } else {
            &rows[..]
        };
        let decoded_frame = |row: &str| {
            row.split_once("[Probe] Playback: time=")
                .and_then(|(_, values)| values.split_once(' '))
                .is_some_and(|(time, rest)| {
                    time.parse::<f64>()
                        .is_ok_and(|seconds| seconds >= minimum_time)
                        && rest.contains("error=none")
                        && (!packaged_check
                            || rest.split_ascii_whitespace().any(|entry| {
                                entry.strip_prefix("duration=").is_some_and(|duration| {
                                    duration
                                        .parse::<f64>()
                                        .is_ok_and(|seconds| (18.0..=20.0).contains(&seconds))
                                })
                            }))
                        && rest.rsplit_once("width=").is_some_and(|(_, width)| {
                            width.parse::<u32>().is_ok_and(|pixels| pixels > 0)
                        })
                })
        };
        assert!(
            check_rows.iter().any(|row| decoded_frame(row)),
            "video never decoded and reached {minimum_time} seconds"
        );
    }
}
