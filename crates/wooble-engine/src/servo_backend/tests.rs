use super::*;
use std::time::{Duration, Instant};

#[derive(Default)]
struct TestClipboard(RefCell<String>);

impl servo::ClipboardDelegate for TestClipboard {
    fn get_text(&self, _webview: WebView, request: servo::StringRequest) {
        request.success(self.0.borrow().clone());
    }

    fn set_text(&self, _webview: WebView, text: String) {
        self.0.replace(text);
    }
}

fn spin_until(engine: &mut ServoEngine, mut ready: impl FnMut(&ServoEngine) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        engine.tick();
        if ready(engine) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for Servo");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn verify_clipboard_selection_and_cyrillic_ime(engine: &mut ServoEngine) {
    let clipboard = Rc::new(TestClipboard::default());
    let html = concat!(
        "data:text/html,<input id='a'><textarea id='b'></textarea>",
        "<script>window.ends = []; ",
        "document.addEventListener('compositionend', e => ends.push(e.data));</script>",
    );
    engine.create_view(1, "about:blank", 320, 240, true);
    let old = engine.slots.get_mut(&1).unwrap().live.take().unwrap();
    let servo = engine.ensure_servo();
    let live = LiveServoView {
        webview: WebViewBuilder::new(&servo, old.rendering_context.clone())
            .url(Url::parse(html).unwrap())
            .delegate(engine.delegate.clone())
            .clipboard_delegate(clipboard.clone())
            .build(),
        reader: FrameReader::new(old.rendering_context.clone(), false),
        rendering_context: old.rendering_context.clone(),
        renderer_mode: old.renderer_mode,
        frame: None,
        generation: 0,
        composing: Cell::new(None),
    };
    engine.tear_down_live(1, Some(old));
    let webview = live.webview.clone();
    engine.shared.borrow_mut().webview_to_tab.insert(webview.id(), 1);
    engine.slots.get_mut(&1).unwrap().live = Some(live);
    spin_until(engine, |_| webview.load_status() == LoadStatus::Complete);

    let run = |engine: &mut ServoEngine, script: &str| {
        let result = Rc::new(RefCell::new(None));
        let response = result.clone();
        webview.evaluate_javascript(script, move |value| {
            response.replace(Some(value));
        });
        spin_until(engine, |_| result.borrow().is_some());
        result.take().unwrap().expect("evaluate the test page")
    };
    let assert_text = |engine: &mut ServoEngine, script: &str, expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let value = run(engine, script);
            if matches!(&value, servo::JSValue::String(text) if text == expected) {
                return;
            }
            assert!(Instant::now() < deadline, "{script} did not return {expected:?}: {value:?}");
        }
    };
    let select_all = |engine: &mut ServoEngine| {
        let ctrl = EngineModifiers {
            ctrl: !cfg!(target_os = "macos"),
            meta: cfg!(target_os = "macos"),
            ..EngineModifiers::default()
        };
        engine.send_input(1, EngineInput::KeyDown {
            key: EngineKey::Char("a".into()),
            modifiers: ctrl,
        });
        engine.send_input(1, EngineInput::KeyUp {
            key: EngineKey::Char("a".into()),
            modifiers: ctrl,
        });
    };

    for field in ["a", "b"] {
        run(engine, &format!("var field = document.getElementById('{field}'); field.focus(); field.value = 'Привет'; field.setSelectionRange(0, 0);"));
        spin_until(engine, |engine| engine.ime_area(1).is_some());

        select_all(engine);
        assert_text(engine, "String(field.selectionEnd - field.selectionStart)", "6");
        clipboard.0.replace(String::new());
        engine.send_input(1, EngineInput::Copy);
        spin_until(engine, |_| *clipboard.0.borrow() == "Привет");
        assert_text(engine, "field.value", "Привет");

        clipboard.0.replace(String::new());
        engine.send_input(1, EngineInput::Cut);
        spin_until(engine, |_| *clipboard.0.borrow() == "Привет");
        assert_text(engine, "field.value", "");
        clipboard.0.replace("мир".into());
        engine.send_input(1, EngineInput::Paste);
        assert_text(engine, "field.value", "мир");

        select_all(engine);
        engine.send_input(1, EngineInput::ImeCommit("Ж".into()));
        assert_text(engine, "field.value", "Ж");
        engine.send_input(1, EngineInput::ImePreedit("е".into()));
        assert_text(engine, "field.value", "Же");
        engine.send_input(1, EngineInput::ImePreedit("е\u{308}".into()));
        assert_text(engine, "field.value", "Же\u{308}");
        engine.send_input(1, EngineInput::ImeCommit("ё".into()));
        assert_text(engine, "field.value", "Жё");
        assert_text(engine, "ends.at(-1)", "ё");
        engine.send_input(1, EngineInput::ImePreedit("ю".into()));
        assert_text(engine, "field.value", "Жёю");
        engine.send_input(1, EngineInput::ImePreedit(String::new()));
        assert_text(engine, "field.value", "Жё");
        assert_text(engine, "ends.at(-1)", "");
    }
    run(engine, "field.blur()");
    spin_until(engine, |engine| engine.ime_area(1).is_none());
    engine.destroy_view(1);
}

