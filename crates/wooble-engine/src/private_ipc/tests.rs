use super::win_shm::{
    CreateShmError, HEADER_BYTES, MAX_SHM_NAME_BYTES, SHM_NAME_PREFIX, ShmReadSlot, ShmWriteSlot,
    ShmWriterPool, is_valid_shm_name,
};
use super::worker::run_private_worker_loop_io;
use super::*;
use crate::StubEngine;

#[derive(Clone, Default)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decode_all_commands(buf: &SharedBuffer) -> Vec<WorkerCommand> {
    let bytes = buf.0.lock().unwrap().clone();
    let mut cursor = io::Cursor::new(bytes);
    let mut out = Vec::new();
    while let Ok((kind, payload)) = read_packet(&mut cursor) {
        assert_eq!(kind, FRAME_KIND_CMD);
        let cmd: WorkerCommand = serde_json::from_slice(&payload).expect("valid WorkerCommand");
        out.push(cmd);
    }
    out
}

#[test]
fn windows_shm_frame_roundtrip_resize_and_seqlock() {
    let mut pool = ShmWriterPool::new();
    let frame1: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    let (name1, cap1, seq1) = pool.write(1, &frame1).expect("write frame 1");
    assert!(is_valid_shm_name(&name1));
    // Format: Local\WooblePrivShm-{pid}-{epoch}-{32-hex-chars}
    let suffix = name1.strip_prefix(SHM_NAME_PREFIX).unwrap();
    let parts: Vec<&str> = suffix.split('-').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[2].len(), 32);
    assert!(parts[2].bytes().all(|b| b.is_ascii_hexdigit()));

    let reader1 = ShmReadSlot::open(&name1, cap1).expect("open shm of tab 1");
    // A frame of another tab does not touch it and gets a distinct randomized name.
    let (name2, ..) = pool.write(2, &frame1).expect("write frame of tab 2");
    assert_ne!(name1, name2);
    assert_eq!(reader1.read_frame(seq1, frame1.len()), Some(frame1.clone()));

    // Non-multiple-of-4 frame length roundtrips cleanly via atomic tail handling.
    let odd_frame = vec![1u8, 2, 3, 4, 5, 6, 7];
    let (same_name, _, seq_odd) = pool.write(1, &odd_frame).expect("write odd-sized frame");
    assert_eq!(same_name, name1);
    assert_eq!(reader1.read_frame(seq1, frame1.len()), None);
    assert_eq!(
        reader1.read_frame(seq_odd, odd_frame.len()),
        Some(odd_frame)
    );

    // A larger frame gets a fresh mapping.
    let big_frame = vec![0xABu8; 512 * 1024];
    let (name_big, cap_big, seq_big) = pool.write(1, &big_frame).expect("write resized frame");
    assert_ne!(name_big, name1);
    let reader_big = ShmReadSlot::open(&name_big, cap_big).expect("open resized shm");
    assert_eq!(
        reader_big.read_frame(seq_big, big_frame.len()),
        Some(big_frame)
    );

    assert!(pool.keep_only(&[1]));
    assert!(!pool.keep_only(&[1]));
    assert!(ShmReadSlot::open(&name2, cap1).is_none());
}

#[test]
fn windows_shm_rejects_zero_seq_and_out_of_bounds_writes() {
    let name = format!(
        "{SHM_NAME_PREFIX}{}-zeroseq-0123456789abcdef0123456789abcdef",
        std::process::id()
    );
    let mut writer = ShmWriteSlot::create_exclusive(name.clone(), 4096).expect("create slot");
    let reader = ShmReadSlot::open(&name, 4096).expect("open slot");

    // Freshly zero-initialized header has seq == 0, which must never be accepted.
    assert_eq!(reader.read_frame(0, 16), None);
    assert!(!writer.write_frame(0, &[1, 2, 3, 4]));

    // Runtime bounds check rejects oversized frames without panicking or corrupting memory.
    let too_large = vec![0xFFu8; 4096 - HEADER_BYTES + 1];
    assert!(!writer.write_frame(1, &too_large));
    assert_eq!(reader.read_frame(1, 16), None);

    // Valid write still succeeds.
    assert!(writer.write_frame(1, &[10, 20, 30, 40]));
    assert_eq!(reader.read_frame(1, 4), Some(vec![10, 20, 30, 40]));
}

