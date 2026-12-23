//! Child-process side: the `--private-engine` main loop.

use super::*;

/// Child-process event loop executed when Wooble is invoked with `--private-engine`.
pub fn run_private_worker_loop(
    engine: &mut dyn WebEngineBackend,
    mut on_script_context: impl FnMut(&str, Option<&Path>, &mut dyn WebEngineBackend),
) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());

    let ready_bytes = serde_json::to_vec(&WorkerMessage::Ready)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    write_packet(&mut writer, FRAME_KIND_MSG, &ready_bytes)?;

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    thread::Builder::new()
        .name("wooble-private-worker-stdin".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdin.lock());
            loop {
                match read_packet(&mut reader) {
                    Ok((FRAME_KIND_CMD, payload)) => {
                        if let Ok(cmd) = serde_json::from_slice::<WorkerCommand>(&payload) {
                            let is_shutdown = matches!(cmd, WorkerCommand::Shutdown);
                            if cmd_tx.send(cmd).is_err() || is_shutdown {
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }
        })?;

    let mut tracked_tabs: HashSet<u64> = HashSet::new();
    let mut last_frame_gen: HashMap<u64, u64> = HashMap::new();
    let mut pending_finds: Vec<(u64, Receiver<PageFindResult>)> = Vec::new();
    let mut pending_scripts: Vec<(u64, Receiver<String>)> = Vec::new();
    let mut rgba_packet_buf: Vec<u8> = Vec::new();
    #[cfg(windows)]
    let mut shm_pool = win_shm::ShmWriterPool::new();
    let mut last_state_check = Instant::now();
    let mut last_state = Vec::new();

    loop {
        let mut shutdown = false;
        // The worker has no UI waker to interrupt this wait, so loading tabs are polled.
        let loading = tracked_tabs
            .iter()
            .any(|&id| engine.view_info(id).is_some_and(|view| !view.loaded));
        let wait = if loading || engine.has_pending_activity() || !pending_finds.is_empty() || !pending_scripts.is_empty() {
            Duration::from_millis(8)
        } else {
            Duration::from_millis(25)
        };
        let first_cmd = match cmd_rx.recv_timeout(wait) {
            Ok(cmd) => Some(cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        for cmd in first_cmd.into_iter().chain(cmd_rx.try_iter()) {
            match cmd {
                WorkerCommand::SetScriptContext {
                    source,
                    config_path,
                } => on_script_context(&source, config_path.as_deref(), engine),
                WorkerCommand::CreateView {
                    tab_id,
                    url,
                    width,
                    height,
                    js_enabled,
                    user_agent,
                    renderer,
                    early_content,
                } => {
                    engine.set_tab_user_agent(tab_id, user_agent);
                    engine.set_tab_renderer(tab_id, renderer.into());
                    engine.set_early_page_content(
                        tab_id,
                        early_content.into_iter().map(PageInjection::from).collect(),
                    );
                    engine.create_view(tab_id, &url, width, height, js_enabled);
                    tracked_tabs.insert(tab_id);
                    last_frame_gen.remove(&tab_id);
                }
                WorkerCommand::AcceptNewView { opener_id, tab_id } => {
                    if engine.accept_new_view(opener_id, tab_id) {
                        tracked_tabs.insert(tab_id);
                        last_frame_gen.remove(&tab_id);
                    }
                }
                WorkerCommand::DestroyView { tab_id } => {
                    engine.destroy_view(tab_id);
                    tracked_tabs.remove(&tab_id);
                    last_frame_gen.remove(&tab_id);
                    #[cfg(windows)]
                    release_frames(&mut shm_pool, &mut writer, tracked_tabs.iter().copied().collect());
                }
                WorkerCommand::Navigate {
                    tab_id,
                    url,
                    user_agent,
                    renderer,
                    early_content,
                } => {
                    engine.set_tab_user_agent(tab_id, user_agent);
                    engine.set_tab_renderer(tab_id, renderer.into());
                    engine.set_early_page_content(
                        tab_id,
                        early_content.into_iter().map(PageInjection::from).collect(),
                    );
                    engine.navigate(tab_id, &url);
                    tracked_tabs.insert(tab_id);
                }
                WorkerCommand::Reload {
                    tab_id,
                    user_agent,
                    renderer,
                    early_content,
                } => {
                    engine.set_tab_user_agent(tab_id, user_agent);
                    engine.set_tab_renderer(tab_id, renderer.into());
                    engine.set_early_page_content(
                        tab_id,
                        early_content.into_iter().map(PageInjection::from).collect(),
                    );
                    engine.reload(tab_id);
                }
                WorkerCommand::OpenAsPage { tab_id, url } => engine.open_as_page(tab_id, &url),
                WorkerCommand::GoBack { tab_id } => engine.go_back(tab_id),
                WorkerCommand::GoForward { tab_id } => engine.go_forward(tab_id),
                WorkerCommand::SetPageZoom { tab_id, zoom } => engine.set_page_zoom(tab_id, zoom),
                WorkerCommand::InjectPageContent { tab_id, url, content } => {
                    engine.inject_page_content(tab_id, &url, content.into_iter().map(PageInjection::from).collect());
                }
                WorkerCommand::Resize {
                    tab_id,
                    width,
                    height,
                } => engine.resize(tab_id, width, height),
                WorkerCommand::SetScaleFactor { tab_id, scale } => {
                    engine.set_scale_factor(tab_id, scale)
                }
                WorkerCommand::SetFocused { tab_id, focused } => {
                    engine.set_focused(tab_id, focused)
                }
                WorkerCommand::SetDarkMode { dark } => engine.set_dark_mode(dark),
                WorkerCommand::SetScreen { size, window } => engine.set_screen(size, window),
                WorkerCommand::SetJsEnabled { tab_id, enabled } => {
                    engine.set_js_enabled(tab_id, enabled)
                }
                WorkerCommand::SetVisibleViews { visible_ids } => {
                    engine.set_visible_views(&visible_ids);
                    #[cfg(windows)]
                    release_frames(&mut shm_pool, &mut writer, visible_ids);
                }
                WorkerCommand::SendInput { tab_id, input } => {
                    engine.send_input(tab_id, input.into())
                }
                WorkerCommand::FindInPage {
                    request_id,
                    tab_id,
                    query,
                    direction,
                } => {
                    let dir = match direction {
                        WireFindDirection::First => FindDirection::First,
                        WireFindDirection::Next => FindDirection::Next,
                        WireFindDirection::Previous => FindDirection::Previous,
                    };
                    if let Some(rx) = engine.find_in_page(tab_id, &query, dir) {
                        pending_finds.push((request_id, rx));
                    }
                }
                WorkerCommand::RunPageScript { request_id, tab_id, source } => {
                    // A closed channel answers `None` below.
                    let result = engine.run_page_script(tab_id, source).unwrap_or_else(|| mpsc::channel().1);
                    pending_scripts.push((request_id, result));
                }
                WorkerCommand::ClearHttpCache => engine.clear_http_cache(),
                WorkerCommand::TriggerMemoryPressure => engine.trigger_memory_pressure(),
                WorkerCommand::PauseMedia { tab_id } => engine.pause_media(tab_id),
                WorkerCommand::ToggleReaderMode { tab_id, dark_mode } => {
                    engine.toggle_reader_mode(tab_id, dark_mode)
                }
                WorkerCommand::ExitFullscreen { tab_id } => engine.exit_fullscreen(tab_id),
                WorkerCommand::RestoreScroll { tab_id, y } => {
                    engine.restore_scroll_after_load(tab_id, y)
                }
                WorkerCommand::DismissContextMenu => engine.dismiss_context_menu(),
                WorkerCommand::RespondDialog { id, accept, value } => {
                    engine.respond_to_page_dialog(
                        id,
                        if accept {
                            PageDialogResponse::Accept(value)
                        } else {
                            PageDialogResponse::Cancel
                        },
                    );
                }
                WorkerCommand::RespondSelect { id, selection } => {
                    engine.respond_to_page_select(id, selection)
                }
                WorkerCommand::RespondFilePicker { id, paths } => {
                    engine.respond_to_file_picker(id, paths)
                }
                WorkerCommand::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }

        engine.tick();

        // shortcut: private tabs refuse permissions and HTTP sign-in, because the protocol has no
        // prompt for them and an unanswered request hangs the page. Add wire messages to support them.
        while let Some(request) = engine.page_permission() {
            engine.respond_to_permission(request.id, false);
        }
        while let Some(request) = engine.page_auth() {
            engine.respond_to_auth(request.id, None);
        }

        let events = engine.drain_events();
        let had_events = !events.is_empty();
        if had_events {
            let wire: Vec<WireEvent> = events.into_iter().map(WireEvent::from).collect();
            let payload = serde_json::to_vec(&WorkerMessage::Events(wire))
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            write_packet(&mut writer, FRAME_KIND_MSG, &payload)?;
        }

        let mut answers = Vec::new();
        pending_scripts.retain(|(request_id, result)| {
            let text = match result.try_recv() {
                Err(TryRecvError::Empty) => return true,
                answer => answer.ok(),
            };
            answers.push(WorkerMessage::ScriptResult { request_id: *request_id, text });
            false
        });
        for answer in answers {
            let payload = serde_json::to_vec(&answer).map_err(io::Error::other)?;
            write_packet(&mut writer, FRAME_KIND_MSG, &payload)?;
        }
        let mut i = 0;
        while i < pending_finds.len() {
            match pending_finds[i].1.try_recv() {
                Ok(res) => {
                    let (request_id, _) = pending_finds.swap_remove(i);
                    let payload = serde_json::to_vec(&WorkerMessage::FindResult {
                        request_id,
                        current: res.current,
                        total: res.total,
                    })
                    .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                    write_packet(&mut writer, FRAME_KIND_MSG, &payload)?;
                }
                Err(TryRecvError::Empty) => i += 1,
                Err(TryRecvError::Disconnected) => {
                    pending_finds.swap_remove(i);
                }
            }
        }

        let mut sent_frame = false;
        for &tab_id in &tracked_tabs {
            if let Some(fb) = engine.frame_buffer(tab_id)
                && last_frame_gen.get(&tab_id).copied() != Some(fb.generation)
            {
                last_frame_gen.insert(tab_id, fb.generation);
                let mut sent_via_shm = false;
                #[cfg(windows)]
                if let Some((name, mapping_bytes, seq)) = shm_pool.write(tab_id, &fb.rgba) {
                    let msg = WorkerMessage::FrameShm {
                        tab_id,
                        width: fb.width,
                        height: fb.height,
                        generation: fb.generation,
                        name,
                        mapping_bytes,
                        data_len: fb.rgba.len(),
                        seq,
                    };
                    let payload = serde_json::to_vec(&msg)
                        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                    write_packet(&mut writer, FRAME_KIND_MSG, &payload)?;
                    sent_via_shm = true;
                }
                if !sent_via_shm {
                    rgba_packet_buf.clear();
                    rgba_packet_buf.reserve(24 + fb.rgba.len());
                    rgba_packet_buf.extend_from_slice(&tab_id.to_le_bytes());
                    rgba_packet_buf.extend_from_slice(&fb.width.to_le_bytes());
                    rgba_packet_buf.extend_from_slice(&fb.height.to_le_bytes());
                    rgba_packet_buf.extend_from_slice(&fb.generation.to_le_bytes());
                    rgba_packet_buf.extend_from_slice(&fb.rgba);
                    write_packet(&mut writer, FRAME_KIND_RGBA, &rgba_packet_buf)?;
                }
                sent_frame = true;
            }
        }

        if had_events || sent_frame || last_state_check.elapsed() >= Duration::from_millis(60) {
            last_state_check = Instant::now();
            let scroll_positions = tracked_tabs
                .iter()
                .map(|&tid| (tid, engine.cached_scroll_y(tid)))
                .collect();
            let ime_areas = tracked_tabs
                .iter()
                .filter_map(|&tid| {
                    engine.ime_area(tid).map(|a| {
                        (
                            tid,
                            WireImeArea {
                                x: a.x,
                                y: a.y,
                                width: a.width,
                                height: a.height,
                                password: a.password,
                            },
                        )
                    })
                })
                .collect();
            let context_menu = engine.context_menu().map(|m| WireContextMenu {
                tab_id: m.tab_id,
                x: m.x,
                y: m.y,
                link_url: m.link_url,
            });
            let dialog = engine.page_dialog().map(|d| WireDialog {
                id: d.id,
                tab_id: d.tab_id,
                message: d.message,
                kind: match d.kind {
                    PageDialogKind::Alert => WireDialogKind::Alert,
                    PageDialogKind::Confirm => WireDialogKind::Confirm,
                    PageDialogKind::Prompt { default } => WireDialogKind::Prompt { default },
                },
            });
            let select = engine.page_select().map(|s| WireSelect {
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
                        PageSelectItem::Option(o) => WireSelectItem::Option(WireSelectOption {
                            id: o.id,
                            label: o.label,
                            disabled: o.disabled,
                        }),
                        PageSelectItem::Group { label, options } => WireSelectItem::Group {
                            label,
                            options: options
                                .into_iter()
                                .map(|o| WireSelectOption {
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
            let file_picker = engine.page_file_picker().map(|f| WireFilePicker {
                id: f.id,
                tab_id: f.tab_id,
                extensions: f.extensions,
                current_paths: f.current_paths,
                multiple: f.multiple,
                directory: f.directory,
            });
            let payload = serde_json::to_vec(&WorkerMessage::ViewState {
                pending_activity: engine.has_pending_activity(),
                scroll_positions,
                ime_areas,
                context_menu,
                dialog,
                select,
                file_picker,
            })
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            // Every packet repaints the whole browser window, so stay silent while nothing changes.
            if payload != last_state {
                write_packet(&mut writer, FRAME_KIND_MSG, &payload)?;
                last_state = payload;
            }
        }
    }

    Ok(())
}

/// Keep the shared frame memory of these tabs only, on both sides.
#[cfg(windows)]
fn release_frames(pool: &mut win_shm::ShmWriterPool, writer: &mut impl Write, keep: Vec<u64>) {
    if pool.keep_only(&keep)
        && let Ok(payload) = serde_json::to_vec(&WorkerMessage::ReleaseShm { keep })
    {
        let _ = write_packet(writer, FRAME_KIND_MSG, &payload);
    }
}
