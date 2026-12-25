//! Wooble Browser — lightweight native Rust shell + Servo engine bridge + Wooble Lang DSL.
// Without this Windows opens a console next to the browser window.
#![cfg_attr(all(windows, not(debug_assertions), not(test)), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

#[cfg(feature = "servo-backend")]
use wooble_engine::create_backend;
use wooble_engine::create_backend_with_profile;
use wooble_lang::{DEFAULT_SCRIPT, WoobleRuntime};
use wooble_types::ScriptEngine;

mod single_instance;
mod update;

#[cfg(feature = "servo-backend")]
mod benchmark;

#[cfg(feature = "servo-backend")]
mod youtube_diagnostic;

#[cfg(all(windows, feature = "servo-backend"))]
surfman::declare_surfman!();

/// Normalize a directory path for equality checks (case-insensitive on Windows).
fn normalized_path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    } else {
        stripped.trim_end_matches('/').to_string()
    }
}

fn is_dev_checkout(exe: &Path, cwd: &Path) -> bool {
    let Some(exe_dir) = exe.parent() else {
        return false;
    };
    if !cwd.join("Cargo.toml").is_file() {
        return false;
    }
    let exe_key = normalized_path_key(exe_dir);
    let target = cwd.join("target");
    exe_key == normalized_path_key(&target.join("debug"))
        || exe_key == normalized_path_key(&target.join("release"))
}

/// `wooble.wbl` can run scripts on every site, so arbitrary working folders (including ancestor
/// folders like `%USERPROFILE%`, `%LOCALAPPDATA%`, or `Downloads`) do not count. Only a Wooble
/// dev checkout where `exe` lives directly under `cwd/target/{debug,release}` and `cwd/Cargo.toml`
/// exists may supply `cwd/wooble.wbl`.
fn config_path(exe: &Path, cwd: &Path) -> PathBuf {
    let beside_exe = exe.with_file_name("wooble.wbl");
    let in_cwd = cwd.join("wooble.wbl");
    if !beside_exe.exists() && is_dev_checkout(exe, cwd) && in_cwd.is_file() {
        in_cwd
    } else {
        beside_exe
    }
}

fn resolve_config_path() -> std::io::Result<PathBuf> {
    Ok(config_path(&update::home_exe(&std::env::current_exe()?), &std::env::current_dir()?))
}

fn load_runtime(config_path: &std::path::Path) -> WoobleRuntime {
    let source = match std::fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::write(config_path, DEFAULT_SCRIPT);
            DEFAULT_SCRIPT.to_string()
        }
        Err(err) => {
            eprintln!(
                "Warning: failed to read {} ({err}); falling back to built-in default script without overwriting the file.",
                config_path.display()
            );
            DEFAULT_SCRIPT.to_string()
        }
    };

    match WoobleRuntime::compile_at(&source, config_path) {
        Ok(rt) => rt,
        Err(diagnostics) => {
            eprintln!("Warning: failed to compile {}:", config_path.display());
            for diag in diagnostics {
                eprintln!("  {diag}");
            }
            eprintln!("Falling back to built-in default script.");
            WoobleRuntime::compile_at(DEFAULT_SCRIPT, config_path)
                .expect("built-in default Wooble script must compile")
        }
    }
}

struct CliArgs {
    #[cfg(windows)]
    needs_console: bool,
    register_default_browser: bool,
    #[cfg(feature = "servo-backend")]
    verify_youtube: bool,
    #[cfg(feature = "servo-backend")]
    verify_youtube_search: bool,
    #[cfg(feature = "servo-backend")]
    private_engine: bool,
    #[cfg(feature = "servo-backend")]
    benchmark_fixture: Option<String>,
    #[cfg(feature = "servo-backend")]
    benchmark_heavy: Option<String>,
    benchmark_window: bool,
    private: bool,
    portable: bool,
    urls: Vec<String>,
}

impl CliArgs {
    fn from_os_args<I>(args: I) -> Self
    where
        I: IntoIterator<Item = std::ffi::OsString>,
    {
        let lossy: Vec<String> = args
            .into_iter()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        Self::parse(&lossy)
    }

    fn parse<S: AsRef<str>>(args: &[S]) -> Self {
        let mut parsed = Self {
            #[cfg(windows)]
            needs_console: false,
            register_default_browser: false,
            #[cfg(feature = "servo-backend")]
            verify_youtube: false,
            #[cfg(feature = "servo-backend")]
            verify_youtube_search: false,
            #[cfg(feature = "servo-backend")]
            private_engine: false,
            #[cfg(feature = "servo-backend")]
            benchmark_fixture: None,
            #[cfg(feature = "servo-backend")]
            benchmark_heavy: None,
            benchmark_window: false,
            private: false,
            portable: false,
            urls: single_instance::parse_cli_urls(args.iter().map(AsRef::as_ref)),
        };

        for raw in args {
            let arg = raw.as_ref();
            if arg == "--" {
                break;
            }
            #[cfg(windows)]
            if arg == "--register-default-browser" || arg.starts_with("--verify-") {
                parsed.needs_console = true;
            }
            match arg {
                "--register-default-browser" => parsed.register_default_browser = true,
                #[cfg(feature = "servo-backend")]
                "--verify-youtube" => parsed.verify_youtube = true,
                #[cfg(feature = "servo-backend")]
                "--verify-youtube-search" => parsed.verify_youtube_search = true,
                #[cfg(feature = "servo-backend")]
                "--private-engine" => parsed.private_engine = true,
                "--benchmark-window" => parsed.benchmark_window = true,
                "--private" => parsed.private = true,
                "--portable" => parsed.portable = true,
                _ => {
                    #[cfg(feature = "servo-backend")]
                    if let Some(value) = arg.strip_prefix("--benchmark-fixture=") {
                        parsed.benchmark_fixture = Some(value.to_string());
                    } else if let Some(value) = arg.strip_prefix("--benchmark-heavy=") {
                        parsed.benchmark_heavy = Some(value.to_string());
                    }
                }
            }
        }
        parsed
    }
}