#[test]
fn windows_shm_rejects_already_exists_collision() {
    let name = format!(
        "{SHM_NAME_PREFIX}{}-collide-fedcba9876543210fedcba9876543210",
        std::process::id()
    );
    let _first = ShmWriteSlot::create_exclusive(name.clone(), 4096).expect("first create");
    let second = ShmWriteSlot::create_exclusive(name, 4096);
    assert!(matches!(second, Err(CreateShmError::AlreadyExists)));
}

#[test]
fn windows_shm_name_prefix_validation() {
    assert!(is_valid_shm_name(
        "Local\\WooblePrivShm-1234-1-0123456789abcdef0123456789abcdef"
    ));
    assert!(!is_valid_shm_name("Local\\WooblePrivShm-"));
    assert!(!is_valid_shm_name("Global\\WooblePrivShm-1234-1"));
    assert!(!is_valid_shm_name("Local\\OtherApp-1234"));
    assert!(!is_valid_shm_name("Local\\WooblePrivShm-1234\0evil"));
    assert!(!is_valid_shm_name("Local\\WooblePrivShm-1234\\..\\other"));
    let too_long = format!("{SHM_NAME_PREFIX}{}", "a".repeat(MAX_SHM_NAME_BYTES));
    assert!(!is_valid_shm_name(&too_long));
    assert!(ShmReadSlot::open("Local\\ArbitrarySection", 4096).is_none());
}

#[test]
fn private_control_id_partitioning_prevents_collision_and_ignores_untagged_responses() {
    assert_eq!(tag_private_control_id(0), PRIVATE_CONTROL_ID_BIT);
    assert_ne!(tag_private_control_id(0), 0);
    assert!(is_private_control_id(tag_private_control_id(0)));
    assert!(!is_private_control_id(0));
    assert_eq!(untag_private_control_id(0), None);
    assert_eq!(untag_private_control_id(tag_private_control_id(42)), Some(42));

    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    let out = SharedBuffer::default();
    let (tx, rx) = mpsc::channel();
    proxy.attach_mock_worker(Box::new(out.clone()), rx, Arc::default());

    tx.send(IncomingPacket::Message(WorkerMessage::ViewState {
        pending_activity: false,
        scroll_positions: Vec::new(),
        ime_areas: Vec::new(),
        context_menu: None,
        dialog: Some(WireDialog {
            id: 0,
            tab_id: 7,
            message: "private alert".into(),
            kind: WireDialogKind::Alert,
        }),
        select: Some(WireSelect {
            id: 0,
            tab_id: 7,
            x: 1,
            y: 2,
            width: 100,
            height: 20,
            items: Vec::new(),
            selected: Vec::new(),
            multiple: false,
        }),
        file_picker: Some(WireFilePicker {
            id: 0,
            tab_id: 7,
            extensions: Vec::new(),
            current_paths: Vec::new(),
            multiple: false,
            directory: false,
        }),
    }))
    .unwrap();
    proxy.poll();

    let tagged_dialog = proxy.page_dialog().expect("private dialog");
    let tagged_select = proxy.page_select().expect("private select");
    let tagged_picker = proxy.page_file_picker().expect("private picker");
    assert_eq!(tagged_dialog.id, PRIVATE_CONTROL_ID_BIT);
    assert_eq!(tagged_select.id, PRIVATE_CONTROL_ID_BIT);
    assert_eq!(tagged_picker.id, PRIVATE_CONTROL_ID_BIT);

    // Untagged parent ID `0` must be ignored completely and never forwarded to the private worker.
    proxy.respond_to_page_dialog(0, PageDialogResponse::Accept("normal".into()));
    proxy.respond_to_page_select(0, Some(vec![1]));
    proxy.respond_to_file_picker(0, Some(vec![PathBuf::from("secret.txt")]));
    assert!(decode_all_commands(&out).is_empty());
    assert!(proxy.page_dialog().is_some());
    assert!(proxy.page_select().is_some());
    assert!(proxy.page_file_picker().is_some());

    // Tagged private IDs are stripped back to worker-local `0` before sending.
    proxy.respond_to_page_dialog(tagged_dialog.id, PageDialogResponse::Accept("ok".into()));
    proxy.respond_to_page_select(tagged_select.id, Some(vec![2]));
    proxy.respond_to_file_picker(tagged_picker.id, Some(vec![PathBuf::from("chosen.txt")]));

    let cmds = decode_all_commands(&out);
    assert_eq!(cmds.len(), 3);
    assert!(matches!(
        &cmds[0],
        WorkerCommand::RespondDialog { id: 0, accept: true, value } if value == "ok"
    ));
    assert!(matches!(
        &cmds[1],
        WorkerCommand::RespondSelect { id: 0, selection: Some(sel) } if sel == &[2]
    ));
    assert!(matches!(
        &cmds[2],
        WorkerCommand::RespondFilePicker { id: 0, paths: Some(p) } if p == &[PathBuf::from("chosen.txt")]
    ));
}

