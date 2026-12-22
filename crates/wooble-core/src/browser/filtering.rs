//! Request filter and filter-list updates.

use crate::*;

impl BrowserCore {
    /// Synchronize the live `.wbl` bytecode request, tab-open, and cosmetic filters into the web engine.
    pub fn sync_request_filter(&mut self, script: &dyn ScriptEngine) {
        self.engine
            .set_request_filter(script.snapshot_request_filter());
        self.engine
            .set_tab_open_filter(self.with_site_js_prefs(script.snapshot_tab_open_filter()));
        self.engine
            .set_cosmetic_filter(script.snapshot_cosmetic_filter());
        self.engine
            .set_ram_budget_mib(script.memory_policy().ram_budget_mib);
    }

    /// Load already-installed managed EasyList/EasyPrivacy files into `script` and the engine.
    pub fn load_installed_filters(&mut self, script: &mut dyn ScriptEngine) {
        let files = self.filters.installed_files();
        if !files.is_empty() {
            script.load_managed_blocklists(&files);
            self.sync_request_filter(script);
        }
    }

    /// Start downloading/refreshing EasyList, EasyPrivacy, and Peter Lowe filter lists in the background.
    pub fn start_filter_update(&mut self) {
        if self.filters.start_update() {
            self.push_toast("Updating EasyList + EasyPrivacy filter lists…");
        } else {
            self.push_toast("Filter list update is already in progress");
        }
    }

    /// Poll completed filter list downloads and hot-load them into `script` + engine.
    /// Returns `true` when new filter files were installed and applied.
    pub fn poll_filter_updates(&mut self, script: &mut dyn ScriptEngine) -> bool {
        if let Some(outcome) = self.filters.poll() {
            match outcome {
                Ok(files) => {
                    let (domains, cosmetic) = script.load_managed_blocklists(&files);
                    self.sync_request_filter(script);
                    self.push_toast(format!(
                        "Adblock updated: {domains} domains & {cosmetic} cosmetic rules"
                    ));
                    return true;
                }
                Err(error) => {
                    self.push_toast(format!("Filter list update failed: {error}"));
                }
            }
        }
        false
    }
}