/// Let the commands that print a report do so in the terminal they were started from.
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// The release build has no console, so keep the last panic in a file. It stays on this computer.
fn log_panics(path: PathBuf) {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let version = env!("CARGO_PKG_VERSION");
        let trace = std::backtrace::Backtrace::force_capture();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, format!("Wooble {version}\n{info}\n{trace}\n"));
        print(info);
    }));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::Instant;
    use wooble_ui::BrowserProfile;

    let process_start = Instant::now();

    // First, because the installer starts the program with hooks that must end here. An update is
    // never applied at the start: that would kill a Wooble that is already open.
    velopack::VelopackApp::build().set_auto_apply_on_startup(false).run();

    let cli = CliArgs::from_os_args(std::env::args_os());

    #[cfg(windows)]
    if cli.needs_console {
        attach_parent_console();
    }

    if cli.register_default_browser {
        wooble_core::default_browser::register_current_exe()
            .map_err(|err| -> Box<dyn std::error::Error> { err.into() })?;
        println!("Registered Wooble Browser in Windows HKCU default browser handlers.");
        return Ok(());
    }

    #[cfg(feature = "servo-backend")]
    if cli.verify_youtube {
        youtube_diagnostic::run(youtube_diagnostic::Mode::Playback);
        return Ok(());
    }
    #[cfg(feature = "servo-backend")]
    if cli.verify_youtube_search {
        youtube_diagnostic::run(youtube_diagnostic::Mode::Search);
        return Ok(());
    }

    #[cfg(feature = "servo-backend")]
    if cli.private_engine {
        let mut engine = create_backend(true);
        let apply_filters = |rt: &mut WoobleRuntime,
                             config_path: Option<&std::path::Path>,
                             backend: &mut dyn wooble_engine::WebEngineBackend| {
            let portable_profile = config_path
                .and_then(|p| p.parent())
                .map(|dir| dir.join("WoobleProfile"));
            let filters_dir = match portable_profile {
                Some(profile_root) if profile_root.is_dir() => profile_root.join("filters"),
                _ => wooble_core::filters::default_filters_dir(),
            };
            let managed = wooble_core::filters::installed_filter_files(&filters_dir);
            if !managed.is_empty() {
                rt.load_managed_blocklists(&managed);
            }
            backend.set_ram_budget_mib(rt.memory_policy().ram_budget_mib);
            backend.set_request_filter(rt.snapshot_request_filter());
            backend.set_tab_open_filter(rt.snapshot_tab_open_filter());
            backend.set_cosmetic_filter(rt.snapshot_cosmetic_filter());
        };
        // Avoid reading blocklists from disk before `WorkerMessage::Ready` so the worker meets
        // the parent's startup handshake deadline; `SetScriptContext` applies full filters next.
        let default_rt = WoobleRuntime::default_runtime();
        engine.set_ram_budget_mib(default_rt.memory_policy().ram_budget_mib);
        engine.set_request_filter(default_rt.snapshot_request_filter());
        engine.set_tab_open_filter(default_rt.snapshot_tab_open_filter());
        engine.set_cosmetic_filter(default_rt.snapshot_cosmetic_filter());
        wooble_engine::private_ipc::run_private_worker_loop(
            engine.as_mut(),
            |source, config_path, backend| {
                let compiled = match config_path {
                    Some(path) => WoobleRuntime::compile_at(source, path),
                    None => WoobleRuntime::compile(source),
                };
                if let Ok(mut rt) = compiled {
                    apply_filters(&mut rt, config_path, backend);
                }
            },
        )?;
        return Ok(());
    }

    #[cfg(feature = "servo-backend")]
    if let Some(raw_count) = cli.benchmark_fixture {
        return benchmark::run(raw_count.parse()?);
    }

    #[cfg(feature = "servo-backend")]
    if let Some(raw_count) = cli.benchmark_heavy {
        return benchmark::run_heavy(raw_count.parse()?);
    }

    let benchmark_window = cli.benchmark_window;
    let private = benchmark_window || cli.private;
    let portable = !benchmark_window && cli.portable;
    if !private {
        let log = if portable {
            update::home_exe(&std::env::current_exe()?).with_file_name("WoobleProfile").join("crash.log")
        } else {
            wooble_core::default_servo_profile_dir().with_file_name("crash.log")
        };
        log_panics(log);
    }
    let cli_urls = cli.urls;
    let (config_path, profile, servo_profile_dir, single_instance_key) = if private {
        (resolve_config_path()?, BrowserProfile::Private, None, None)
    } else if portable {
        let executable = update::home_exe(&std::env::current_exe()?);
        let directory = executable.parent().ok_or("Wooble executable has no directory")?;
        let profile_root = directory.join("WoobleProfile");
        let db_path = profile_root.join("profile.sqlite3");
        let key = db_path.to_string_lossy().into_owned();
        (
            directory.join("wooble.wbl"),
            BrowserProfile::Portable(db_path),
            Some(profile_root.join("servo")),
            Some(key),
        )
    } else {
        let servo_dir = wooble_core::default_servo_profile_dir();
        let key = servo_dir.to_string_lossy().into_owned();
        (
            resolve_config_path()?,
            BrowserProfile::Default,
            Some(servo_dir),
            Some(key),
        )
    };

    // Single-instance handoff: forward CLI URLs (or focus signal) to an existing Wooble process
    // sharing this profile and exit immediately instead of spawning a duplicate engine.
    let (single_instance_guard, launch_ipc) = if let Some(ref key) = single_instance_key {
        let Some((guard, rx, wake_slot)) = single_instance::start_or_forward(key, &cli_urls) else {
            return Ok(());
        };
        (
            Some(guard),
            wooble_ui::LaunchIpc {
                initial_urls: cli_urls,
                incoming_urls: Some(rx),
                wake_slot: Some(wake_slot),
            },
        )
    } else {
        (
            None,
            wooble_ui::LaunchIpc {
                initial_urls: cli_urls,
                incoming_urls: None,
                wake_slot: None,
            },
        )
    };

    let runtime = if private {
        let source = std::fs::read_to_string(&config_path).unwrap_or_else(|_| DEFAULT_SCRIPT.into());
        WoobleRuntime::compile_at(&source, &config_path).unwrap_or_else(|_| {
            WoobleRuntime::compile_at(DEFAULT_SCRIPT, &config_path)
                .expect("built-in default Wooble script must compile")
        })
    } else {
        load_runtime(&config_path)
    };
    let mut engine = create_backend_with_profile(private, servo_profile_dir);
    engine.set_ram_budget_mib(runtime.memory_policy().ram_budget_mib);

    if !private {
        update::download_in_background();
    }
    wooble_ui::run_wooble_with_ipc(
        engine,
        Box::new(runtime),
        config_path,
        profile,
        benchmark_window.then_some(process_start),
        launch_ipc,
    )?;
    // Release the single-instance pipe before running the updater so URLs launched while shutting
    // down start a fresh instance instead of being queued into a dying process.
    drop(single_instance_guard);
    if !private {
        update::apply_on_exit();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use wooble_core::{BrowserCore, TabState};
    use wooble_engine::StubEngine;
    use wooble_lang::WoobleRuntime;
    use wooble_types::ScriptEngine;
    #[cfg(all(windows, feature = "servo-backend"))]
    use wooble_types::tr;
    use wooble_ui::presets::PRESETS;

    // Servo initializes global options once per process.
    #[cfg(feature = "servo-backend")]
    fn isolated_diagnostic(name: &str) -> bool {
        if std::env::var("WOOBLE_DIAGNOSTIC_CHILD").as_deref() == Ok(name) {
            return false;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .env("WOOBLE_DIAGNOSTIC_CHILD", name)
            .args(["--ignored", "--nocapture", "--exact", name])
            .status().unwrap();
        assert!(status.success(), "{name} failed");
        true
    }

    /// Processor time of all threads of this process.
    #[cfg(all(windows, feature = "servo-backend"))]
    fn cpu_time() -> std::time::Duration {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn GetProcessTimes(process: *mut std::ffi::c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        }
        let (mut created, mut exited, mut kernel, mut user) = (0, 0, 0, 0);
        assert_ne!(unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) }, 0);
        std::time::Duration::from_nanos((kernel + user) * 100)
    }

    #[cfg(all(windows, feature = "servo-backend"))]
    #[test]
    #[ignore = "runs Servo with Windows system fonts"]
    fn georgian_diagnostics() {
        if isolated_diagnostic("tests::georgian_diagnostics") { return; }
        use std::time::{Duration, Instant};
        let mut engine = super::create_backend(true);
        engine.set_visible_views(&[1]);
        engine.create_view(1, concat!(
            "data:text/html;charset=utf-8,<style>body{margin:0;background:white;color:black}",
            "div{font:40px/64px Arial;height:64px}</style>",
            "<div>ა</div><div>ბ</div><div>Ა</div><div>Ბ</div>",
            "<script>console.error('fixture-console');throw Error('fixture-uncaught')</script>"
        ), 320, 320, true);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            engine.tick();
            let _ = engine.drain_events();
            std::thread::sleep(Duration::from_millis(10));
        }
        let frame = engine.frame_buffer(1).expect("page did not render");
        let glyphs: Vec<_> = frame.rgba.chunks_exact(frame.width as usize * 64 * 4).take(4).collect();
        assert_eq!(glyphs.len(), 4);
        assert!(glyphs.iter().all(|g| g.iter().any(|v| *v < 100)));
        assert!(glyphs[0] != glyphs[1], "identical Georgian glyphs");
        assert!(glyphs[2] != glyphs[3], "identical Mtavruli glyphs");
        let log = engine.diagnostics(1).join("\n");
        println!("{log}");
        assert!(log.contains("fixture-console"));
        assert!(log.contains("fixture-uncaught"));
        engine.destroy_view(1);
        assert!(engine.diagnostics(1).is_empty());
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn clearing_site_data_logs_out_now_and_empties_the_profile_at_the_next_start() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::clearing_site_data_logs_out_now_and_empties_the_profile_at_the_next_start") { return; }
        let profile = std::env::temp_dir().join(format!("wooble-erase-{}", std::process::id()));
        let store = || {
            std::fs::create_dir_all(profile.join("indexeddb")).unwrap();
            std::fs::write(profile.join("indexeddb/old"), "x").unwrap();
        };
        store();
        let mut engine = super::create_backend_with_profile(false, Some(profile.clone()));
        // Servo has not started yet, so everything goes at once.
        engine.clear_site_data().unwrap();
        assert_eq!(std::fs::read_dir(&profile).unwrap().count(), 0);
        // This is how the profile looks when the last session asked for it.
        store();
        std::fs::write(profile.join("erase-site-data"), "").unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sent, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                if request.starts_with("get /page") {
                    let _ = sent.send(request.contains("login=kept"));
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nSet-Cookie: login=kept; Max-Age=9999\r\nCache-Control: no-store\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        let mut logged_in = |engine: &mut dyn wooble_engine::WebEngineBackend, id| {
            engine.create_view(id, &format!("http://{address}/page{id}"), 200, 100, true);
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut cookie = None;
            loop {
                engine.tick();
                cookie = cookie.or_else(|| requests.try_recv().ok());
                let loaded = engine.drain_events().iter()
                    .any(|event| matches!(event, wooble_engine::EngineEvent::PageLoaded { tab_id, .. } if *tab_id == id));
                if loaded { return cookie.expect("the page was requested"); }
                assert!(Instant::now() < deadline, "page {id} did not load");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert!(!logged_in(engine.as_mut(), 1));
        assert!(!profile.join("indexeddb/old").exists());
        assert!(!profile.join("erase-site-data").exists());
        assert!(logged_in(engine.as_mut(), 2));
        engine.clear_site_data().unwrap();
        assert!(!logged_in(engine.as_mut(), 3));
        assert!(profile.join("erase-site-data").exists());
        drop(engine);
        let _ = std::fs::remove_dir_all(profile);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn files_that_break_off_are_resumed_or_fail_but_never_run_in_part() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::files_that_break_off_are_resumed_or_fail_but_never_run_in_part") { return; }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let resumed = std::sync::Arc::new(AtomicUsize::new(0));
        let requests = resumed.clone();
        let pages = std::sync::Arc::new(AtomicUsize::new(0));
        let page_requests = pages.clone();
        std::thread::spawn(move || {
            // Each half is a valid script, so running only the first one would show.
            let script = format!("window.ran = 'half';{}window.ran = 'whole';", " ".repeat(100_000));
            // The preload and the script tag share one cache entry, as on YouTube.
            let page = "<link rel=preload as=script href=/resumed.js><link rel=preload as=script href=/broken.js>\
                <script src=/resumed.js></script><script>const first = window.ran; window.ran = 'none';</script>\
                <script src=/broken.js></script><script>document.title = first + ' ' + window.ran;</script>";
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let is_script = request.contains(".js ");
                let body = if is_script { script.as_str() } else { page };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nCache-Control: max-age=99\r\n\
                    {}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    if is_script { "text/javascript" } else { "text/html" },
                    // Only files with a version can be resumed; the page has to be loaded again.
                    if is_script { "Last-Modified: Fri, 18 Dec 2026 00:29:43 GMT\r\n" } else { "" }, body.len());
                let cut = request.contains("/broken.js") ||
                    (request.starts_with("GET /page") && page_requests.fetch_add(1, Ordering::Relaxed) == 0) ||
                    (request.contains("/resumed.js") && requests.fetch_add(1, Ordering::Relaxed) == 0);
                let _ = stream.write_all(&body.as_bytes()[..if cut { body.len() / 2 } else { body.len() }]);
            }
        });
        let mut engine = super::create_backend(true);
        engine.create_view(1, &format!("http://{address}/page"), 200, 100, true);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut title = String::new();
        loop {
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title: changed, .. } = event { title = changed; }
            }
            if title.starts_with("whole") || title.starts_with("half") {
                assert_eq!(title, "whole none");
                break;
            }
            assert!(Instant::now() < deadline, "the page never finished, title {title:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(resumed.load(Ordering::Relaxed) >= 2);
        assert_eq!(pages.load(Ordering::Relaxed), 2);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "waits up to 45 seconds for the periodic cookie save"]
    fn cookies_are_saved_while_running() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::cookies_are_saved_while_running") { return; }
        let profile = std::env::temp_dir().join(format!("wooble-cookies-{}", std::process::id()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nSet-Cookie: login=kept; Max-Age=9999\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        let mut engine = super::create_backend_with_profile(false, Some(profile.clone()));
        engine.create_view(1, &format!("http://{address}/"), 200, 100, true);
        let deadline = Instant::now() + Duration::from_secs(45);
        // The engine is still alive here: nothing has asked Servo to exit.
        while !std::fs::read_to_string(profile.join("cookie_jar.json"))
            .is_ok_and(|jar| jar.contains("kept"))
        {
            assert!(Instant::now() < deadline, "the cookie was not saved");
            engine.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(engine);
        let _ = std::fs::remove_dir_all(profile);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn http_cache_is_bounded_and_survives_memory_pressure() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::http_cache_is_bounded_and_survives_memory_pressure") { return; }
        const FILE: usize = 8 << 20;
        const LIMIT: u64 = 25 << 20;
        static DOWNLOADS: AtomicUsize = AtomicUsize::new(0);
        let profile = std::env::temp_dir().join(format!("wooble-cache-{}", std::process::id()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut request = [0; 4096];
                    let read = stream.read(&mut request).unwrap_or(0);
                    let (cache, body) = if request[..read].starts_with(b"GET /file") {
                        DOWNLOADS.fetch_add(1, Ordering::SeqCst);
                        ("max-age=3600", vec![b'x'; FILE])
                    } else {
                        ("no-store", b"<script>(async () => { for (let i = 0; i < 5; i++) await (await fetch('/file' + i)).arrayBuffer(); location.hash = 'loaded'; })()</script>".to_vec())
                    };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: {cache}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(&body);
                });
            }
        });
        let mut engine = super::create_backend_with_profile(false, Some(profile.clone()));
        let wait = |engine: &mut dyn wooble_engine::WebEngineBackend,
                    what: &str,
                    done: &mut dyn FnMut(&mut dyn wooble_engine::WebEngineBackend) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(engine) {
                assert!(Instant::now() < deadline, "{what}");
                engine.tick();
                engine.drain_events();
                engine.request_memory_report();
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let cached = |engine: &dyn wooble_engine::WebEngineBackend| {
            engine.memory_report().map_or(u64::MAX, |report| report.http_cache_bytes)
        };
        let url = format!("http://{address}/");
        engine.create_view(1, &url, 200, 100, true);
        wait(&mut *engine, "the files were not loaded", &mut |engine| {
            engine.view_info(1).is_some_and(|view| view.url.ends_with("#loaded"))
        });
        assert_eq!(DOWNLOADS.load(Ordering::SeqCst), 5);
        wait(&mut *engine, "the memory cache is over its limit or not reported", &mut |engine| {
            (FILE as u64..LIMIT).contains(&cached(engine))
        });
        engine.trigger_memory_pressure();
        wait(&mut *engine, "the memory cache was not released", &mut |engine| cached(engine) < 1 << 20);
        // Give the disk cache time to write what the memory cache just gave up.
        let written = Instant::now();
        wait(&mut *engine, "", &mut |_| written.elapsed() > Duration::from_secs(2));
        engine.create_view(2, &url, 200, 100, true);
        wait(&mut *engine, "the files were not loaded again", &mut |engine| {
            engine.view_info(2).is_some_and(|view| view.url.ends_with("#loaded"))
        });
        assert_eq!(DOWNLOADS.load(Ordering::SeqCst), 5, "cached files were downloaded again");
        drop(engine);
        let _ = std::fs::remove_dir_all(profile);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo for 25 seconds"]
    fn hidden_pages_collect_their_garbage() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::hidden_pages_collect_their_garbage") { return; }
        let page = "data:text/html,<script>
            const garbage = new WeakRef({});
            setInterval(() => { if (!garbage.deref()) location.hash = 'collected'; }, 200);
            </script>";
        let mut engine = super::create_backend(true);
        let collected_after = |engine: &mut dyn wooble_engine::WebEngineBackend, seconds| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(seconds) {
                engine.tick();
                engine.drain_events();
                std::thread::sleep(Duration::from_millis(10));
            }
            engine.view_info(1).unwrap().url.ends_with("#collected")
        };
        engine.set_visible_views(&[1]);
        engine.create_view(1, page, 200, 100, true);
        assert!(!collected_after(&mut *engine, 3));
        engine.set_visible_views(&[]);
        assert!(!collected_after(&mut *engine, 5));
        assert!(collected_after(&mut *engine, 15));
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against local servers"]
    fn js_setting_follows_the_site() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::js_setting_follows_the_site") { return; }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            // The iframe must not switch scripts back on for the page around it.
            let body = format!(
                "<title>js-off</title><iframe src='http://localhost:{port}/frame'></iframe><script>document.title='js-on'</script>"
            );
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let body = if request[..read].starts_with(b"GET /frame") { "frame" } else { &body };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let script = WoobleRuntime::compile(
            r#"on tab.open where host == "127.0.0.1" { tab.set_js(false) }"#,
        ).unwrap();
        let mut core = BrowserCore::new(super::create_backend(true));
        core.sync_request_filter(&script);
        let blocked = format!("http://127.0.0.1:{port}/");
        let allowed = format!("http://localhost:{port}/");
        let tab = core.open_tab(&allowed, &script);
        let mut expect = |core: &mut BrowserCore, url: &str, title: &str| {
            let start = Instant::now();
            let mut settled = None;
            // Keep watching for a moment: a late script would still change the title.
            while settled.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(700)) {
                core.tick(&script);
                let state = core.tab(tab).unwrap();
                if state.url == url && !state.loading && state.title == title {
                    settled.get_or_insert_with(Instant::now);
                } else {
                    assert!(settled.is_none(), "{url}: title became {}", state.title);
                }
                assert!(start.elapsed() < Duration::from_secs(20), "{url}: stuck at {} {}", state.url, state.title);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        expect(&mut core, &allowed, "js-on");
        // In-page navigation, as if a link was clicked.
        core.engine.navigate(tab, &blocked);
        expect(&mut core, &blocked, "js-off");
        assert!(!core.tab(tab).unwrap().js_enabled);
        core.engine.navigate(tab, &allowed);
        expect(&mut core, &allowed, "js-on");
        assert!(core.tab(tab).unwrap().js_enabled);
    }

    #[cfg(all(windows, feature = "servo-backend"))]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn pages_keep_forms_and_cannot_act_without_a_click() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::pages_keep_forms_and_cannot_act_without_a_click") { return; }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let line = request.lines().next().unwrap_or("").to_owned();
                let agent = request.lines().find_map(|l| l.strip_prefix("User-Agent: ").or(l.strip_prefix("user-agent: ")));
                let body = match line.rsplit_once(' ').map_or("", |(start, _)| start) {
                    "GET /start" => "<form method=post action=/post><input name=a value=1></form><script>
                        const opened = window.open('/popup');
                        setTimeout(() => document.forms[0].submit(), opened ? 1e9 : 300)</script>".to_owned(),
                    // The frame moves on by itself, which must not touch the page around it.
                    "POST /post" => format!("<title>post {}</title><iframe src=/frame></iframe>", agent.unwrap_or("")),
                    "GET /frame" => "<script>setTimeout(() => location = '/frame-2', 200)</script>".to_owned(),
                    "GET /alerts" => "<script>for (let i = 0; ; i++) if (i < 3) alert('again')</script>".to_owned(),
                    other => format!("<title>{other}</title>"),
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let script = WoobleRuntime::compile(
            r#"on tab.open where host == "127.0.0.1" { tab.set_user_agent("Custom/1") }"#,
        ).unwrap();
        let mut core = BrowserCore::new(super::create_backend(true));
        core.sync_request_filter(&script);
        let wait = |core: &mut BrowserCore, what: &str, done: &dyn Fn(&BrowserCore) -> bool| {
            let start = Instant::now();
            while !done(core) {
                assert!(start.elapsed() < Duration::from_secs(20), "{what}: {:?}", core.tabs.iter().map(|t| (&t.url, &t.title)).collect::<Vec<_>>());
                core.tick(&script);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let site = format!("http://127.0.0.1:{port}");
        let tab = core.open_tab(&format!("{site}/start"), &script);
        wait(&mut core, "form", &|core| core.tab(tab).unwrap().title == "post Custom/1");
        assert!(core.toasts.iter().any(|toast| toast.message.contains(tr("открыть окно", "open a window"))));
        let settle = Instant::now();
        wait(&mut core, "frame", &|_| settle.elapsed() > Duration::from_secs(1));
        assert_eq!(core.tabs.len(), 1);
        let state = core.tab(tab).unwrap();
        assert_eq!((state.title.as_str(), state.history.len()), ("post Custom/1", 2));
        assert_eq!(state.url, format!("{site}/post"));

        // Leaving a page whose script never ends.
        let alerts = core.open_tab(&format!("http://localhost:{port}/alerts"), &script);
        for _ in 0..2 {
            wait(&mut core, "alert", &|core| core.engine.page_dialog().is_some());
            let dialog = core.engine.page_dialog().unwrap();
            core.engine.respond_to_page_dialog(dialog.id, wooble_engine::PageDialogResponse::Cancel);
        }
        wait(&mut core, "alert", &|core| core.engine.page_dialog().is_some());
        core.close_tab(alerts);
        core.navigate_tab(tab, &format!("{site}/after"), &script);
        wait(&mut core, "next page", &|core| core.tab(tab).unwrap().title == "GET /after");
        assert!(core.engine.page_dialog().is_none());
        // The script of the closed page must not keep a processor busy.
        let settle = Instant::now();
        wait(&mut core, "stop", &|_| settle.elapsed() > Duration::from_secs(4));
        let (busy, settle) = (cpu_time(), Instant::now());
        wait(&mut core, "idle", &|_| settle.elapsed() > Duration::from_secs(2));
        let busy = cpu_time() - busy;
        assert!(busy < Duration::from_secs(1), "used {busy:?} of processor time in 2 s");
    }

    #[cfg(all(windows, feature = "servo-backend"))]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn passwords_are_offered_after_a_sign_in_and_filled_in() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        use wooble_engine::{EngineInput, EngineKey, EngineModifiers, EngineMouseButton};
        if isolated_diagnostic("tests::passwords_are_offered_after_a_sign_in_and_filled_in") { return; }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let signed_in = request.starts_with("GET /in?") && request.contains("p=test%22right");
                let title = if signed_in { "in" } else if request.starts_with("GET /in?") { "wrong" } else { "form" };
                let form = "<style>body{margin:0} input,button{position:absolute;left:0;width:200px;height:40px}</style>
                    <form action=/in><input name=u style='top:0'><input name=p type=password style='top:50px'><button style='top:100px'>go</button></form>
                    <script>document.forms[0].p.oninput = () => document.title = document.forms[0].u.value + '|' + document.forms[0].p.value</script>";
                let body = format!("<title>{title}</title>{}", if signed_in { "" } else { form });
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let dir = std::env::temp_dir().join(format!("wooble-passwords-{}", std::process::id()));
        let script = WoobleRuntime::compile("memory { }").unwrap();
        let mut core = BrowserCore::new(super::create_backend(true));
        core.open_profile_at(&dir.join("profile.sqlite3"));
        let wait = |core: &mut BrowserCore, what: &str, done: &dyn Fn(&BrowserCore) -> bool| {
            let start = Instant::now();
            while !done(core) {
                assert!(start.elapsed() < Duration::from_secs(20), "{what}: {:?}", core.tabs.iter().map(|t| (&t.url, &t.title)).collect::<Vec<_>>());
                core.tick(&script);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let pause = |core: &mut BrowserCore, seconds| {
            let start = Instant::now();
            wait(core, "pause", &|_| start.elapsed() > Duration::from_secs(seconds));
        };
        let click = |core: &mut BrowserCore, tab, y| {
            let (x, button, modifiers) = (20.0, EngineMouseButton::Left, EngineModifiers::default());
            core.send_input(tab, EngineInput::MouseMove { x, y });
            core.send_input(tab, EngineInput::MouseDown { x, y, button, modifiers });
            core.send_input(tab, EngineInput::MouseUp { x, y, button, modifiers });
            wait(core, "focus", &|core| core.engine.ime_area(tab).is_some_and(|area| area.password == (y > 45.0)));
        };
        let enter = |core: &mut BrowserCore, tab| {
            core.send_input(tab, EngineInput::KeyDown { key: EngineKey::Enter, modifiers: EngineModifiers::default() });
            core.send_input(tab, EngineInput::KeyUp { key: EngineKey::Enter, modifiers: EngineModifiers::default() });
        };
        let title = |core: &BrowserCore, tab| core.tab(tab).unwrap().title.clone();
        let site = format!("http://127.0.0.1:{port}");
        let tab = core.open_tab(&site, &script);
        for (password, result) in [("test-wrong", "wrong"), ("test\"right", "in")] {
            wait(&mut core, "form", &|core| ["form", "wrong"].contains(&title(core, tab).as_str()) && core.engine.frame_buffer(tab).is_some());
            pause(&mut core, 1);
            click(&mut core, tab, 20.0);
            core.send_input(tab, EngineInput::TextInput("me".into()));
            click(&mut core, tab, 70.0);
            core.send_input(tab, EngineInput::TextInput(password.into()));
            wait(&mut core, "typed", &|core| title(core, tab) == format!("me|{password}"));
            enter(&mut core, tab);
            wait(&mut core, "answer", &|core| title(core, tab) == result);
            if result == "wrong" {
                pause(&mut core, 3);
                assert!(core.login_offer().is_none(), "offered a wrong password");
            }
        }
        wait(&mut core, "offer", &|core| core.login_offer().is_some());
        let offer = core.login_offer().unwrap();
        assert_eq!((offer.login.origin.as_str(), offer.login.username.as_str(), offer.update), (site.as_str(), "me", false));
        core.answer_login_offer(wooble_core::LoginAnswer::Save);
        wait(&mut core, "save", &|core| !core.logins_for(tab).is_empty());

        // Filled in after a click of the user, sent, and not offered again.
        core.navigate_tab(tab, &format!("{site}/again"), &script);
        wait(&mut core, "form again", &|core| title(core, tab) == "form");
        pause(&mut core, 1);
        let login = core.logins_for(tab).remove(0);
        core.fill_login(tab, login.clone());
        wait(&mut core, "filled", &|core| title(core, tab) == "me|test\"right");
        click(&mut core, tab, 70.0);
        enter(&mut core, tab);
        wait(&mut core, "signed in", &|core| title(core, tab) == "in");
        pause(&mut core, 3);
        assert!(core.login_offer().is_none() && !core.is_busy_with_logins());

        // Another origin and a private tab get nothing.
        let other = core.open_tab(&format!("http://localhost:{port}/"), &script);
        assert!(core.logins_for(other).is_empty());
        let private = core.open_private_workspace(&script);
        let private = core.open_tab_in_workspace(private, &site, true, &script);
        assert!(core.logins_for(private).is_empty());
        core.fill_login(private, login.clone());
        assert!(!core.is_busy_with_logins());
        core.delete_login(&login);
        assert!(core.logins_for(tab).is_empty());
        drop(core);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn terminating_a_worker_inside_a_dom_call_does_not_panic() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::terminating_a_worker_inside_a_dom_call_does_not_panic") { return; }
        // A panic in a Servo thread aborts the whole browser in release builds.
        static PANICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICKED.store(true, std::sync::atomic::Ordering::SeqCst);
            print(info);
        }));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let (kind, body) = if request[..read].starts_with(b"GET /worker.js") {
                    ("text/javascript", "const key = [0]; Object.defineProperty(key, 0, { get() { for (;;) {} } }); postMessage(0); indexedDB.cmp(key, 1);")
                } else {
                    ("text/html", "<script>const w = new Worker('worker.js'); w.onmessage = () => setTimeout(() => { w.terminate(); document.title = 'terminated' }, 200)</script>")
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut engine = super::create_backend(true);
        engine.create_view(1, &format!("http://{address}/"), 200, 100, true);
        let start = Instant::now();
        let mut terminated: Option<Instant> = None;
        while terminated.is_none_or(|at| at.elapsed() < Duration::from_secs(1)) {
            assert!(start.elapsed() < Duration::from_secs(20), "the worker was not terminated");
            engine.tick();
            for event in engine.drain_events() {
                if matches!(event, wooble_engine::EngineEvent::TitleChanged { title, .. } if title == "terminated") {
                    terminated = Some(Instant::now());
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Closing the engine used to wait forever for the dead thread.
        drop(engine);
        assert!(!PANICKED.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn videos_load_only_when_played_or_near_the_viewport() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::videos_load_only_when_played_or_near_the_viewport") { return; }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]);
                let path = request.split(' ').nth(1).unwrap_or("").to_owned();
                let body = if path == "/frame" {
                    "<video src=framed autoplay muted></video>"
                } else if path == "/" {
                    "<video src=near></video><iframe></iframe><video src=hidden style='display:none'></video>\
                     <video id=none preload=none src=none></video><div style='height:5000px'></div>\
                     <video src=far></video><video src=far-autoplay autoplay muted></video>\
                     <video id=played src=played></video>\
                     <script>document.createElement('video').src = 'detached'; new Audio('audio');\
                     document.querySelector('iframe').src = `http://localhost:${location.port}/frame`;\
                     onload = () => setTimeout(async () => { await fetch('marker-1');\
                       none.play().catch(() => {}); played.play().catch(() => {});\
                       setTimeout(async () => { await fetch('marker-2'); scrollTo(0, 9999); }, 1000); }, 1500)</script>"
                } else {
                    ""
                };
                let _ = sender.send(path);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut engine = super::create_backend(true);
        engine.create_view(1, &format!("http://{address}/"), 400, 300, true);
        let start = Instant::now();
        let mut seen: Vec<String> = Vec::new();
        let has = |seen: &[String], path: &str| seen.iter().any(|seen| seen == path);
        while !(has(&seen, "/far") && has(&seen, "/far-autoplay") && has(&seen, "/framed")) {
            assert!(start.elapsed() < Duration::from_secs(20), "the videos never loaded: {seen:?}");
            engine.tick();
            seen.extend(requests.try_iter());
            std::thread::sleep(Duration::from_millis(5));
        }
        let at = |path: &str| {
            seen.iter().position(|seen| seen == path).unwrap_or_else(|| panic!("no {path} in {seen:?}"))
        };
        for path in ["/near", "/hidden", "/detached", "/audio"] {
            assert!(at(path) < at("/marker-1"), "{path} must load at once: {seen:?}");
        }
        for path in ["/none", "/played"] {
            assert!(at("/marker-1") < at(path) && at(path) < at("/marker-2"), "{path} must load when played: {seen:?}");
        }
        for path in ["/far", "/far-autoplay"] {
            assert!(at(path) > at("/marker-2"), "{path} must wait for the scroll: {seen:?}");
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn hidden_pages_release_graphics_and_are_redrawn() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::hidden_pages_release_graphics_and_are_redrawn") { return; }
        let mut engine = super::create_backend(true);
        // The text and the image use the glyph and image caches that are released.
        let page = "data:text/html,<body style='margin:0;background:rgb(0,200,0)'><h1>Text</h1>\
            <img src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'><rect width='50' height='50' fill='blue'/></svg>\">";
        let run = |engine: &mut dyn wooble_engine::WebEngineBackend, time: Duration| {
            let start = Instant::now();
            while start.elapsed() < time {
                engine.tick();
                engine.drain_events();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        engine.set_visible_views(&[1]);
        engine.create_view(1, page, 200, 150, true);
        run(&mut *engine, Duration::from_secs(4));
        let expected = engine.frame_buffer(1).expect("no first frame").rgba.clone();
        let colors: std::collections::HashSet<_> = expected.chunks_exact(4).collect();
        assert!(colors.len() > 2, "the page was not drawn");
        for round in 0..3 {
            // Hiding the page releases the caches.
            engine.set_visible_views(&[]);
            run(&mut *engine, Duration::from_secs(1));
            engine.set_visible_views(&[1]);
            run(&mut *engine, Duration::from_secs(1));
            assert!(engine.frame_buffer(1).expect("no frame after showing").rgba == expected, "shown, round {round}");
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn default_colors_follow_the_page_color_scheme() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::default_colors_follow_the_page_color_scheme") { return; }
        let page = r#"data:text/html,<body><script>(async () => {
            const light = 'rgb(0, 0, 0)', dark = 'rgb(232, 232, 232)';
            const check = (ok, what) => { if (!ok) throw what; };
            const color = (doc) => doc.defaultView.getComputedStyle(doc.body).color;
            check(matchMedia('(prefers-color-scheme: dark)').matches, 'prefers dark');
            check(color(document) === light, 'top page ' + color(document));
            for (const [head, expected] of [
                ['', light],
                ['<meta name=color-scheme content=light>', light],
                ['<meta name=color-scheme content="only light">', light],
                ['<meta name=color-scheme content=dark>', dark],
                ['<meta name=Color-Scheme content="light dark">', dark],
                ['<style>:root { color-scheme: dark }</style>', dark],
                ['<style>html { color-scheme: light dark }</style>', dark],
                ['<style>@media (prefers-color-scheme: dark) { body { color: rgb(1, 2, 3) } }</style>', 'rgb(1, 2, 3)'],
            ]) {
                const frame = document.createElement('iframe');
                frame.srcdoc = '<!doctype html><head>' + head + '</head><body style="background:white"><p>text</p>';
                const loaded = new Promise((done) => frame.onload = done);
                document.body.append(frame);
                await loaded;
                check(color(frame.contentDocument) === expected, head + ' ' + color(frame.contentDocument));
            }
            const meta = document.createElement('meta');
            meta.name = 'color-scheme';
            meta.content = 'light dark';
            document.head.append(meta);
            check(color(document) === dark, 'added meta ' + color(document));
            meta.remove();
            check(color(document) === light, 'removed meta ' + color(document));
        })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#;
        let mut engine = super::create_backend(true);
        engine.set_dark_mode(true);
        engine.create_view(1, page, 200, 100, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(20), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                    if title == "passed" { return; }
                    assert!(!title.starts_with("failed"), "{title}");
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn blocks_sized_by_aspect_ratio_have_a_height() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::blocks_sized_by_aspect_ratio_have_a_height") { return; }
        let page = r#"data:text/html,<!doctype html><div style="width:160px"><div id=card style="aspect-ratio:16/10;width:100%">
            <div id=inner style="height:100%"></div></div></div>
            <script>document.title = 'sizes ' + card.offsetHeight + ' ' + inner.offsetHeight</script>"#;
        let mut engine = super::create_backend(true);
        engine.create_view(1, page, 200, 200, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(20), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event
                    && title.starts_with("sizes ")
                {
                    assert_eq!(title, "sizes 100 100");
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn pages_read_the_window_repeated_ids_and_idle_time_without_waiting() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::pages_read_the_window_repeated_ids_and_idle_time_without_waiting") { return; }
        let page = r#"data:text/html,<!doctype html><p id=a class=one></p><div id=box><p id=a class=two><b></b></p></div><script>(async () => {
            const check = (ok, what) => { if (!ok) throw what; };
            const wait = (ms) => new Promise((done) => setTimeout(done, ms));
            const classes = (root, selector) => [...root.querySelectorAll(selector)].map((e) => e.className).join();
            check([screen.width, screen.availHeight, outerWidth, outerHeight, screenX, screenTop].join() === '1920,1080,800,600,10,20',
                'window ' + [screen.width, screen.availHeight, outerWidth, outerHeight, screenX, screenTop]);
            const start = performance.now();
            for (let i = 0; i < 500; i++) screen.width + outerWidth;
            check(performance.now() - start < 500, 'the window was read in ' + (performance.now() - start) + ' ms');
            const third = document.createElement('p');
            third.id = 'a';
            third.className = 'three';
            box.prepend(third);
            check(classes(box, '%23a') === 'three,two', 'ids in a subtree: ' + classes(box, '%23a'));
            check(box.querySelector('%23a').className === 'three' && box.querySelector('%23a b').parentNode.className === 'two', 'first id in a subtree');
            check(classes(document, '%23a') === 'one,three,two', 'ids in the document: ' + classes(document, '%23a'));
            box.append(third);
            check(document.getElementById('a').className === 'one' && classes(box, '%23a') === 'two,three', 'ids after a move');
            third.remove();
            check(classes(document, '%23a') === 'one,two' && !third.querySelector('%23a'), 'ids after a removal');
            const deadlines = [];
            cancelIdleCallback(requestIdleCallback(() => deadlines.push('canceled')));
            requestIdleCallback(function again(deadline) {
                deadlines.push(deadline.timeRemaining());
                check(deadline instanceof IdleDeadline && !deadline.didTimeout, 'deadline');
                if (deadlines.length < 1000) requestIdleCallback(again);
            });
            await wait(500);
            check(deadlines.length >= 2 && deadlines.length < 60, deadlines.length + ' idle callbacks in 500 ms');
            check(deadlines.every((left) => left >= 0 && left <= 50) && deadlines.some((left) => left > 0), 'idle time ' + deadlines);
            let late;
            requestIdleCallback((deadline) => late = deadline.didTimeout, { timeout: 100 });
            const busy = new MessageChannel(), end = performance.now() + 400;
            await new Promise((done) => {
                busy.port1.onmessage = () => {
                    for (const until = performance.now() + 5; performance.now() < until;);
                    performance.now() < end ? busy.port2.postMessage(0) : done();
                };
                for (let i = 0; i < 3; i++) busy.port2.postMessage(0);
            });
            check(late !== undefined, 'the timeout was ignored');
        })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#;
        let mut engine = super::create_backend(true);
        engine.set_screen([1920, 1080], [10, 20, 800, 600]);
        // The second tab is private: its page runs in the worker process.
        for tab_id in [1, 2] {
            engine.set_tab_private(tab_id, tab_id == 2);
            engine.create_view(tab_id, page, 200, 100, true);
            let start = Instant::now();
            let mut passed = false;
            while !passed {
                assert!(start.elapsed() < Duration::from_secs(20), "the page of tab {tab_id} never finished");
                engine.tick();
                for event in engine.drain_events() {
                    if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                        passed |= title == "passed";
                        assert!(!title.starts_with("failed"), "tab {tab_id}: {title}");
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn script_animations_have_a_playback_clock() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::script_animations_have_a_playback_clock") { return; }
        let page = r#"data:text/html,<div id=box></div><script>(async () => {
            const check = (ok, what) => { if (!ok) throw what; };
            const wait = (ms) => new Promise((done) => setTimeout(done, ms));
            const frames = [{ opacity: 0 }, { opacity: 1 }];
            const a = box.animate(frames, { duration: 300, id: 'a' });
            check(a.playState === 'running' && a.id === 'a', 'starts running');
            a.pause();
            let finished = 0;
            a.onfinish = () => finished++;
            const paused = a.currentTime;
            await wait(500);
            check(a.playState === 'paused' && a.currentTime === paused && !finished, 'stays paused');
            a.currentTime = 200;
            check(a.currentTime === 200 && a.playState === 'paused', 'seeks');
            a.play();
            check(await a.finished === a && a.currentTime === 300, 'finishes');
            await wait(20);
            check(finished === 1 && a.playState === 'finished', 'fires finish once');
            const b = box.animate(frames, { duration: 100, iterations: Infinity });
            let canceled = false;
            b.oncancel = () => canceled = true;
            const rejected = b.finished.catch((error) => error.name);
            await wait(300);
            check(b.playState === 'running', 'repeats');
            b.cancel();
            check(b.playState === 'idle' && b.currentTime === null && await rejected === 'AbortError', 'cancels');
            await wait(20);
            check(canceled, 'fires cancel');
        })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#;
        let mut engine = super::create_backend(true);
        engine.create_view(1, page, 200, 100, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(20), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                    if title == "passed" { return; }
                    assert!(!title.starts_with("failed"), "{title}");
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo against a local server"]
    fn videos_outside_the_viewport_release_their_player() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::videos_outside_the_viewport_release_their_player") { return; }
        // 12 seconds. The brightness is the time in seconds times 15.
        let video = include_bytes!("../tests/brightening.mp4");
        let page = r#"<canvas id=canvas width=16 height=9></canvas><video id=watched src=watched muted></video>
            <video id=untouched src=untouched muted></video><video id=loop src=loop muted autoplay loop></video>
            <div style='height:9000px'></div><script>(async () => {
            const check = (ok, what) => { if (!ok) throw what; };
            const wait = (ms) => new Promise((done) => setTimeout(done, ms));
            const until = async (ok, what) => { for (let i = 0; !ok(); i++) { check(i < 200, 'waited for ' + what); await wait(50); } };
            const checkPicture = (video, time) => {
                const context = canvas.getContext('2d');
                context.drawImage(video, 0, 0, 16, 9);
                const shown = context.getImageData(8, 4, 1, 1).data[1] / 1.164 / 15;
                check(Math.abs(shown - time) < 1, video.id + ' shows ' + shown + ' at ' + time);
            };
            await until(() => watched.readyState === 4 && untouched.readyState === 4 && !loop.paused, 'the videos');
            watched.currentTime = 4;
            watched.play();
            await until(() => watched.currentTime > 5, 'playback');
            watched.pause();
            await wait(500);
            const time = watched.currentTime, events = [];
            for (const type of ['seeking', 'seeked', 'emptied', 'loadstart', 'loadedmetadata', 'error']) {
                watched.addEventListener(type, () => events.push(type));
            }
            scrollTo(0, 9999);
            await wait(17000);
            check(loop.paused, 'the loop still plays');
            const state = [watched.currentTime, watched.readyState, watched.videoWidth].join();
            check(state === [time, 4, 640].join(), 'was at ' + time + ', now ' + state);
            check(watched.seekable.end(0) === 12, 'seekable');
            checkPicture(watched, time);
            await fetch('marker');
            watched.play();
            for (let i = 0; i < 40; i++) { check(watched.currentTime >= time, 'jumped to ' + watched.currentTime); await wait(25); }
            await until(() => watched.currentTime > time + 1, 'playback after the release');
            checkPicture(watched, watched.currentTime);
            check(!events.length, events);
            watched.currentTime = 11;
            await until(() => watched.ended, 'the end');
            await wait(300);
            check(watched.paused && watched.currentTime === 12, 'ended at ' + watched.currentTime);
            checkPicture(watched, 12);
            watched.play();
            await until(() => watched.currentTime > 0.5 && watched.currentTime < 5 && !watched.ended, 'the replay');
            watched.currentTime = 11;
            await until(() => watched.ended, 'the second end');
            watched.currentTime = 3;
            await wait(1000);
            check(watched.paused && watched.currentTime === 3, 'plays after a seek from the end');
            untouched.currentTime = 8;
            await until(() => !untouched.seeking, 'the seek');
            check(untouched.currentTime === 8 && untouched.paused, 'seeked to ' + untouched.currentTime);
            checkPicture(untouched, 8);
            const looped = loop.currentTime;
            scrollTo(0, 0);
            await until(() => !loop.paused && loop.currentTime > looped + 0.5, 'the loop');
        })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                let path = request.split(' ').nth(1).unwrap_or("").to_owned();
                let range = request.split("range: bytes=").nth(1).and_then(|range| range.split('-').next()?.parse::<usize>().ok());
                let (status, kind, body) = match range {
                    Some(start) => (
                        format!("206 Partial Content\r\nContent-Range: bytes {start}-{}/{}", video.len() - 1, video.len()),
                        "video/mp4", &video[start..],
                    ),
                    None => ("200 OK".into(), "text/html", if path == "/" { page.as_bytes() } else { b"" }),
                };
                if range.is_none_or(|start| start == 0) {
                    let _ = sender.send(path);
                }
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        let mut engine = super::create_backend(true);
        engine.create_view(1, &format!("http://{address}/"), 800, 600, true);
        let start = Instant::now();
        'page: loop {
            assert!(start.elapsed() < Duration::from_secs(60), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                    if title == "passed" { break 'page; }
                    assert!(!title.starts_with("failed"), "{title}: {:?}", requests.try_iter().collect::<Vec<_>>());
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Only a new player reads a video from its start again.
        let seen: Vec<String> = requests.try_iter().collect();
        let marker = seen.iter().position(|path| path == "/marker").unwrap();
        for path in ["/watched", "/untouched", "/loop"] {
            assert!(seen[marker..].iter().any(|seen| seen == path), "{path} kept its player: {seen:?}");
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo and needs the gstmse library that scripts/build-gstreamer-mse.py builds"]
    fn media_source_playback_waits_at_buffer_gaps() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::media_source_playback_waits_at_buffer_gaps") { return; }
        // 12 seconds of AV1 in fragments of 2 seconds. The brightness is the time in seconds times 15.
        let video = include_bytes!("../tests/brightening-av1.mp4");
        let page = r#"data:text/html,<video id=video muted></video><canvas id=canvas width=16 height=9></canvas><script>(async () => {
            const data = new Uint8Array(VIDEO), view = new DataView(data.buffer), fragments = [];
            const check = (ok, what) => { if (!ok) throw what; };
            const wait = (ms) => new Promise((done) => setTimeout(done, ms));
            const once = (target, type) => new Promise((done) => target.addEventListener(type, done, { once: true }));
            for (let at = 0; at < data.length; at += view.getUint32(at)) {
                if (view.getUint32(at + 4) === 0x6d6f6f66) fragments.push(at);
            }
            const append = async (from, to) => {
                const done = once(buffer, 'updateend');
                buffer.appendBuffer(data.slice(from, to));
                await done;
            };
            const appendSeconds = async (from, to) => {
                for (let i = from / 2; i < to / 2; i++) await append(fragments[i], fragments[i + 1] ?? data.length);
            };
            const checkPicture = async (time) => {
                for (let i = 0; video.currentTime < time; i++) { check(i < 100, 'stuck at ' + video.currentTime); await wait(100); }
                const context = canvas.getContext('2d');
                context.drawImage(video, 0, 0, 16, 9);
                const shown = context.getImageData(8, 4, 1, 1).data[1] / 1.164 / 15;
                check(Math.abs(shown - video.currentTime) < 1, 'shows ' + shown + ' at ' + video.currentTime);
            };
            const source = new MediaSource();
            video.src = URL.createObjectURL(source);
            await once(source, 'sourceopen');
            const buffer = source.addSourceBuffer('video/mp4; codecs="av01.0.04M.08"');
            await append(0, fragments[0]);
            await appendSeconds(0, 4);
            source.duration = 12;
            await appendSeconds(8, 12);
            await wait(300);
            check(source.duration === 12, 'duration ' + source.duration);
            check(buffer.buffered.length === 2 && Math.abs(buffer.buffered.end(0) - 4) < 0.1, 'buffered');
            video.play();
            video.currentTime = 9;
            await checkPicture(9.5);
            video.currentTime = 2;
            await checkPicture(2.5);
            await appendSeconds(4, 8);
            await checkPicture(5.5);
            await checkPicture(8.5);
            const quality = video.getVideoPlaybackQuality();
            check(quality.totalVideoFrames > 20 && quality.droppedVideoFrames <= quality.totalVideoFrames && quality.creationTime > 0,
                'frames ' + quality.totalVideoFrames + ' dropped ' + quality.droppedVideoFrames);
            source.endOfStream();
            for (let i = 0; !video.ended; i++) { check(i < 100, 'no end at ' + video.currentTime); await wait(100); }
            check(video.paused && video.currentTime === video.duration, 'ended at ' + video.currentTime);
            video.play();
            await wait(300);
            check(video.currentTime < 2, 'replayed from ' + video.currentTime);
            await checkPicture(1.5);
        })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#
            .replace("VIDEO", &format!("{video:?}"));
        let mut engine = super::create_backend(true);
        engine.create_view(1, &page, 400, 300, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(40), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                    if title == "passed" { return; }
                    assert!(!title.starts_with("failed"), "{title}");
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn removed_videos_are_garbage_collected() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::removed_videos_are_garbage_collected") { return; }
        // Detached videos create their player at once.
        let page = "data:text/html,<script>const videos = [];\
            setInterval(() => { const video = document.createElement('video'); video.src = 'data:video/mp4,';\
              videos.push(new WeakRef(video));\
              const alive = videos.filter((video) => video.deref()).length;\
              if (videos.length === 20) document.title = 'alive ' + alive; }, 200)</script>";
        let mut engine = super::create_backend(true);
        engine.create_view(1, page, 200, 100, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(40), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event
                    && let Some(alive) = title.strip_prefix("alive ")
                {
                    assert!(alive.parse::<u32>().unwrap() < 15, "{alive} of 20 videos were kept");
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sizes are answered without rebuilding the stacking context tree: they must still be new.
    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "runs Servo"]
    fn sizes_follow_layout_changes() {
        use std::time::{Duration, Instant};
        if isolated_diagnostic("tests::sizes_follow_layout_changes") { return; }
        let page = r#"data:text/html,<!doctype html><body style="margin:0">
            <img id="image" width="7" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
                style="display:block; width:50px; height:20px; padding:3px; transform:scale(2)">
            <div id="box" style="height:10px; overflow:auto"><div id="content" style="height:100px"></div></div>
            <div id="other" style="width:40px; border:1px solid"></div><script>
            const check = (what, actual, expected) => { if (actual !== expected) throw what + ' is ' + actual + ', not ' + expected; };
            const seen = [];
            const resized = async (height, width) => {
                for (let i = 0; seen.at(-1) !== height + ' ' + width; i++) {
                    if (i > 100) throw 'observed ' + seen;
                    await new Promise((resolve) => setTimeout(resolve, 20));
                }
            };
            (async () => {
                check('first image width', image.width, 50);
                check('first scroll height', box.scrollHeight, 100);
                new ResizeObserver(([entry]) => other.style.width = entry.contentRect.height / 2 + 'px').observe(content);
                new ResizeObserver(([entry]) => seen.push(content.clientHeight + ' ' + entry.borderBoxSize[0].inlineSize))
                    .observe(other, { box: 'border-box' });
                await resized(100, 52);
                image.style.width = '80px'; image.style.height = '30px'; content.style.height = '300px';
                check('image width', image.width, 80);
                check('image height', image.height, 30);
                check('scroll height', box.scrollHeight, 300);
                check('box top', box.getBoundingClientRect().top, 36);
                await resized(300, 152);
                image.style.display = 'none';
                check('hidden image width', image.width, 7);
                check('moved box top', box.getBoundingClientRect().top, 0);
            })().then(() => document.title = 'passed', (error) => document.title = 'failed: ' + error)</script>"#;
        let mut engine = super::create_backend(true);
        engine.create_view(1, page, 400, 300, true);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(20), "the page never finished");
            engine.tick();
            for event in engine.drain_events() {
                if let wooble_engine::EngineEvent::TitleChanged { title, .. } = event {
                    if title == "passed" { return; }
                    assert!(!title.starts_with("failed"), "{title}");
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "loads YouTube through Servo for 15 seconds"]
    fn youtube_diagnostics() {
        if isolated_diagnostic("tests::youtube_diagnostics") { return; }
        super::youtube_diagnostic::run(super::youtube_diagnostic::Mode::Test);
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    #[ignore = "opens public websites through Servo"]
    fn servo_public_site_smoke_matrix() {
        use std::time::{Duration, Instant};

        let mut engine = super::create_backend(true);
        engine.set_request_filter(WoobleRuntime::default_runtime().snapshot_request_filter());
        let sites = [
            "https://example.com",
            "https://servo.org",
            "https://docs.rs",
            "https://github.com",
            "https://www.wikipedia.org",
            "https://news.ycombinator.com",
            "https://duckduckgo.com",
            "https://web.telegram.org",
            "https://www.reddit.com",
        ];
        let mut failures = Vec::new();
        let only_site = std::env::var("WOOBLE_SMOKE_SITE").ok();
        let timeout = std::env::var("WOOBLE_SMOKE_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(15);
        for (index, site) in sites.into_iter().enumerate() {
            if only_site.as_deref().is_some_and(|filter| !site.contains(filter)) {
                continue;
            }
            let id = index as u64 + 1;
            engine.set_visible_views(&[id]);
            let start = Instant::now();
            engine.create_view(id, site, 1200, 800, true);
            let mut page_loaded = false;
            let mut error_page = false;
            let mut page_title = String::new();
            while start.elapsed() < Duration::from_secs(timeout) {
                engine.tick();
                for event in engine.drain_events() {
                    match event {
                        wooble_engine::EngineEvent::PageLoaded { url, .. } => {
                            page_loaded = url.starts_with("https://");
                        }
                        wooble_engine::EngineEvent::TitleChanged { title, .. } => {
                            page_title = title;
                            let lower_title = page_title.to_ascii_lowercase();
                            error_page = lower_title.contains("error loading page")
                                || lower_title.contains("problem loading page")
                                || lower_title.contains("network error");
                        }
                        _ => {}
                    }
                }
                if (page_loaded || error_page) && engine.frame_buffer(id).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let has_frame = engine.frame_buffer(id).is_some();
            let rendered = page_loaded && !error_page && has_frame;
            let status = if rendered {
                "rendered"
            } else if has_frame && !error_page {
                "frame without load completion"
            } else {
                "failed"
            };
            println!("{site}\t{status}\t{} ms\t{page_title}", start.elapsed().as_millis());
            if !rendered {
                failures.push(site);
            }
            engine.destroy_view(id);
        }
        assert!(failures.is_empty(), "Smoke matrix failures: {failures:?}");
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    fn servo_opens_same_tab_link() {
        use std::time::{Duration, Instant};
        use wooble_engine::{EngineInput, EngineModifiers, EngineMouseButton};
        let script = WoobleRuntime::default_runtime();
        let mut core = BrowserCore::new(super::create_backend(false));
        let id = core.open_tab("about:blank", &script);
        core.engine.create_view(id, "data:text/html,<a href='data:text/html,%3Ctitle%3ENavigated%3C/title%3E'>Open</a>", 320, 240, true);
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && !core.engine.view_info(id).is_some_and(|v| v.loaded) {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        for event in [EngineInput::MouseMove { x: 12.0, y: 12.0 },
            EngineInput::MouseDown { x: 12.0, y: 12.0, button: EngineMouseButton::Left, modifiers: EngineModifiers::default() },
            EngineInput::MouseUp { x: 12.0, y: 12.0, button: EngineMouseButton::Left, modifiers: EngineModifiers::default() }] {
            core.send_input(id, event);
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && core.tab(id).unwrap().title != "Navigated" {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(id).unwrap().title, "Navigated");
    }

    #[cfg(feature = "servo-backend")]
    #[test]
    fn servo_opens_auxiliary_views_in_the_openers_workspace() {
        use std::time::{Duration, Instant};
        use wooble_engine::{EngineInput, EngineModifiers, EngineMouseButton};

        let script = WoobleRuntime::default_runtime();
        let mut core = BrowserCore::new(super::create_backend(false));
        let opener = core.open_tab_in_workspace(1, "about:blank", true, &script);
        core.engine.create_view(
            opener,
            "data:text/html,<body style='margin:0'><button style='height:40px' onclick=\"window.open('about:blank').document.title='Opened by script'\">Open by script</button><a style='display:block;height:40px' target='_blank' href='about:blank'>Open link</a><a style='display:block;height:40px' href='data:text/html,%253Ctitle%253EBackground%253C/title%253E'><span>Open in background</span></a>",
            320,
            240,
            true,
        );

        let deadline = Instant::now() + Duration::from_secs(15);
        let ready = |core: &BrowserCore| {
            core.engine.frame_buffer(opener).is_some()
                && core.engine.view_info(opener).is_some_and(|view| view.loaded)
        };
        while !ready(&core) && Instant::now() < deadline {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready(&core), "fixture did not finish loading and rendering");
        let click = |core: &mut BrowserCore, y, button, modifiers| {
            core.send_input(opener, EngineInput::MouseMove { x: 20.0, y });
            core.send_input(
                opener,
                EngineInput::MouseDown { x: 20.0, y, button, modifiers },
            );
            core.send_input(
                opener,
                EngineInput::MouseUp { x: 20.0, y, button, modifiers },
            );
        };
        click(&mut core, 20.0, EngineMouseButton::Left, EngineModifiers::default());
        let deadline = Instant::now() + Duration::from_secs(15);
        while !core.tabs.iter().any(|tab| tab.title == "Opened by script")
            && Instant::now() < deadline
        {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tabs.len(), 2);
        let popup = core.tabs.iter().find(|tab| tab.id != opener).unwrap();
        assert_eq!(popup.title, "Opened by script");
        assert_eq!(popup.workspace_id, 1);
        assert_eq!(core.active_tab_id, Some(popup.id));

        core.activate_tab(opener);
        click(&mut core, 48.0, EngineMouseButton::Left, EngineModifiers::default());
        let deadline = Instant::now() + Duration::from_secs(15);
        while core.tabs.len() < 3 && Instant::now() < deadline {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tabs.len(), 3);
        let link_tab = core.tab(core.active_tab_id.unwrap()).unwrap();
        assert_eq!(link_tab.workspace_id, 1);
        assert_ne!(link_tab.id, opener);
        assert_eq!(link_tab.url, "about:blank");

        core.activate_tab(opener);
        let original_url = core.tab(opener).unwrap().url.clone();
        for (button, ctrl) in [
            (EngineMouseButton::Middle, false),
            (EngineMouseButton::Left, true),
        ] {
            let prior_count = core.tabs.len();
            click(
                &mut core,
                90.0,
                button,
                EngineModifiers { ctrl, ..EngineModifiers::default() },
            );
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                core.tick(&script);
                if core.tabs.last().is_some_and(|tab| tab.title == "Background")
                    && core.tabs.len() > prior_count
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(core.tabs.len(), prior_count + 1, "button={button:?}, ctrl={ctrl}");
            let background_tab = core.tabs.last().unwrap();
            assert_eq!(background_tab.title, "Background", "button={button:?}, ctrl={ctrl}");
            assert_eq!(background_tab.workspace_id, 1);
            assert_eq!(background_tab.state, TabState::Background);
            assert_eq!(core.active_tab_id, Some(opener));
            assert_eq!(core.tab(opener).unwrap().url, original_url);
        }

        let prior_count = core.tabs.len();
        click(&mut core, 48.0, EngineMouseButton::Left, EngineModifiers::default());
        let deadline = Instant::now() + Duration::from_secs(15);
        while core.tabs.len() == prior_count && Instant::now() < deadline {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tabs.len(), prior_count + 1);
        assert_eq!(core.active_tab_id, core.tabs.last().map(|tab| tab.id));

        verify_servo_download(&mut core, opener, &script);
        verify_servo_page_customization(&mut core);
        verify_servo_per_domain_user_agent(&mut core);
        verify_servo_media_load_completion(&mut core);
        verify_servo_in_window_private_workspace(&mut core);
        verify_servo_cosmetic_adblock_and_memory_pressure(&mut core);
        verify_servo_reader_mode(&mut core);
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_page_customization(core: &mut BrowserCore) {
        use std::time::{Duration, Instant};

        // Verifies BOTH early injection via UserContentManager + UserScript (executes before
        // body inline script runs!) and UserStyleSheet / early CSS injection.
        let script = WoobleRuntime::compile(r#"
            on tab.open {
                tab.inject_css("body { color: rgb(17, 34, 51) }")
                tab.inject_js("window.__wooble_early = 'early-ok'; document.addEventListener('DOMContentLoaded', () => { document.title = window.__wooble_seen + '|' + getComputedStyle(document.body).color; });")
            }
        "#).unwrap();
        core.sync_request_filter(&script);
        let tab_id = core.open_url_in_workspace(
            core.active_workspace,
            "data:text/html,%3Chead%3E%3Ctitle%3EPlain%3C/title%3E%3C/head%3E%3Cbody%3EFixture%3Cscript%3Ewindow.__wooble_seen%20%3D%20window.__wooble_early%20%7C%7C%20'late'%3B%3C/script%3E%3C/body%3E".into(),
            true, &script,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core
                .tab(tab_id)
                .is_some_and(|tab| tab.title == "early-ok|rgb(17, 34, 51)")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(tab_id).unwrap().title, "early-ok|rgb(17, 34, 51)");
        let search = core.engine.find_in_page(tab_id, "Fixture", wooble_engine::FindDirection::First).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            core.tick(&script);
            if let Ok(result) = search.try_recv() {
                assert_eq!((result.current, result.total), (1, 1));
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("page search yielded no result");
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_per_domain_user_agent(core: &mut BrowserCore) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let received_ua = Arc::new(Mutex::new(String::new()));
        let captured = received_ua.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            for line in req.lines() {
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("user-agent")
                {
                    *captured.lock().unwrap() = value.trim().to_string();
                }
            }
            let body = "<!doctype html><head><title>UA</title></head><body><script>document.title = navigator.userAgent;</script></body>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let script = WoobleRuntime::compile(r#"
            on tab.open where host == "127.0.0.1" {
                tab.set_user_agent("WoobleCustomAgent/2.0")
            }
        "#)
        .unwrap();
        core.sync_request_filter(&script);
        let tab_id = core.open_url_in_workspace(
            core.active_workspace,
            format!("http://{addr}/ua-test"),
            true,
            &script,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core
                .tab(tab_id)
                .is_some_and(|tab| tab.title == "WoobleCustomAgent/2.0")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        server.join().unwrap();
        assert_eq!(*received_ua.lock().unwrap(), "WoobleCustomAgent/2.0");
        assert_eq!(core.tab(tab_id).unwrap().title, "WoobleCustomAgent/2.0");
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_media_load_completion(core: &mut BrowserCore) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        // Regression test for github.com: pages embedding `<video preload="metadata">` must
        // still fire `window.onload` and `LoadStatus::Complete` cleanly in Servo builds
        // without `media-gstreamer` (`servo-media-dummy`).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();
        let server = std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if stop_server.load(Ordering::Acquire) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/" {
                    let body = format!(
                        "<!doctype html><head><title>loading</title></head>\
                         <body><video src=\"http://{addr}/hero.mp4\" preload=\"metadata\" muted></video>\
                         <script>window.addEventListener('load', () => {{ document.title = 'media-load-complete'; }});</script></body>"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 4\r\nConnection: close\r\n\r\n0000",
                    );
                }
            }
        });

        let script = WoobleRuntime::default_runtime();
        core.sync_request_filter(&script);
        let tab_id = core.open_url_in_workspace(0, format!("http://{addr}/"), true, &script);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            let loaded = core.engine.view_info(tab_id).is_some_and(|v| v.loaded);
            let title_ok = core
                .tab(tab_id)
                .is_some_and(|t| t.title == "media-load-complete");
            if loaded && title_ok {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(
            core.engine.view_info(tab_id).is_some_and(|v| v.loaded),
            "page with <video preload='metadata'> must reach LoadStatus::Complete"
        );
        assert_eq!(core.tab(tab_id).unwrap().title, "media-load-complete");

        stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(addr);
        server.join().unwrap();
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_in_window_private_workspace(core: &mut BrowserCore) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        // Serve a tiny local HTTP page that reads and writes `localStorage.secret` and sets
        // `document.title = 'prev=' + (prev ?? 'none')` so we can verify real cross-process
        // isolation between a normal tab and an in-window Private Workspace tab.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_server = stop.clone();
        let server = std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if stop_server.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                if path == "/favicon.ico" {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let value = path.strip_prefix("/set/").unwrap_or("read");
                let body = format!(
                    "<!doctype html><head><title>init</title></head>\
                     <body style='margin:0;width:100%;height:100%;background:#224488;'>\
                     <script>\
                     const prev = localStorage.getItem('wooble_secret') || 'none';\
                     if ('{value}' !== 'read') localStorage.setItem('wooble_secret', '{value}');\
                     document.title = 'prev=' + prev;\
                     </script></body>"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let script = WoobleRuntime::default_runtime();
        core.sync_request_filter(&script);
        core.sync_script_context(&script, None);

        // 1. Normal workspace tab writes 'normal-val' into localStorage.
        let normal_tab = core.open_url_in_workspace(
            0,
            format!("http://{addr}/set/normal-val"),
            true,
            &script,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(normal_tab).is_some_and(|t| t.title == "prev=none") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(normal_tab).unwrap().title, "prev=none");
        verify_servo_page_command(core, normal_tab);

        // 2. Open an in-window Private Workspace alongside normal tabs and visit the SAME origin.
        //    Because it runs in an isolated ephemeral `--private-engine` worker, it MUST NOT see
        //    'normal-val', and it must render a real RGBA frame over IPC!
        let priv_ws = core.open_private_workspace(&script);
        let priv_tab = core.open_url_in_workspace(
            priv_ws,
            format!("http://{addr}/set/private-val"),
            true,
            &script,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            core.tick(&script);
            let title_ok = core.tab(priv_tab).is_some_and(|t| t.title == "prev=none");
            let frame_ok = core.engine.frame_buffer(priv_tab).is_some();
            if title_ok && frame_ok {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            core.tab(priv_tab).unwrap().title,
            "prev=none",
            "in-window Private Workspace must NOT see normal workspace localStorage"
        );
        assert!(
            core.engine.frame_buffer(priv_tab).is_some(),
            "in-window Private Workspace must stream rendered RGBA frames"
        );
        verify_servo_page_command(core, priv_tab);

        // 3. Close Private Workspace (terminates ephemeral worker) and open a fresh one:
        //    'private-val' must be completely gone!
        assert!(core.close_private_workspace());
        let priv_ws2 = core.open_private_workspace(&script);
        let priv_tab2 = core.open_url_in_workspace(
            priv_ws2,
            format!("http://{addr}/read"),
            true,
            &script,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(priv_tab2).is_some_and(|t| t.title == "prev=none") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            core.tab(priv_tab2).unwrap().title,
            "prev=none",
            "closing Private Workspace must completely erase its localStorage"
        );
        assert!(core.close_private_workspace());

        // 4. Normal tab still sees 'normal-val' (untouched by private session teardown!).
        let normal_tab2 = core.open_url_in_workspace(
            0,
            format!("http://{addr}/read"),
            true,
            &script,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(normal_tab2).is_some_and(|t| t.title == "prev=normal-val") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(normal_tab2).unwrap().title, "prev=normal-val");

        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = std::net::TcpStream::connect(addr);
        server.join().unwrap();
    }

    /// A `command` changes the page that is open now, a private one through its own process.
    #[cfg(feature = "servo-backend")]
    fn verify_servo_page_command(core: &mut BrowserCore, tab_id: u64) {
        use std::time::{Duration, Instant};

        let script = WoobleRuntime::compile(r#"command "Recolor" => {
            tab.inject_css("body { color: rgb(1, 2, 3) }")
            tab.inject_js("document.title = 'command|' + getComputedStyle(document.body).color;")
        }"#).unwrap();
        core.activate_tab(tab_id);
        core.apply_action(script.commands()[0].action.clone(), &script);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !core.tab(tab_id).unwrap().title.starts_with("command") {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(tab_id).unwrap().title, "command|rgb(1, 2, 3)");
        verify_servo_element_picking(core, tab_id);
    }

    /// Run a script on the page and wait for its answer.
    #[cfg(feature = "servo-backend")]
    fn ask_servo_page(core: &mut BrowserCore, tab_id: u64, source: String) -> Option<String> {
        use std::time::{Duration, Instant};

        let answer = core.engine.run_page_script(tab_id, source).unwrap();
        let script = WoobleRuntime::default_runtime();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            match answer.try_recv() {
                Ok(text) => return Some(text),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!("the page did not answer")
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_element_picking(core: &mut BrowserCore, tab_id: u64) {
        let page = r#"(() => {
            document.body.innerHTML = '<main><div class="ad"><p style="margin:0;height:90vh">a</p></div><div class="ad"></div></main>';
            document.body.style.margin = '0';
            return 'ready';
        })()"#;
        assert_eq!(ask_servo_page(core, tab_id, page.into()).as_deref(), Some("ready"));
        let picker = include_str!("../crates/wooble-ui/src/hide_element.js");
        let found = ask_servo_page(core, tab_id, format!("(() => {{ const at = [0.5, 0.5];\n{picker}\n}})()"));
        // The paragraph and its wrappers have the same size, so the outermost one stands for all.
        assert_eq!(found.as_deref(), Some("body > main:nth-of-type(1)"));
        assert_eq!(ask_servo_page(core, tab_id, "throw new Error('x')".into()), None);
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_cosmetic_adblock_and_memory_pressure(core: &mut BrowserCore) {
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wooble-cosmetic-servo-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let filter_path = dir.join("easylist-mini.txt");
        std::fs::write(&filter_path, "||ads.test.invalid^\n##.wooble-test-ad-banner\n").unwrap();

        let mut script = WoobleRuntime::default_runtime();
        let (domains, cosmetic) = script.load_managed_blocklists(&[filter_path.clone()]);
        assert!(domains >= 1 && cosmetic >= 1);
        core.sync_request_filter(&script);

        let tab_id = core.open_url_in_workspace(
            0,
            "data:text/html,%3Cbody%3E%3Cdiv%20class%3D%22wooble-test-ad-banner%22%3EAd%3C%2Fdiv%3E%3Cscript%3Edocument.title%20%3D%20getComputedStyle(document.querySelector('.wooble-test-ad-banner')).display%3B%3C%2Fscript%3E%3C%2Fbody%3E".into(),
            true,
            &script,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(tab_id).is_some_and(|t| t.title == "none") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            core.tab(tab_id).unwrap().title,
            "none",
            "cosmetic UserStyleSheet must hide matched ad element with display: none"
        );

        // Exercise native Servo::trigger_memory_pressure() (SpiderMonkey JS_GC + Constellation GC
        // broadcast + inactive image_cache clear + HTTP cache spill + Windows working-set trim).
        core.trim_memory_now();
        for _ in 0..20 {
            core.tick(&script);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(core.engine.view_info(tab_id).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_reader_mode(core: &mut BrowserCore) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let body = concat!(
                "<!doctype html><head><title>article-init</title></head><body>",
                "<nav><a href='/'>Home</a></nav>",
                "<article><h1>Wooble Reader Verification</h1>",
                "<p>Wooble is a lightweight native Rust and Servo browser engineered to stay dramatically below Chrome memory usage while offering clean reading typography without reloading the document.</p>",
                "<p>This second paragraph ensures the content scorer picks the article body cleanly and renders it inside the dedicated reader overlay.</p>",
                "</article>",
                "<script>",
                "const sync = () => { document.title = document.getElementById('__wooble_reader_root') ? 'reader-on' : 'reader-off'; };",
                "new MutationObserver(sync).observe(document.body, { childList: true });",
                "sync();",
                "</script></body>"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let script = WoobleRuntime::default_runtime();
        let tab_id = core.open_url_in_workspace(0, format!("http://{addr}/article"), true, &script);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(tab_id).is_some_and(|t| t.title == "reader-off") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.tab(tab_id).unwrap().title, "reader-off");

        // Toggle Reader Mode ON
        core.toggle_reader_mode(tab_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(tab_id).is_some_and(|t| t.title == "reader-on") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            core.tab(tab_id).unwrap().title,
            "reader-on",
            "toggle_reader_mode must inject #__wooble_reader_root"
        );

        // Toggle Reader Mode OFF (non-destructive restore without reload)
        core.toggle_reader_mode(tab_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(&script);
            if core.tab(tab_id).is_some_and(|t| t.title == "reader-off") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            core.tab(tab_id).unwrap().title,
            "reader-off",
            "second toggle_reader_mode must cleanly restore original page"
        );

        server.join().unwrap();
    }

    #[cfg(feature = "servo-backend")]
    fn verify_servo_download(core: &mut BrowserCore, tab_id: u64, script: &WoobleRuntime) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
        use wooble_core::downloads::{DownloadManager, DownloadStatus};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = [0; 1024];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
                .unwrap();
        });

        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("wooble-servo-download-{stamp}"));
        core.downloads = DownloadManager::with_dir(dir.clone());
        core.activate_tab(tab_id);
        core.engine.navigate(tab_id, &format!("http://{addr}/example.zip"));

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            core.tick(script);
            if core.downloads.items().first().is_some_and(|item| !item.is_active()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(core.downloads.items().len(), 1);
        assert_eq!(core.downloads.items()[0].status, DownloadStatus::Completed);
        assert_eq!(std::fs::read(dir.join("example.zip")).unwrap(), b"hello");
        std::fs::remove_file(dir.join("example.zip")).unwrap();
        std::fs::remove_dir(dir).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn wooble_wbl_and_all_ui_presets_compile_cleanly() {
        let root_script = include_str!("../wooble.wbl");
        let rt = WoobleRuntime::compile(root_script)
            .expect("root wooble.wbl must compile without errors");
        assert!(rt.bytecode_bytes() > 0);
        assert!(rt.rule_count() >= 3);

        for preset in PRESETS {
            let themed = wooble_lang::edit::with_theme(root_script, preset.source).unwrap();
            let compiled = WoobleRuntime::compile(&themed)
                .unwrap_or_else(|errs| panic!("theme '{}' failed to compile: {errs:?}", preset.name));
            assert_eq!(compiled.theme(), WoobleRuntime::compile(preset.source).unwrap().theme());
            assert_eq!(compiled.bindings(), rt.bindings());
            assert_eq!(compiled.rule_count(), rt.rule_count());
        }
    }

    #[test]
    fn a_config_from_an_unrelated_working_folder_is_ignored() {
        let root = std::env::temp_dir().join(format!("wooble-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let debug_dir = root.join("repo/target/debug");
        let release_dir = root.join("repo/target/release");
        let installed_dir = root.join("users/alice/AppData/Local/WoobleApp");
        let downloads = root.join("users/alice/Downloads");
        for dir in [&debug_dir, &release_dir, &installed_dir, &downloads] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let debug_exe = debug_dir.join("wooble.exe");
        let release_exe = release_dir.join("wooble.exe");
        let installed_exe = installed_dir.join("wooble.exe");

        // Place untrusted wooble.wbl in Downloads, ancestor user folder, and repo without Cargo.toml.
        for dir in [&root.join("repo"), &root.join("users/alice"), &downloads] {
            std::fs::write(dir.join("wooble.wbl"), "").unwrap();
        }

        // Unrelated folder and ancestor directories must never supply wooble.wbl.
        assert_eq!(super::config_path(&debug_exe, &downloads), debug_dir.join("wooble.wbl"));
        assert_eq!(
            super::config_path(&installed_exe, &root.join("users/alice")),
            installed_dir.join("wooble.wbl")
        );
        // Even repo/target/debug must not use cwd/wooble.wbl without Cargo.toml.
        assert_eq!(super::config_path(&debug_exe, &root.join("repo")), debug_dir.join("wooble.wbl"));

        // With Cargo.toml present, dev checkout target/{debug,release} loads repo/wooble.wbl.
        std::fs::write(root.join("repo/Cargo.toml"), "[workspace]\n").unwrap();
        assert_eq!(super::config_path(&debug_exe, &root.join("repo")), root.join("repo/wooble.wbl"));
        assert_eq!(super::config_path(&release_exe, &root.join("repo")), root.join("repo/wooble.wbl"));

        #[cfg(windows)]
        {
            let upper_repo = std::path::PathBuf::from(
                root.join("REPO").to_string_lossy().into_owned(),
            );
            assert_eq!(super::config_path(&debug_exe, &upper_repo), upper_repo.join("wooble.wbl"));
        }

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_runtime_preserves_existing_non_utf8_config_and_writes_missing_config() {
        let root = std::env::temp_dir().join(format!("wooble-runtime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let missing = root.join("missing.wbl");
        let _ = super::load_runtime(&missing);
        assert!(missing.is_file(), "missing config should be created with defaults");

        let non_utf8 = root.join("cp1251.wbl");
        let raw_bytes = vec![0xFF, 0xFE, 0xC0, 0xC1, b'\n'];
        std::fs::write(&non_utf8, &raw_bytes).unwrap();
        let _ = super::load_runtime(&non_utf8);
        assert_eq!(
            std::fs::read(&non_utf8).unwrap(),
            raw_bytes,
            "load_runtime must never overwrite an existing unreadable/non-UTF-8 config"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cli_args_honors_double_dash_and_skips_argv0() {
        let parsed = super::CliArgs::from_os_args([
            std::ffi::OsString::from("--private"), // argv[0] must be ignored
            std::ffi::OsString::from("--portable"),
            std::ffi::OsString::from("--"),
            std::ffi::OsString::from("--private"),
            std::ffi::OsString::from("--register-default-browser"),
            std::ffi::OsString::from("https://example.com/"),
        ]);
        assert!(parsed.portable);
        assert!(!parsed.private);
        assert!(!parsed.register_default_browser);
        assert_eq!(parsed.urls, vec!["https://example.com/"]);
    }

    #[test]
    fn full_stack_lang_core_engine_integration() {
        let root_script = include_str!("../wooble.wbl");
        let rt = WoobleRuntime::compile(root_script).expect("compile wooble.wbl");
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));

        let decision = |url: &str, resource_type: &str| {
            rt.eval_request(&wooble_types::RequestInfo {
                url: url.into(),
                host: wooble_types::extract_host(url),
                path: "/".into(),
                resource_type: resource_type.into(),
                is_third_party: true,
            })
            .0
        };
        assert_eq!(
            decision("https://stats.doubleclick.net/", "image"),
            wooble_types::RuleDecision::Block
        );
        assert_eq!(
            decision("https://cdn.wooble.dev/", "stylesheet"),
            wooble_types::RuleDecision::Allow
        );

        let news_id = core.open_tab("https://daily.news.example.org/world", &rt);
        let news_tab = core.tab(news_id).expect("news tab exists");
        assert!(
            !news_tab.js_enabled,
            "on tab.open rule should disable JS on *.news.*"
        );

        let other_id = core.open_tab("https://example.org/docs", &rt);
        core.activate_tab(other_id);

        if let Some(t) = core.tabs.iter_mut().find(|t| t.id == news_id) {
            t.extra_idle_secs = 240;
        }
        core.enforce_memory_policy(&rt);

        let news_after = core.tab(news_id).expect("news tab still exists");
        assert!(
            matches!(news_after.state, TabState::Hibernated { .. }),
            "on tab.idle(3m) bytecode hook should hibernate idle tab"
        );
        assert!(
            core.engine.view_info(news_id).is_none(),
            "hibernated tab must release its engine view"
        );
    }
}