#[test]
fn servo_renders_debounces_resize_and_handles_web_field_input() {
    let mut engine = ServoEngine::new();
    let html_url = "data:text/html,<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:%23ff3366;}</style>";
    engine.create_view(1, html_url, 240, 160, true);
    assert_eq!(engine.active_view_count(), 1);

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        engine.tick();
        if let Some(fb) = engine.frame_buffer(1) {
            let has_target_pink = fb
                .rgba
                .chunks_exact(4)
                .any(|px| px[0] > 230 && px[1] < 80 && px[2] > 80 && px[2] < 130);
            if has_target_pink {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let fb = engine
        .frame_buffer(1)
        .expect("Servo SoftwareRenderingContext should produce an RGBA frame");
    assert_eq!(fb.width, 240);
    assert_eq!(fb.height, 160);
    assert_eq!(fb.rgba.len(), 240 * 160 * 4);
    assert!(
        fb.rgba
            .chunks_exact(4)
            .any(|px| px[0] > 230 && px[1] < 80 && px[2] > 80 && px[2] < 130),
        "Rendered pixels should contain the #ff3366 background color from HTML/CSS"
    );

    let original = PhysicalSize::new(240, 160);
    let context = engine.slots[&1].live.as_ref().unwrap().rendering_context.clone();
    engine.resize(1, 280, 190);
    assert!(engine.next_resize_deadline().is_some());
    engine.resize(1, original.width, original.height);
    assert_eq!(engine.next_resize_deadline(), None);
    assert_eq!(context.size(), original);

    engine.resize(1, 280, 190);
    engine.resize(1, 360, 220);
    let deadline = engine.next_resize_deadline().unwrap();
    engine.resize(1, 360, 220);
    assert_eq!(engine.next_resize_deadline(), Some(deadline));
    engine.apply_pending_resizes(deadline - Duration::from_millis(1));
    assert_eq!(context.size(), original);
    assert_eq!(engine.view_info(1).unwrap().width, original.width);

    spin_until(&mut engine, |engine| {
        engine.frame_buffer(1).is_some_and(|frame| (frame.width, frame.height) == (360, 220))
    });
    assert_eq!(context.size(), PhysicalSize::new(360, 220));
    assert_eq!(engine.next_resize_deadline(), None);
    drop(context);

    // Hibernation frees the WebView and discards an outstanding resize.
    engine.resize(1, 400, 240);
    engine.destroy_view(1);
    assert_eq!(engine.active_view_count(), 0);
    assert!(engine.frame_buffer(1).is_none());
    assert_eq!(engine.next_resize_deadline(), None);

    // Servo initializes process-wide options once, so share the engine across scenarios.
    verify_clipboard_selection_and_cyrillic_ime(&mut engine);
    verify_hidden_tab_skips_read_to_image(&mut engine);
    verify_hybrid_gpu_renderer_renders_or_falls_back(&mut engine);
    verify_inline_svg_takes_css_colors(&mut engine);
    verify_js_toggle_stops_inline_scripts(&mut engine);
    verify_reader_mode_body_fallback_and_sanitization(&mut engine);
    #[cfg(windows)]
    verify_window_draws_the_page_texture(&mut engine);
}

#[test]
fn activation_requires_fresh_gesture_for_risky_downloads() {
    let mut act = Activation::default();
    assert!(!act.allows_download("installer.exe"));
    assert!(!act.allows_download("setup.MSI"));
    assert!(!act.allows_download("script.ps1"));
    assert!(!act.allows_download("payload.exe."));
    assert!(!act.allows_download("disk.iso"));
    assert!(act.allows_download("report.pdf"));
    assert!(!act.allows_download("second.pdf"));

    let mut fresh = Activation {
        at: Some(Instant::now()),
        downloads: 0,
    };
    assert!(fresh.allows_download("installer.exe"));
    assert!(fresh.allows_download("archive.zip"));
}

#[test]
fn not_downloads_is_scoped_per_tab_and_capped() {
    let mut state = SharedEngineState::default();
    state.mark_not_download(1, "https://example.org/file.zip");
    assert!(!state.take_not_download(2, "https://example.org/file.zip"));
    assert!(state.take_not_download(1, "https://example.org/file.zip"));
    assert!(!state.take_not_download(1, "https://example.org/file.zip"));

    for i in 0..(MAX_NOT_DOWNLOADS_PER_TAB + 5) {
        state.mark_not_download(3, &format!("https://example.org/{i}.zip"));
    }
    assert_eq!(state.not_downloads[&3].len(), MAX_NOT_DOWNLOADS_PER_TAB);
    assert!(!state.take_not_download(3, "https://example.org/0.zip"));
    assert!(state.take_not_download(
        3,
        &format!("https://example.org/{}.zip", MAX_NOT_DOWNLOADS_PER_TAB + 4)
    ));
}

#[test]
fn pending_clicks_expire_and_queued_input_coalesces_mouse_moves() {
    let mut state = SharedEngineState::default();
    let now = Instant::now();
    let event_1: InputEventId = serde_json::from_str("1").unwrap();
    let event_2: InputEventId = serde_json::from_str("2").unwrap();
    state.pending_clicks.insert(
        1,
        PendingClick {
            event_id: event_1,
            background: false,
            created_at: now - PENDING_CLICK_TIMEOUT - Duration::from_millis(10),
        },
    );
    state.pending_clicks.insert(
        2,
        PendingClick {
            event_id: event_2,
            background: true,
            created_at: now,
        },
    );
    state.expire_stale_pending_clicks(now);
    assert!(!state.pending_clicks.contains_key(&1));
    assert!(state.pending_clicks.contains_key(&2));

    let mut queue = Vec::new();
    push_queued_input(&mut queue, EngineInput::MouseMove { x: 1.0, y: 2.0 });
    push_queued_input(&mut queue, EngineInput::MouseMove { x: 5.0, y: 6.0 });
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0], EngineInput::MouseMove { x: 5.0, y: 6.0 });

    for i in 0..(MAX_QUEUED_INPUT_PER_TAB + 10) {
        push_queued_input(&mut queue, EngineInput::TextInput(i.to_string()));
    }
    assert_eq!(queue.len(), MAX_QUEUED_INPUT_PER_TAB);
}

