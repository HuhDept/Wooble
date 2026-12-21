//! Hibernation, RAM budget policy and memory metrics.

use crate::*;

impl BrowserCore {
    /// Immediately trigger Servo GC + cache purge, compact OS heap / working set, and refresh memory report.
    pub fn trim_memory_now(&mut self) {
        self.engine.trigger_memory_pressure();
        self.ram_monitor
            .set_auxiliary_pids(&self.engine.auxiliary_pids());
        self.ram_monitor.trim_if_cooled_down(true);
        self.engine.request_memory_report();
    }

    /// True hibernation: completely destroys the tab's engine view and keeps only
    /// lightweight metadata in RAM (~4 KB + compact <= 20 KB RGB565 preview).
    ///
    /// Refuses to hibernate the currently focused primary tab or the visible split-view tab.
    pub fn hibernate_tab(&mut self, id: u64) -> bool {
        if self.active_tab_id == Some(id) || self.split_tab_id == Some(id) {
            return false;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if tab.state.is_hibernated() {
            return false;
        }

        tab.preview = self
            .engine
            .frame_buffer(id)
            .and_then(tab::TabPreview::from_frame)
            .or_else(|| {
                self.engine
                    .cached_hidden_preview(id)
                    .and_then(|(w, h, rgba)| {
                        tab::TabPreview::from_rgba(w as usize, h as usize, &rgba)
                    })
            });
        let saved_scroll_y = self.engine.cached_scroll_y(id);
        self.engine.destroy_view(id);
        tab.has_audio = false;
        tab.form_dirty = false;
        tab.status_text = None;
        tab.state = TabState::Hibernated {
            saved_scroll_y,
        };
        tab.estimated_ram_mb = HIBERNATED_TAB_RAM_MB
            + tab
                .preview
                .as_ref()
                .map_or(0.0, |preview| preview.byte_len() as f32 / (1024.0 * 1024.0));
        true
    }

    /// Hibernate the currently active tab by switching focus to another tab first.
    /// Returns `false` if no other tab exists to take focus (or if it is the split tab).
    pub fn hibernate_current(&mut self) -> bool {
        let Some(current_id) = self.active_tab_id else {
            return false;
        };
        if self.split_tab_id == Some(current_id) {
            return false;
        }

        let replacement = self
            .tabs
            .iter()
            .find(|t| {
                t.id != current_id
                    && t.workspace_id == self.active_workspace
                    && !t.state.is_hibernated()
            })
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| t.id != current_id && t.workspace_id == self.active_workspace)
            })
            .or_else(|| self.tabs.iter().find(|t| t.id != current_id))
            .map(|t| t.id);

        if let Some(other_id) = replacement {
            self.activate_tab(other_id);
            self.hibernate_tab(current_id)
        } else {
            false
        }
    }

    /// Hibernate all non-active, non-split, non-pinned live tabs. Returns how many were put to sleep.
    pub fn hibernate_others(&mut self) -> usize {
        let candidates: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| {
                Some(t.id) != self.active_tab_id
                    && Some(t.id) != self.split_tab_id
                    && !t.pinned
                    && !t.state.is_hibernated()
            })
            .map(|t| t.id)
            .collect();

        let mut count = 0;
        for id in candidates {
            if self.hibernate_tab(id) {
                count += 1;
            }
        }
        if count > 0 {
            self.engine.trigger_memory_pressure();
            self.ram_monitor.trim_if_cooled_down(false);
        }
        count
    }

    /// Enforce both declarative `memory { ... }` policy (`keep_alive`, `hibernate_after_secs`,
    /// `max_active_tabs`, `ram_budget_mib`, `suspend_media_in_bg`) and imperative `.wbl` `on tab.idle` hooks.
    pub fn enforce_memory_policy(&mut self, script: &dyn ScriptEngine) -> usize {
        let policy = script.memory_policy().clone();
        self.engine.set_ram_budget_mib(policy.ram_budget_mib);
        self.ram_monitor
            .set_auxiliary_pids(&self.engine.auxiliary_pids());
        let mut hibernated = 0usize;
        let mut idle_actions: Vec<(u64, Action)> = Vec::new();
        let mut to_hibernate: Vec<u64> = Vec::new();
        let mut to_pause_media: Vec<u64> = Vec::new();

        // Pass 1: Evaluate idle thresholds, background media pause, and user `.wbl` `on tab.idle` rules.
        for tab in &self.tabs {
            if tab.state.is_hibernated() {
                continue;
            }
            if Some(tab.id) == self.active_tab_id || Some(tab.id) == self.split_tab_id {
                continue;
            }

            let host = tab.host();
            let is_keep_alive = self.site_prefs(&host).keep_alive || policy
                .keep_alive
                .iter()
                .any(|pattern| glob_match(pattern, &host));
            if is_keep_alive {
                continue;
            }

            // Tier 1 background suspension: pause media playback on hidden non-keep-alive tabs.
            if policy.suspend_media_in_bg && tab.has_audio {
                to_pause_media.push(tab.id);
            }

            let snapshot = tab.snapshot();
            let hook_actions = script.eval_tab_idle(&snapshot);
            let mut hook_requested_hibernate = false;
            for action in hook_actions {
                if matches!(action, Action::HibernateTab) {
                    hook_requested_hibernate = true;
                } else {
                    idle_actions.push((tab.id, action));
                }
            }

            let media_protected = tab.has_audio && !policy.suspend_media_in_bg;
            let form_protected = tab.form_dirty;
            let policy_timed_out = !tab.pinned
                && !media_protected
                && !form_protected
                && policy.hibernate_after_secs > 0
                && tab.idle_secs() >= policy.hibernate_after_secs;

            if (hook_requested_hibernate && !form_protected) || policy_timed_out {
                to_hibernate.push(tab.id);
            }
        }

        for id in to_pause_media {
            self.engine.pause_media(id);
        }

        for id in to_hibernate {
            if self.hibernate_tab(id) {
                hibernated += 1;
            }
        }

        for (tab_id, action) in idle_actions {
            self.apply_tab_scoped_action(tab_id, action, script);
        }

        // Pass 2: Enforce `max_active_tabs` LRU budget and `ram_budget_mib` across live views.
        let process_ram_mb = self.ram_monitor.process_ram_mb();
        let over_ram_budget = policy
            .ram_budget_mib
            .is_some_and(|mib| process_ram_mb > mib as f32);
        let visible_media_playing = self.tabs.iter().any(|t| {
            t.has_audio && (Some(t.id) == self.active_tab_id || Some(t.id) == self.split_tab_id)
        });
        let severe_ram_overage = policy
            .ram_budget_mib
            .is_some_and(|mib| process_ram_mb > (mib as f32) * 1.5);
        // A forced GC stalls the page (visible stutter during active video playback):
        // rate limit it and defer while a visible tab is playing media unless RAM is severely over.
        if should_trigger_memory_pressure(
            over_ram_budget,
            self.last_pressure,
            visible_media_playing,
            severe_ram_overage,
        ) {
            self.last_pressure = Some(Instant::now());
            self.engine.trigger_memory_pressure();
        }
        // RSS can lag behind engine teardown. Give Servo one sweep to release memory.
        let mut evict_for_ram = over_ram_budget && hibernated == 0;
        let limit = policy.max_active_tabs.max(1);
        loop {
            let live_count = self
                .tabs
                .iter()
                .filter(|t| !t.state.is_hibernated())
                .count();
            if live_count <= limit && !evict_for_ram {
                break;
            }

            let victim = self
                .tabs
                .iter()
                .filter(|t| {
                    !t.state.is_hibernated()
                        && Some(t.id) != self.active_tab_id
                        && Some(t.id) != self.split_tab_id
                        && !t.pinned
                        && !self.site_keeps_alive(t.id)
                        && !(t.has_audio && !policy.suspend_media_in_bg)
                        && !(t.form_dirty && !over_ram_budget)
                        && !policy
                            .keep_alive
                            .iter()
                            .any(|pattern| glob_match(pattern, &t.host()))
                })
                .max_by(|a, b| {
                    a.idle_secs()
                        .cmp(&b.idle_secs())
                        .then_with(|| b.last_active.cmp(&a.last_active))
                        .then_with(|| b.id.cmp(&a.id))
                })
                .map(|t| t.id);

            match victim {
                Some(id) if self.hibernate_tab(id) => {
                    hibernated += 1;
                    evict_for_ram = false;
                }
                _ => break,
            }
        }

        // Trim only after freeing a tab, and skip OS working-set eviction while a visible
        // tab is playing media so decoder/compositor buffers are not faulted straight back in.
        if hibernated > 0 {
            self.engine.trigger_memory_pressure();
            if !visible_media_playing {
                self.ram_monitor.trim_if_cooled_down(false);
            }
        }

        hibernated
    }

    /// Compute live metrics combining real OS process RSS (main + private workers) and tab telemetry.
    pub fn stats(&mut self) -> BrowserMetrics {
        self.ram_monitor
            .set_auxiliary_pids(&self.engine.auxiliary_pids());
        let process_ram_mb = self.ram_monitor.process_ram_mb();
        let main_ram_mb = self.ram_monitor.main_process_ram_mb();
        let worker_ram_mb = self.ram_monitor.worker_ram_mb();
        let active_views = self.engine.active_view_count();
        let mut active_tabs = 0usize;
        let mut background_tabs = 0usize;
        let mut hibernated_tabs = 0usize;
        let mut estimated_active_ram_mb = 0.0f32;

        for tab in &self.tabs {
            estimated_active_ram_mb += tab.estimated_ram_mb;
            match tab.state {
                TabState::Active => active_tabs += 1,
                TabState::Background => background_tabs += 1,
                TabState::Hibernated { .. } => hibernated_tabs += 1,
            }
        }

        let estimated_ram_saved_mb =
            hibernated_tabs as f32 * (ACTIVE_TAB_RAM_MB - HIBERNATED_TAB_RAM_MB);

        BrowserMetrics {
            process_ram_mb,
            main_ram_mb,
            worker_ram_mb,
            active_views,
            active_tabs,
            background_tabs,
            hibernated_tabs,
            total_tabs: self.tabs.len(),
            estimated_active_ram_mb,
            estimated_ram_saved_mb,
            blocked_requests: self.network.blocked_count,
            allowed_requests: self.network.allowed_count,
        }
    }
}
