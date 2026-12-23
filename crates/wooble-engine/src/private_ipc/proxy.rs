//! Parent-process side: spawns the worker and mirrors its state.

use super::*;

impl PrivateWorkerProxy {
    pub(crate) fn new(repaint_waker: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>) -> Self {
        Self {
            process: None,
            slots: HashMap::new(),
            frames: HashMap::new(),
            scroll_positions: HashMap::new(),
            ime_areas: HashMap::new(),
            context_menu: None,
            dialog: None,
            select: None,
            file_picker: None,
            events: Vec::new(),
            find_waiters: HashMap::new(),
            script_waiters: HashMap::new(),
            next_find_id: 1,
            pending_activity: false,
            dark_mode: true,
            screen: None,
            visible_ids: Vec::new(),
            script_context: None,
            repaint_waker,
        }
    }

    fn resolve_worker_exe() -> Option<PathBuf> {
        if let Some(override_exe) = std::env::var_os("WOOBLE_PRIVATE_WORKER_EXE") {
            let path = PathBuf::from(override_exe);
            if path.is_file() {
                return Some(path);
            }
        }
        let exe = std::env::current_exe().ok()?;
        let stem = exe.file_stem()?.to_string_lossy().to_ascii_lowercase();
        if stem == "wooble" {
            return Some(exe);
        }
        // When running under `cargo test`, look for a sibling `wooble.exe` in target/{debug,release}.
        let mut dir = exe.parent();
        while let Some(parent) = dir {
            let candidate = parent.join(if cfg!(windows) { "wooble.exe" } else { "wooble" });
            if candidate.is_file() {
                return Some(candidate);
            }
            dir = parent.parent();
        }
        None
    }

    pub(crate) fn ensure_started(&mut self) -> bool {
        if self.process.is_some() {
            return true;
        }
        let Some(exe) = Self::resolve_worker_exe() else {
            return false;
        };
        let mut cmd = Command::new(&exe);
        cmd.arg("--private-engine")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let Ok(mut child) = cmd.spawn() else {
            return false;
        };
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return false;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return false;
        };