#[test]
fn restore_host_gl_context_returns_false_when_uncaptured() {
    assert!(!crate::restore_host_gl_context());
}

fn verify_reader_mode_body_fallback_and_sanitization(engine: &mut ServoEngine) {
    let page = concat!(
        "data:text/html,<!doctype html><body>",
        "<p id='keep' onclick='window.clicked=1'>Short body fallback paragraph.</p>",
        "<a href='javascript:alert(1)'>bad</a>",
        "<img data-src='javascript:alert(2)' onerror='window.pwn=1'>",
        "<svg><circle r='5'/></svg>",
        "</body>"
    );
    engine.set_visible_views(&[45]);
    engine.create_view(45, page, 320, 200, true);
    let webview = engine.slots[&45].live.as_ref().unwrap().webview.clone();
    spin_until(engine, |_| webview.load_status() == LoadStatus::Complete);

    engine.toggle_reader_mode(45, true);
    let eval = |engine: &mut ServoEngine, script: &str| {
        let rx = engine.run_page_script(45, script.to_string()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            engine.tick();
            if let Ok(value) = rx.try_recv() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out evaluating {script}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let check = eval(
        engine,
        concat!(
            "(() => {",
            "const r = document.getElementById('__wooble_reader_root');",
            "if (!r) return 'missing';",
            "const hasBody = !!r.querySelector('body');",
            "const hasSvg = !!r.querySelector('svg');",
            "const p = r.querySelector('.wr-body p');",
            "const a = r.querySelector('.wr-body a');",
            "const img = r.querySelector('.wr-body img');",
            "const globals = ('__WOOBLE_READER_DARK__' in window) || ('__WOOBLE_READER_RU__' in window) || ('__wooble_reader_prev_scroll' in window);",
            "return [hasBody, hasSvg, !!p && p.textContent.includes('Short body'), p?.hasAttribute('onclick'), p?.hasAttribute('id'), a?.hasAttribute('href'), img?.hasAttribute('src'), img?.hasAttribute('onerror'), globals].join(',');",
            "})()"
        ),
    );
    assert_eq!(check, "false,false,true,false,false,false,false,false,false");

    engine.toggle_reader_mode(45, true);
    let after_exit = eval(
        engine,
        "String(document.getElementById('__wooble_reader_root') === null)",
    );
    assert_eq!(after_exit, "true");
    engine.destroy_view(45);
}

fn verify_inline_svg_takes_css_colors(engine: &mut ServoEngine) {
    // CSS `fill`, `currentColor`, `xmlns` from markup or script: black, black and blank without the fix.
    let page = "data:text/html,<!doctype html><style>body{margin:0;display:flex;color:%2300f}svg{width:100px;height:140px;flex:none}.a{fill:%230f0}</style><svg xmlns='http://www.w3.org/2000/svg' class='a' viewBox='0 0 1 1' preserveAspectRatio='none'><path d='M0 0h1v1H0z'/></svg><svg fill='currentColor' viewBox='0 0 1 1' preserveAspectRatio='none'><path d='M0 0h1v1H0z'/></svg><script>const n='http://www.w3.org/2000/svg',s=document.createElementNS(n,'svg'),p=document.createElementNS(n,'path');s.setAttribute('xmlns',n);s.setAttribute('viewBox','0 0 1 1');s.setAttribute('preserveAspectRatio','none');s.setAttribute('fill','red');p.setAttribute('d','M0 0h1v1H0z');s.append(p);document.body.append(s)</script>";
    engine.set_visible_views(&[30]);
    engine.create_view(30, page, 300, 140, true);
    spin_until(engine, |engine| {
        engine.frame_buffer(30).is_some_and(|fb| {
            let pixel = |x: usize| &fb.rgba[(70 * 300 + x) * 4..][..3];
            pixel(50) == [0, 255, 0] && pixel(150) == [0, 0, 255] && pixel(250) == [255, 0, 0]
        })
    });
    engine.destroy_view(30);
}

fn verify_hybrid_gpu_renderer_renders_or_falls_back(engine: &mut ServoEngine) {
    let blue = "data:text/html,<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:%233366ff;}</style>";
    engine.set_visible_views(&[20]);
    engine.set_tab_renderer(20, RendererMode::Gpu);
    engine.create_view(20, blue, 200, 140, true);
    spin_until(engine, |engine| {
        engine.frame_buffer(20).is_some_and(|fb| {
            fb.rgba
                .chunks_exact(4)
                .any(|px| px[0] < 90 && px[1] > 70 && px[1] < 140 && px[2] > 220)
        })
    });
    let info = engine.view_info(20).expect("gpu view slot exists");
    assert!(matches!(info.renderer, RendererMode::Gpu | RendererMode::Software));
    println!("Hybrid GPU test active renderer: {:?}", info.renderer);
    engine.destroy_view(20);
}

fn verify_hidden_tab_skips_read_to_image(engine: &mut ServoEngine) {
    let pink = "data:text/html,<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:%23ff3366;}</style>";
    let green = "data:text/html,<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:%2322cc66;}</style>";

    // Only tab 10 is visible; tab 11 stays hidden in the background.
    engine.set_visible_views(&[10]);
    engine.create_view(10, pink, 200, 140, true);
    engine.create_view(11, green, 200, 140, true);

    spin_until(engine, |engine| {
        let visible_rendered = engine.frame_buffer(10).is_some_and(|fb| {
            fb.rgba
                .chunks_exact(4)
                .any(|px| px[0] > 230 && px[1] < 80 && px[2] > 80 && px[2] < 130)
        });
        let hidden_loaded = engine
            .slots
            .get(&11)
            .and_then(|s| s.live.as_ref())
            .is_some_and(|l| l.webview.load_status() == LoadStatus::Complete);
        visible_rendered && hidden_loaded
    });

    // Hidden tab 11 must NOT have triggered `read_to_image` while off-screen!
    assert!(
        engine.frame_buffer(11).is_none(),
        "hidden background tab must skip read_to_image until shown"
    );

    // Now reveal tab 11 (e.g. Split View or switching to it) — it must immediately paint & read!
    engine.set_visible_views(&[10, 11]);
    spin_until(engine, |engine| {
        engine.frame_buffer(11).is_some_and(|fb| {
            fb.rgba
                .chunks_exact(4)
                .any(|px| px[0] < 80 && px[1] > 180 && px[2] > 70 && px[2] < 140)
        })
    });

    engine.destroy_view(10);
    engine.destroy_view(11);
}

fn verify_js_toggle_stops_inline_scripts(engine: &mut ServoEngine) {
    // The page paints red when any of its own scripts run, green through <noscript> otherwise.
    const PAGE: &str = concat!(
        "data:text/html,<body style='margin:0;background:white'>",
        "<script>document.body.style.background='red'</script>",
        "<noscript><style>body{background:lime !important}</style></noscript>",
        "<img src='data:,' onerror=\"document.body.style.background='red'\">",
    );
    fn color(engine: &ServoEngine) -> Option<[u8; 3]> {
        engine.frame_buffer(40).map(|fb| {
            let center = (fb.height / 2 * fb.width + fb.width / 2) as usize * 4;
            [fb.rgba[center], fb.rgba[center + 1], fb.rgba[center + 2]]
        })
    }
    engine.set_visible_views(&[40]);
    engine.create_view(40, PAGE, 200, 100, false);
    spin_until(engine, |engine| color(engine) == Some([0, 255, 0]));
    engine.set_js_enabled(40, true);
    engine.reload(40);
    spin_until(engine, |engine| color(engine) == Some([255, 0, 0]));
    engine.set_js_enabled(40, false);
    engine.reload(40);
    spin_until(engine, |engine| color(engine) == Some([0, 255, 0]));
    engine.destroy_view(40);
}

#[cfg(windows)]
fn verify_window_draws_the_page_texture(engine: &mut ServoEngine) {
    use glow::HasContext;

    // Any context can stand in for the browser window.
    let window =
        HardwareRenderingContext::new(PhysicalSize::new(64, 64), RendererMode::Software).unwrap();
    window.make_current().unwrap();
    crate::capture_host_gl_context();

    let page = "data:text/html,<body style='margin:0;background:blue'><div style='height:50px;background:red'>";
    engine.set_visible_views(&[50]);
    engine.create_view(50, page, 200, 100, true);
    let gl = window.glow_gl_api();
    let mut pixels = vec![0u8; 200 * 100 * 4];
    spin_until(engine, |engine| {
        let Some(frame) = engine.frame_buffer(50) else { return false };
        assert!(frame.rgba.is_empty(), "the frame went through RAM");
        let texture = glow::NativeTexture(frame.texture.expect("shared texture"));
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.get_tex_image(
                glow::TEXTURE_2D,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        // Top-down: the first row is the top of the page.
        pixels[..3] == [255, 0, 0] && pixels[99 * 200 * 4..][..3] == [0, 0, 255]
    });

    engine.set_visible_views(&[]);
    assert!(engine.frame_buffer(50).is_none());
    let (width, height, rgba) = engine.cached_hidden_preview(50).expect("preview of a hidden tab");
    assert_eq!((width, height), (160, 80));
    assert_eq!(rgba[..3], [255, 0, 0]);
    assert_eq!(rgba[rgba.len() - 4..][..3], [0, 0, 255]);

    engine.set_visible_views(&[50]);
    spin_until(engine, |engine| engine.frame_buffer(50).is_some());
    let texture = glow::NativeTexture(engine.frame_buffer(50).unwrap().texture.unwrap());
    engine.destroy_view(50);
    // The stand-in window does not keep its DC, so it cannot be restored like a real one.
    window.make_current().unwrap();
    crate::capture_host_gl_context();
    assert!(unsafe { gl.is_texture(texture) }, "the window may still draw it in this frame");
    engine.tick();
    window.make_current().unwrap();
    assert!(!unsafe { gl.is_texture(texture) }, "the closed tab's texture leaked");
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
    drop(window);
    crate::capture_host_gl_context();
}
