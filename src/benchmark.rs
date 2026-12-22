use std::io::{self, Write};
use std::time::{Duration, Instant};

use wooble_core::BrowserCore;
use wooble_engine::create_backend;
use wooble_lang::WoobleRuntime;

const FIXTURE: &str = "data:text/html,<title>Wooble fixture</title><main><h1>Browser fixture</h1><p>A static local document for the headless resource measurement.</p></main>";

/// Heavy SPA-like fixture: 15,000 cards, a JS object graph with garbage and a 4 MiB buffer.
/// `#` and `%` must stay escaped, a bare `#` would cut the page off there.
/// Memory measurements then reflect real-world web apps rather than empty pages.
const HEAVY_FIXTURE: &str = concat!(
    "data:text/html,<!doctype html><title>Wooble heavy fixture</title>",
    "<style>body{margin:0;font:14px sans-serif}.card{padding:6px;border-bottom:1px solid %23ddd}</style>",
    "<canvas id='c' width='640' height='360'></canvas><div id='feed'></div>",
    "<script>",
    "window.__payload = new Uint8Array(4 * 1024 * 1024);",
    "for (let i = 0; i < window.__payload.length; i += 4096) window.__payload[i] = i & 255;",
    "const ctx = document.getElementById('c').getContext('2d');",
    "if (ctx) { ctx.fillStyle = '%233366ff'; ctx.fillRect(0, 0, 640, 360); }",
    "const frag = document.createDocumentFragment();",
    "for (let i = 0; i < 15000; i++) { const d = document.createElement('div'); d.className='card'; d.innerHTML = '<b>Feed item %23' + i + '</b> <span>by <i>user ' + i %25 97 + '</i></span>'; frag.appendChild(d); }",
    "document.getElementById('feed').appendChild(frag);",
    "window.__state = Array.from({ length: 150000 }, (_, i) => ({ id: i, name: 'item ' + i, tags: [i, i + 1] }));",
    "for (let i = 0; i < 40; i++) JSON.parse(JSON.stringify(window.__state.slice(0, 20000)));",
    "document.title = 'Wooble heavy ready';",
    "</script>",
);

pub fn run(count: usize) -> Result<(), Box<dyn std::error::Error>> {
    run_fixture(count, FIXTURE, "Wooble fixture")
}

pub fn run_heavy(count: usize) -> Result<(), Box<dyn std::error::Error>> {
    run_fixture(count, HEAVY_FIXTURE, "Wooble heavy ready")
}

fn run_fixture(
    count: usize,
    fixture: &str,
    expected_title: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if !matches!(count, 1 | 10 | 30) {
        return Err("Benchmark fixture accepts 1, 10 or 30 tabs".into());
    }
    let start = Instant::now();
    let script = WoobleRuntime::default_runtime();
    let mut core = BrowserCore::new(create_backend(true));
    let first = core.open_url_in_workspace(0, fixture.into(), true, &script);
    let mut visible = vec![first];
    for index in 1..count {
        let id = core.open_url_in_workspace(0, format!("{fixture}#{index}"), false, &script);
        if index == 1 {
            core.set_split_tab(Some(id));
            visible.push(id);
        } else {
            core.hibernate_tab(id);
        }
    }
    core.ram_monitor.trim();
    while start.elapsed() < Duration::from_secs(30) {
        core.tick(&script);
        if visible.iter().all(|&id| {
            core.engine.frame_buffer(id).is_some()
                && core
                    .tab(id)
                    .is_some_and(|tab| tab.title == expected_title)
        }) {
            println!("READY {} {}", start.elapsed().as_millis(), core.tabs.len());
            io::stdout().flush()?;
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                core.tick(&script);
                std::thread::sleep(Duration::from_millis(30));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("Benchmark fixture never rendered".into())
}