#[test]
fn answered_control_ids_are_not_reopened_by_inflight_view_state() {
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    let out = SharedBuffer::default();
    let (tx, rx) = mpsc::channel();
    proxy.attach_mock_worker(Box::new(out), rx, Arc::default());

    let send_controls = |id: u64| {
        tx.send(IncomingPacket::Message(WorkerMessage::ViewState {
            pending_activity: false,
            scroll_positions: Vec::new(),
            ime_areas: Vec::new(),
            context_menu: None,
            dialog: Some(WireDialog {
                id,
                tab_id: 1,
                message: format!("dialog {id}"),
                kind: WireDialogKind::Alert,
            }),
            select: Some(WireSelect {
                id,
                tab_id: 1,
                x: 0,
                y: 0,
                width: 10,
                height: 10,
                items: Vec::new(),
                selected: Vec::new(),
                multiple: false,
            }),
            file_picker: Some(WireFilePicker {
                id,
                tab_id: 1,
                extensions: Vec::new(),
                current_paths: Vec::new(),
                multiple: false,
                directory: false,
            }),
        }))
        .unwrap();
    };

    send_controls(5);
    proxy.poll();
    let id5 = tag_private_control_id(5);
    proxy.respond_to_page_dialog(id5, PageDialogResponse::Cancel);
    proxy.respond_to_page_select(id5, None);
    proxy.respond_to_file_picker(id5, None);

    // Stale in-flight ViewState still carrying id 5 must not reopen any control.
    send_controls(5);
    proxy.poll();
    assert!(proxy.page_dialog().is_none());
    assert!(proxy.page_select().is_none());
    assert!(proxy.page_file_picker().is_none());

    // A subsequent new control with id 6 must open normally.
    send_controls(6);
    proxy.poll();
    assert_eq!(proxy.page_dialog().unwrap().id, tag_private_control_id(6));
    assert_eq!(proxy.page_select().unwrap().id, tag_private_control_id(6));
    assert_eq!(
        proxy.page_file_picker().unwrap().id,
        tag_private_control_id(6)
    );
}