        let (tx, rx) = mpsc::channel();
        let waker = self.repaint_waker.clone();
        let notify_ui = move || {
            if let Ok(guard) = waker.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb();
            }
        };
        let reader = thread::Builder::new()
            .name("wooble-private-ipc".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                #[cfg(windows)]
                let mut shm_readers: HashMap<u64, win_shm::ShmReadSlot> = HashMap::new();
                loop {
                    match read_packet(&mut reader) {
                        Ok((FRAME_KIND_MSG, payload)) => {
                            if let Ok(msg) = serde_json::from_slice::<WorkerMessage>(&payload) {
                                #[cfg(windows)]
                                match msg {
                                    WorkerMessage::FrameShm {
                                        tab_id,
                                        width,
                                        height,
                                        generation,
                                        name,
                                        mapping_bytes,
                                        data_len,
                                        seq,
                                    } => {
                                        let needs_open = shm_readers
                                            .get(&tab_id)
                                            .is_none_or(|existing| existing.name != name);
                                        if needs_open {
                                            shm_readers.remove(&tab_id);
                                            if let Some(opened) =
                                                win_shm::ShmReadSlot::open(&name, mapping_bytes)
                                            {
                                                shm_readers.insert(tab_id, opened);
                                            }
                                        }
                                        if let Some(rgba) = shm_readers
                                            .get(&tab_id)
                                            .and_then(|s| s.read_frame(seq, data_len))
                                        {
                                            let frame = FrameBuffer {
                                                width,
                                                height,
                                                rgba,
                                                generation,
                                                texture: None,
                                            };
                                            if tx.send(IncomingPacket::Frame { tab_id, frame }).is_err() {
                                                break;
                                            }
                                            notify_ui();
                                        }
                                        continue;
                                    }
                                    WorkerMessage::ReleaseShm { keep } => {
                                        shm_readers.retain(|tab_id, _| keep.contains(tab_id));
                                        continue;
                                    }
                                    other => {
                                        if tx.send(IncomingPacket::Message(other)).is_err() {
                                            break;
                                        }
                                        notify_ui();
                                        continue;
                                    }
                                }
                                #[cfg(not(windows))]
                                {
                                    if tx.send(IncomingPacket::Message(msg)).is_err() {
                                        break;
                                    }
                                    notify_ui();
                                }
                            }
                        }
                        Ok((FRAME_KIND_RGBA, mut payload)) => {
                            if payload.len() >= 24 {
                                let tab_id = u64::from_le_bytes(payload[0..8].try_into().unwrap());
                                let width = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                                let height =
                                    u32::from_le_bytes(payload[12..16].try_into().unwrap());
                                let generation =
                                    u64::from_le_bytes(payload[16..24].try_into().unwrap());
                                payload.drain(..24);
                                let frame = FrameBuffer {
                                    width,
                                    height,
                                    rgba: payload,
                                    generation,
                                    texture: None,
                                };
                                if tx.send(IncomingPacket::Frame { tab_id, frame }).is_err() {
                                    break;
                                }
                                notify_ui();
                            }
                        }
                        _ => {
                            let _ = tx.send(IncomingPacket::Closed);
                            break;
                        }
                    }
                }
            })
            .expect("spawn private IPC reader");

        // Verify worker handshake quickly so a broken binary falls back gracefully.
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(IncomingPacket::Message(WorkerMessage::Ready)) => {}
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }

        self.process = Some(WorkerProcess {
            child,
            stdin: BufWriter::new(stdin),
            rx,
            _reader: reader,
        });

        self.send(WorkerCommand::SetDarkMode {
            dark: self.dark_mode,
        });
        if let Some((size, window)) = self.screen {
            self.send(WorkerCommand::SetScreen { size, window });
        }
        if let Some((source, config_path)) = self.script_context.clone() {
            self.send(WorkerCommand::SetScriptContext {
                source,
                config_path,
            });
        }
        if !self.visible_ids.is_empty() {
            let ids = self.visible_ids.clone();
            self.send(WorkerCommand::SetVisibleViews { visible_ids: ids });
        }
        true
    }

    fn send(&mut self, cmd: WorkerCommand) {
        let Some(proc) = &mut self.process else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&cmd) else {
            return;
        };
        if write_packet(&mut proc.stdin, FRAME_KIND_CMD, &bytes).is_err() {
            self.worker_lost();
        }
    }

    /// The worker died: tell its tabs, which come back on reload or when activated again.
    fn worker_lost(&mut self) {
        let lost = self.slots.values().filter(|info| !is_internal_url(&info.url));
        self.events.extend(lost.map(|info| EngineEvent::Crashed {
            tab_id: info.tab_id,
            reason: tr("приватный процесс остановился, обновите вкладку", "the private process stopped, reload the tab").into(),
        }));
        self.shutdown();
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(mut proc) = self.process.take() {
            if let Ok(bytes) = serde_json::to_vec(&WorkerCommand::Shutdown) {
                let _ = write_packet(&mut proc.stdin, FRAME_KIND_CMD, &bytes);
            }
            drop(proc.stdin);
            let deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = proc.child.try_wait() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
        self.slots.clear();
        self.frames.clear();
        self.scroll_positions.clear();
        self.ime_areas.clear();
        self.context_menu = None;
        self.dialog = None;
        self.select = None;
        self.file_picker = None;
        self.find_waiters.clear();
        self.script_waiters.clear();
        self.pending_activity = false;
    }

    pub(crate) fn set_script_context(&mut self, source: &str, config_path: Option<&Path>) {
        let path = config_path.map(Path::to_path_buf);
        self.script_context = Some((source.to_string(), path.clone()));
        if self.process.is_some() {
            self.send(WorkerCommand::SetScriptContext {
                source: source.to_string(),
                config_path: path,
            });
        }
    }

    pub(crate) fn has_tab(&self, tab_id: u64) -> bool {
        self.slots.contains_key(&tab_id)
    }

    pub(crate) fn worker_pid(&self) -> Option<u32> {
        self.process.as_ref().map(|p| p.child.id())
    }

    pub(crate) fn pause_media(&mut self, tab_id: u64) {
        if self.process.is_some() {
            self.send(WorkerCommand::PauseMedia { tab_id });
        }
    }

    pub(crate) fn toggle_reader_mode(&mut self, tab_id: u64, dark_mode: bool) {
        if self.process.is_some() {
            self.send(WorkerCommand::ToggleReaderMode { tab_id, dark_mode });
        }
    }

    pub(crate) fn exit_fullscreen(&mut self, tab_id: u64) {
        if self.process.is_some() {
            self.send(WorkerCommand::ExitFullscreen { tab_id });
        }
    }

    pub(crate) fn active_view_count(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn view_info(&self, tab_id: u64) -> Option<&SurfaceInfo> {
        self.slots.get(&tab_id)
    }

    pub(crate) fn frame_buffer(&self, tab_id: u64) -> Option<&FrameBuffer> {
        self.frames.get(&tab_id)
    }

    pub(crate) fn cached_scroll_y(&self, tab_id: u64) -> f32 {
        self.scroll_positions.get(&tab_id).copied().unwrap_or(0.0)
    }

    pub(crate) fn ime_area(&self, tab_id: u64) -> Option<ImeArea> {
        self.ime_areas.get(&tab_id).copied()
    }

    pub(crate) fn context_menu(&self) -> Option<PageContextMenu> {
        self.context_menu.clone()
    }

    pub(crate) fn page_dialog(&self) -> Option<PageDialog> {
        self.dialog.clone()
    }

    pub(crate) fn page_select(&self) -> Option<PageSelect> {
        self.select.clone()
    }

    pub(crate) fn page_file_picker(&self) -> Option<PageFilePicker> {
        self.file_picker.clone()
    }

    pub(crate) fn has_pending_activity(&self) -> bool {
        !self.events.is_empty() || (self.process.is_some() && self.pending_activity)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_view(
        &mut self,
        tab_id: u64,
        url: &str,
        width: u32,
        height: u32,
        js_enabled: bool,
        user_agent: Option<String>,
        renderer: RendererMode,
        early_content: &[PageInjection],
    ) {
        let w = width.max(64);
        let h = height.max(64);
        // Without a worker the tab stays empty: the normal engine must never load a private page.
        let failed = !is_internal_url(url) && !self.ensure_started();
        if failed {
            self.report_start_failure(tab_id);
        }
        self.slots.insert(
            tab_id,
            SurfaceInfo {
                tab_id,
                url: url.to_string(),
                width: w,
                height: h,
                js_enabled,
                loaded: failed || is_internal_url(url),
                renderer,
                private: true,
            },
        );
        self.frames.remove(&tab_id);
        if self.process.is_some() {
            self.send(WorkerCommand::CreateView {
                tab_id,
                url: url.to_string(),
                width: w,
                height: h,
                js_enabled,
                user_agent,
                renderer: renderer.into(),
                early_content: early_content.iter().map(WireInjection::from).collect(),
            });
        }
    }

    fn report_start_failure(&mut self, tab_id: u64) {
        self.events.push(EngineEvent::Crashed {
            tab_id,
            reason: "The private browsing process could not start".into(),
        });
    }

    pub(crate) fn accept_new_view(&mut self, opener_id: u64, tab_id: u64) -> bool {
        let Some(opener) = self.slots.get(&opener_id).cloned() else {
            return false;
        };
        if self.process.is_none() {
            return false;
        }
        self.slots.insert(
            tab_id,
            SurfaceInfo {
                tab_id,
                url: "about:blank".into(),
                width: opener.width,
                height: opener.height,
                js_enabled: opener.js_enabled,
                loaded: false,
                renderer: opener.renderer,
                private: true,
            },
        );
        self.send(WorkerCommand::AcceptNewView { opener_id, tab_id });
        true
    }

    pub(crate) fn destroy_view(&mut self, tab_id: u64) {
        self.slots.remove(&tab_id);
        self.frames.remove(&tab_id);
        self.scroll_positions.remove(&tab_id);
        self.ime_areas.remove(&tab_id);
        if self.process.is_some() {
            self.send(WorkerCommand::DestroyView { tab_id });
        }
    }

    pub(crate) fn navigate(
        &mut self,
        tab_id: u64,
        url: &str,
        user_agent: Option<String>,
        renderer: RendererMode,
        early_content: &[PageInjection],
    ) {
        let Some(info) = self.slots.get_mut(&tab_id) else {
            return;
        };
        info.url = url.to_string();
        info.loaded = is_internal_url(url);
        info.renderer = renderer;
        if is_internal_url(url) {
            self.frames.remove(&tab_id);
            if self.process.is_some() {
                self.send(WorkerCommand::DestroyView { tab_id });
            }
            return;
        }
        let (w, h, js_enabled) = (info.width, info.height, info.js_enabled);
        let was_stopped = self.process.is_none();
        if !self.ensure_started() {
            self.report_start_failure(tab_id);
            return;
        }
        if was_stopped {
            self.send(WorkerCommand::CreateView {
                tab_id,
                url: url.to_string(),
                width: w,
                height: h,
                js_enabled,
                user_agent,
                renderer: renderer.into(),
                early_content: early_content.iter().map(WireInjection::from).collect(),
            });
        } else {
            self.send(WorkerCommand::Navigate {
                tab_id,
                url: url.to_string(),
                user_agent,
                renderer: renderer.into(),
                early_content: early_content.iter().map(WireInjection::from).collect(),
            });
        }
    }

    pub(crate) fn reload(
        &mut self,
        tab_id: u64,
        user_agent: Option<String>,
        renderer: RendererMode,
        early_content: &[PageInjection],
    ) {
        self.send(WorkerCommand::Reload {
            tab_id,
            user_agent,
            renderer: renderer.into(),
            early_content: early_content.iter().map(WireInjection::from).collect(),
        });
    }

    pub(crate) fn open_as_page(&mut self, tab_id: u64, url: &str) {
        self.send(WorkerCommand::OpenAsPage { tab_id, url: url.to_string() });
    }

    pub(crate) fn go_back(&mut self, tab_id: u64) {
        self.send(WorkerCommand::GoBack { tab_id });
    }

    pub(crate) fn go_forward(&mut self, tab_id: u64) {
        self.send(WorkerCommand::GoForward { tab_id });
    }

    pub(crate) fn set_page_zoom(&mut self, tab_id: u64, zoom: f32) {
        self.send(WorkerCommand::SetPageZoom { tab_id, zoom });
    }

    pub(crate) fn inject_page_content(&mut self, tab_id: u64, url: &str, content: &[PageInjection]) {
        self.send(WorkerCommand::InjectPageContent {
            tab_id,
            url: url.into(),
            content: content.iter().map(WireInjection::from).collect(),
        });
    }

    pub(crate) fn resize(&mut self, tab_id: u64, width: u32, height: u32) {
        if let Some(info) = self.slots.get_mut(&tab_id) {
            info.width = width.max(64);
            info.height = height.max(64);
        }
        self.send(WorkerCommand::Resize {
            tab_id,
            width,
            height,
        });
    }

    pub(crate) fn set_scale_factor(&mut self, tab_id: u64, scale: f32) {
        self.send(WorkerCommand::SetScaleFactor { tab_id, scale });
    }

    pub(crate) fn set_focused(&mut self, tab_id: u64, focused: bool) {
        self.send(WorkerCommand::SetFocused { tab_id, focused });
    }

    pub(crate) fn set_screen(&mut self, size: [i32; 2], window: [i32; 4]) {
        if self.screen.replace((size, window)) != Some((size, window)) && self.process.is_some() {
            self.send(WorkerCommand::SetScreen { size, window });
        }
    }

    pub(crate) fn set_dark_mode(&mut self, dark: bool) {
        self.dark_mode = dark;
        if self.process.is_some() {
            self.send(WorkerCommand::SetDarkMode { dark });
        }
    }

    pub(crate) fn set_js_enabled(&mut self, tab_id: u64, enabled: bool) {
        if let Some(info) = self.slots.get_mut(&tab_id) {
            info.js_enabled = enabled;
        }
        self.send(WorkerCommand::SetJsEnabled { tab_id, enabled });
    }

    pub(crate) fn set_visible_views(&mut self, visible_ids: &[u64]) {
        let filtered: Vec<u64> = visible_ids
            .iter()
            .copied()
            .filter(|id| self.slots.contains_key(id))
            .collect();
        if self.visible_ids == filtered {
            return;
        }
        // Evict large uncompressed RGBA frame buffers for hidden private tabs immediately.
        self.frames.retain(|id, _| filtered.contains(id));
        self.visible_ids = filtered.clone();
        if self.process.is_some() {
            self.send(WorkerCommand::SetVisibleViews {
                visible_ids: filtered,
            });
        }
    }

    pub(crate) fn send_input(&mut self, tab_id: u64, input: EngineInput) {
        self.send(WorkerCommand::SendInput {
            tab_id,
            input: input.into(),
        });
    }

    pub(crate) fn find_in_page(
        &mut self,
        tab_id: u64,
        query: &str,
        direction: FindDirection,
    ) -> Option<Receiver<PageFindResult>> {
        if self.process.is_none() || !self.slots.contains_key(&tab_id) {
            return None;
        }
        let request_id = self.next_find_id;
        self.next_find_id += 1;
        let (tx, rx) = mpsc::channel();
        self.find_waiters.insert(request_id, tx);
        let dir = match direction {
            FindDirection::First => WireFindDirection::First,
            FindDirection::Next => WireFindDirection::Next,
            FindDirection::Previous => WireFindDirection::Previous,
        };
        self.send(WorkerCommand::FindInPage {
            request_id,
            tab_id,
            query: query.to_string(),
            direction: dir,
        });
        Some(rx)
    }

    pub(crate) fn run_page_script(&mut self, tab_id: u64, source: String) -> Option<Receiver<String>> {
        if self.process.is_none() || !self.slots.contains_key(&tab_id) {
            return None;
        }
        let request_id = self.next_find_id;
        self.next_find_id += 1;
        let (tx, rx) = mpsc::channel();
        self.script_waiters.insert(request_id, tx);
        self.send(WorkerCommand::RunPageScript { request_id, tab_id, source });
        Some(rx)
    }

    pub(crate) fn clear_http_cache(&mut self) {
        if self.process.is_some() {
            self.send(WorkerCommand::ClearHttpCache);
        }
    }

    pub(crate) fn trigger_memory_pressure(&mut self) {
        if self.process.is_some() {
            self.send(WorkerCommand::TriggerMemoryPressure);
        }
    }

    pub(crate) fn restore_scroll_after_load(&mut self, tab_id: u64, y: f32) {
        if self.process.is_some() {
            self.send(WorkerCommand::RestoreScroll { tab_id, y });
        }
    }

    pub(crate) fn dismiss_context_menu(&mut self) {
        self.context_menu = None;
        if self.process.is_some() {
            self.send(WorkerCommand::DismissContextMenu);
        }
    }

    pub(crate) fn respond_to_page_dialog(&mut self, id: u64, response: PageDialogResponse) {
        if self.dialog.as_ref().is_some_and(|d| d.id == id) {
            self.dialog = None;
        }
        let (accept, value) = match response {
            PageDialogResponse::Accept(v) => (true, v),
            PageDialogResponse::Cancel => (false, String::new()),
        };
        self.send(WorkerCommand::RespondDialog { id, accept, value });
    }

    pub(crate) fn respond_to_page_select(&mut self, id: u64, selection: Option<Vec<usize>>) {
        if self.select.as_ref().is_some_and(|s| s.id == id) {
            self.select = None;
        }
        self.send(WorkerCommand::RespondSelect { id, selection });
    }

    pub(crate) fn respond_to_file_picker(&mut self, id: u64, paths: Option<Vec<PathBuf>>) {
        if self.file_picker.as_ref().is_some_and(|f| f.id == id) {
            self.file_picker = None;
        }
        self.send(WorkerCommand::RespondFilePicker { id, paths });
    }

    pub(crate) fn poll(&mut self) {
        let mut closed = false;
        let mut incoming = Vec::new();
        if let Some(proc) = &self.process {
            loop {
                match proc.rx.try_recv() {
                    Ok(pkt) => incoming.push(pkt),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
        }
        for pkt in incoming {
            match pkt {
                IncomingPacket::Frame { tab_id, frame } => {
                    if self.slots.contains_key(&tab_id) {
                        self.frames.insert(tab_id, frame);
                    }
                }
                IncomingPacket::Message(WorkerMessage::Events(wire_events)) => {
                    for wire in wire_events {
                        let ev: EngineEvent = wire.into();
                        match &ev {
                            EngineEvent::UrlChanged { tab_id, url, .. } => {
                                if let Some(info) = self.slots.get_mut(tab_id) {
                                    info.url.clone_from(url);
                                }
                            }
                            EngineEvent::LoadStatusChanged { tab_id, loading } => {
                                if let Some(info) = self.slots.get_mut(tab_id) {
                                    info.loaded = !loading;
                                }
                            }
                            _ => {}
                        }
                        self.events.push(ev);
                    }
                }
                IncomingPacket::Message(WorkerMessage::FindResult {
                    request_id,
                    current,
                    total,
                }) => {
                    if let Some(sender) = self.find_waiters.remove(&request_id) {
                        let _ = sender.send(PageFindResult { current, total });
                    }
                }
                IncomingPacket::Message(WorkerMessage::ScriptResult { request_id, text }) => {
                    if let Some((sender, text)) = self.script_waiters.remove(&request_id).zip(text) {
                        let _ = sender.send(text);
                    }
                }
                IncomingPacket::Message(WorkerMessage::ViewState {
                    pending_activity,
                    scroll_positions,
                    ime_areas,
                    context_menu,
                    dialog,
                    select,
                    file_picker,
                }) => {
                    self.pending_activity = pending_activity;
                    self.scroll_positions.clear();
                    for (tid, y) in scroll_positions {
                        self.scroll_positions.insert(tid, y);
                    }
                    self.ime_areas.clear();
                    for (tid, area) in ime_areas {
                        self.ime_areas.insert(
                            tid,
                            ImeArea {
                                x: area.x,
                                y: area.y,
                                width: area.width,
                                height: area.height,
                                password: area.password,
                            },
                        );
                    }
                    self.context_menu = context_menu.map(|m| PageContextMenu {
                        tab_id: m.tab_id,
                        x: m.x,
                        y: m.y,
                        link_url: m.link_url,
                    });
                    self.dialog = dialog.map(|d| PageDialog {
                        id: d.id,
                        tab_id: d.tab_id,
                        message: d.message,
                        kind: match d.kind {
                            WireDialogKind::Alert => PageDialogKind::Alert,
                            WireDialogKind::Confirm => PageDialogKind::Confirm,
                            WireDialogKind::Prompt { default } => {
                                PageDialogKind::Prompt { default }
                            }
                        },
                    });
                    self.select = select.map(|s| PageSelect {
                        id: s.id,
                        tab_id: s.tab_id,
                        x: s.x,
                        y: s.y,
                        width: s.width,
                        height: s.height,
                        items: s
                            .items
                            .into_iter()
                            .map(|item| match item {
                                WireSelectItem::Option(o) => PageSelectItem::Option(PageSelectOption {
                                    id: o.id,
                                    label: o.label,
                                    disabled: o.disabled,
                                }),
                                WireSelectItem::Group { label, options } => PageSelectItem::Group {
                                    label,
                                    options: options
                                        .into_iter()
                                        .map(|o| PageSelectOption {
                                            id: o.id,
                                            label: o.label,
                                            disabled: o.disabled,
                                        })
                                        .collect(),
                                },
                            })
                            .collect(),
                        selected: s.selected,
                        multiple: s.multiple,
                    });
                    self.file_picker = file_picker.map(|f| PageFilePicker {
                        id: f.id,
                        tab_id: f.tab_id,
                        extensions: f.extensions,
                        current_paths: f.current_paths,
                        multiple: f.multiple,
                        directory: f.directory,
                    });
                }
                IncomingPacket::Message(WorkerMessage::Ready) => {}
                #[cfg(windows)]
                IncomingPacket::Message(WorkerMessage::FrameShm { .. } | WorkerMessage::ReleaseShm { .. }) => {}
                IncomingPacket::Closed => closed = true,
            }
        }
        if closed {
            self.worker_lost();
        }
    }

    pub(crate) fn drain_events(&mut self) -> Vec<EngineEvent> {
        std::mem::take(&mut self.events)
    }
}

impl Drop for PrivateWorkerProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}