#[test]
fn wire_enforces_max_frame_bytes_symmetrically() {
    let oversized = vec![0u8; MAX_FRAME_BYTES + 1];
    let mut sink = Vec::new();
    let write_err = write_packet(&mut sink, FRAME_KIND_MSG, &oversized).unwrap_err();
    assert_eq!(write_err.kind(), io::ErrorKind::InvalidData);
    assert!(sink.is_empty());

    let mut fake_header = Vec::new();
    fake_header.extend_from_slice(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
    fake_header.push(FRAME_KIND_MSG);
    let read_err = read_packet(&mut io::Cursor::new(fake_header)).unwrap_err();
    assert_eq!(read_err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn wire_sanitizes_non_finite_f32_values() {
    let mut cmds = [
        WorkerCommand::SetPageZoom {
            tab_id: 1,
            zoom: f32::NAN,
        },
        WorkerCommand::SetScaleFactor {
            tab_id: 1,
            scale: f32::INFINITY,
        },
        WorkerCommand::RestoreScroll {
            tab_id: 1,
            y: f32::NEG_INFINITY,
        },
        WorkerCommand::SendInput {
            tab_id: 1,
            input: EngineInput::Scroll {
                x: f32::NAN,
                y: f32::INFINITY,
                delta_x: f32::NEG_INFINITY,
                delta_y: 12.5,
            }
            .into(),
        },
    ];
    for cmd in &mut cmds {
        cmd.sanitize();
        let bytes = serde_json::to_vec(cmd).expect("serialize sanitized command");
        let parsed: WorkerCommand = serde_json::from_slice(&bytes).expect("roundtrip command");
        match parsed {
            WorkerCommand::SetPageZoom { zoom, .. } => assert_eq!(zoom, 1.0),
            WorkerCommand::SetScaleFactor { scale, .. } => assert_eq!(scale, 1.0),
            WorkerCommand::RestoreScroll { y, .. } => assert_eq!(y, 0.0),
            WorkerCommand::SendInput {
                input:
                    WireInput::Scroll {
                        x,
                        y,
                        delta_x,
                        delta_y,
                    },
                ..
            } => {
                assert_eq!((x, y, delta_x, delta_y), (0.0, 0.0, 0.0, 12.5));
            }
            _ => panic!("unexpected command variant"),
        }
    }

    let mut msg = WorkerMessage::ViewState {
        pending_activity: false,
        scroll_positions: vec![(1, f32::NAN), (2, f32::INFINITY), (3, 42.0)],
        ime_areas: Vec::new(),
        context_menu: None,
        dialog: None,
        select: None,
        file_picker: None,
    };
    msg.sanitize();
    let bytes = serde_json::to_vec(&msg).expect("serialize sanitized ViewState");
    let parsed: WorkerMessage = serde_json::from_slice(&bytes).expect("roundtrip ViewState");
    match parsed {
        WorkerMessage::ViewState {
            scroll_positions, ..
        } => assert_eq!(scroll_positions, vec![(1, 0.0), (2, 0.0), (3, 42.0)]),
        _ => panic!("unexpected message variant"),
    }
}

#[test]
fn frame_dimension_validation_rejects_zero_overflow_and_mismatched_lengths() {
    assert!(is_valid_frame_dimensions(1, 1, 4));
    assert!(is_valid_frame_dimensions(1920, 1080, 1920 * 1080 * 4));
    assert!(!is_valid_frame_dimensions(0, 10, 0));
    assert!(!is_valid_frame_dimensions(10, 0, 0));
    assert!(!is_valid_frame_dimensions(10, 10, 399));
    assert!(!is_valid_frame_dimensions(u32::MAX, u32::MAX, 4));
}

#[test]
fn worker_views_tracks_internal_url_roundtrip_and_multi_tab_worker_start() {
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    let out = SharedBuffer::default();
    let (_tx, rx) = mpsc::channel();
    proxy.attach_mock_worker(Box::new(out.clone()), rx, Arc::default());

    // Tab 1 opens a web page, then navigates to an internal page, then back to a web page.
    proxy.create_view(
        1,
        "https://example.com/",
        800,
        600,
        true,
        None,
        RendererMode::Software,
        &[],
    );
    proxy.navigate(1, "wooble://start", None, RendererMode::Software, &[]);
    proxy.navigate(1, "https://rust-lang.org/", None, RendererMode::Software, &[]);

    // Tab 2 starts at an internal page while the worker is already running, then navigates out.
    proxy.create_view(
        2,
        "wooble://start",
        800,
        600,
        true,
        None,
        RendererMode::Software,
        &[],
    );
    proxy.navigate(2, "https://example.org/", None, RendererMode::Software, &[]);
    proxy.navigate(2, "https://example.net/", None, RendererMode::Software, &[]);

    let cmds = decode_all_commands(&out);
    assert_eq!(cmds.len(), 5);
    assert!(matches!(
        &cmds[0],
        WorkerCommand::CreateView { tab_id: 1, url, .. } if url == "https://example.com/"
    ));
    assert!(matches!(&cmds[1], WorkerCommand::DestroyView { tab_id: 1 }));
    assert!(matches!(
        &cmds[2],
        WorkerCommand::CreateView { tab_id: 1, url, .. } if url == "https://rust-lang.org/"
    ));
    assert!(matches!(
        &cmds[3],
        WorkerCommand::CreateView { tab_id: 2, url, .. } if url == "https://example.org/"
    ));
    assert!(matches!(
        &cmds[4],
        WorkerCommand::Navigate { tab_id: 2, url, .. } if url == "https://example.net/"
    ));
}

#[test]
fn latest_frames_map_overwrites_stale_frames_and_filters_destroyed_views() {
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    let out = SharedBuffer::default();
    let (_tx, rx) = mpsc::channel();
    let latest_frames: Arc<Mutex<HashMap<u64, FrameBuffer>>> = Arc::default();
    proxy.attach_mock_worker(Box::new(out), rx, latest_frames.clone());

    proxy.create_view(
        1,
        "https://example.com/",
        64,
        64,
        true,
        None,
        RendererMode::Software,
        &[],
    );
    {
        let mut guard = latest_frames.lock().unwrap();
        guard.insert(
            1,
            FrameBuffer {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 4],
                texture: None,
                generation: 1,
            },
        );
        guard.insert(
            1,
            FrameBuffer {
                width: 1,
                height: 1,
                rgba: vec![9, 8, 7, 6],
                texture: None,
                generation: 2,
            },
        );
    }
    proxy.poll();
    let fb = proxy.frame_buffer(1).expect("latest frame present");
    assert_eq!(fb.generation, 2);
    assert_eq!(fb.rgba, vec![9, 8, 7, 6]);

    // After navigating to an internal URL, a late frame for tab 1 is ignored.
    proxy.navigate(1, "wooble://start", None, RendererMode::Software, &[]);
    latest_frames.lock().unwrap().insert(
        1,
        FrameBuffer {
            width: 1,
            height: 1,
            rgba: vec![5, 5, 5, 5],
            texture: None,
            generation: 3,
        },
    );
    proxy.poll();
    assert!(proxy.frame_buffer(1).is_none());
}

#[test]
fn proxy_forwards_ram_budget_and_clear_site_data() {
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    let out = SharedBuffer::default();
    let (_tx, rx) = mpsc::channel();
    proxy.attach_mock_worker(Box::new(out.clone()), rx, Arc::default());

    proxy.set_ram_budget_mib(Some(512));
    proxy.clear_site_data();

    let cmds = decode_all_commands(&out);
    assert_eq!(cmds.len(), 2);
    assert!(matches!(cmds[0], WorkerCommand::SetRamBudget { mib: Some(512) }));
    assert!(matches!(cmds[1], WorkerCommand::ClearSiteData));
}

struct RecordingStubEngine {
    inner: StubEngine,
    ram_budget_mib: Option<u64>,
    site_data_clears: usize,
    scroll_y: f32,
}

impl RecordingStubEngine {
    fn new() -> Self {
        Self {
            inner: StubEngine::new(),
            ram_budget_mib: None,
            site_data_clears: 0,
            scroll_y: f32::NAN,
        }
    }
}

impl WebEngineBackend for RecordingStubEngine {
    fn kind(&self) -> crate::BackendKind {
        self.inner.kind()
    }
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn create_view(&mut self, tab_id: u64, url: &str, width: u32, height: u32, js_enabled: bool) {
        self.inner.create_view(tab_id, url, width, height, js_enabled);
    }
    fn destroy_view(&mut self, tab_id: u64) {
        self.inner.destroy_view(tab_id);
    }
    fn navigate(&mut self, tab_id: u64, url: &str) {
        self.inner.navigate(tab_id, url);
    }
    fn resize(&mut self, tab_id: u64, width: u32, height: u32) {
        self.inner.resize(tab_id, width, height);
    }
    fn set_js_enabled(&mut self, tab_id: u64, enabled: bool) {
        self.inner.set_js_enabled(tab_id, enabled);
    }
    fn set_ram_budget_mib(&mut self, budget_mib: Option<u64>) {
        self.ram_budget_mib = budget_mib;
    }
    fn clear_site_data(&mut self) -> io::Result<()> {
        self.site_data_clears += 1;
        Ok(())
    }
    fn cached_scroll_y(&self, _tab_id: u64) -> f32 {
        self.scroll_y
    }
    fn active_view_count(&self) -> usize {
        self.inner.active_view_count()
    }
    fn view_info(&self, tab_id: u64) -> Option<&SurfaceInfo> {
        self.inner.view_info(tab_id)
    }
    fn tick(&mut self) {}
}

#[test]
fn worker_loop_handles_missing_find_ram_budget_clear_site_data_and_nan_scroll() {
    let mut input_bytes = Vec::new();
    let cmds = [
        WorkerCommand::CreateView {
            tab_id: 1,
            url: "https://example.com/".into(),
            width: 800,
            height: 600,
            js_enabled: true,
            user_agent: None,
            renderer: WireRendererMode::Software,
            early_content: Vec::new(),
        },
        WorkerCommand::SetRamBudget { mib: Some(768) },
        WorkerCommand::ClearSiteData,
        WorkerCommand::FindInPage {
            request_id: 99,
            tab_id: 1,
            query: "needle".into(),
            direction: WireFindDirection::First,
        },
    ];
    for cmd in &cmds {
        let payload = serde_json::to_vec(cmd).unwrap();
        write_packet(&mut input_bytes, FRAME_KIND_CMD, &payload).unwrap();
    }
    // Use an OS-free pipe via channel-backed reader so Shutdown arrives after one tick.
    struct ChannelReader {
        rx: Receiver<Vec<u8>>,
        cur: io::Cursor<Vec<u8>>,
    }
    impl Read for ChannelReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                let n = self.cur.read(buf)?;
                if n > 0 {
                    return Ok(n);
                }
                match self.rx.recv() {
                    Ok(chunk) => self.cur = io::Cursor::new(chunk),
                    Err(_) => return Ok(0),
                }
            }
        }
    }

    let (tx, rx) = mpsc::channel();
    tx.send(input_bytes).unwrap();
    let shutdown_tx = tx.clone();
    let shutdown_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(90));
        let mut buf = Vec::new();
        let payload = serde_json::to_vec(&WorkerCommand::Shutdown).unwrap();
        write_packet(&mut buf, FRAME_KIND_CMD, &payload).unwrap();
        let _ = shutdown_tx.send(buf);
    });
    drop(tx);

    let mut engine = RecordingStubEngine::new();
    let mut output_bytes = Vec::new();
    run_private_worker_loop_io(
        ChannelReader {
            rx,
            cur: io::Cursor::new(Vec::new()),
        },
        &mut output_bytes,
        &mut engine,
        |_, _, _| {},
    )
    .expect("worker loop completed");
    shutdown_handle.join().unwrap();

    assert_eq!(engine.ram_budget_mib, Some(768));
    assert_eq!(engine.site_data_clears, 1);

    let mut cursor = io::Cursor::new(output_bytes);
    let mut saw_ready = false;
    let mut saw_find_zero = false;
    let mut saw_sanitized_scroll = false;
    while let Ok((kind, payload)) = read_packet(&mut cursor) {
        assert_eq!(kind, FRAME_KIND_MSG);
        let msg: WorkerMessage = serde_json::from_slice(&payload).expect("valid WorkerMessage");
        match msg {
            WorkerMessage::Ready => saw_ready = true,
            WorkerMessage::FindResult {
                request_id: 99,
                current: 0,
                total: 0,
            } => saw_find_zero = true,
            WorkerMessage::ViewState {
                scroll_positions, ..
            } => {
                if scroll_positions == vec![(1, 0.0)] {
                    saw_sanitized_scroll = true;
                }
            }
            _ => {}
        }
    }
    assert!(saw_ready);
    assert!(saw_find_zero);
    assert!(saw_sanitized_scroll);
}

#[test]
fn private_tab_stays_empty_when_the_worker_cannot_start() {
    // An existing file that is not a program, injected directly without mutating process env.
    let invalid_exe = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    assert_eq!(
        PrivateWorkerProxy::resolve_worker_exe_with_override(Some(invalid_exe.clone())),
        Some(invalid_exe.clone())
    );
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    proxy.set_worker_exe_override(Some(invalid_exe));
    proxy.create_view(
        1,
        "https://example.com/",
        100,
        100,
        true,
        None,
        RendererMode::Software,
        &[],
    );

    // The proxy keeps owning the tab, so nothing hands it to the normal engine.
    assert!(proxy.has_tab(1));
    assert!(proxy.view_info(1).unwrap().loaded);
    assert!(matches!(
        proxy.drain_events()[..],
        [EngineEvent::Crashed { tab_id: 1, .. }]
    ));
}
