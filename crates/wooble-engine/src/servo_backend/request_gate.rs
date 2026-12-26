//! Request rules shared with Servo's network threads. Ordinary requests pass there at once; blocked
//! and redirected ones go through the window, because only its thread may answer Servo.

use std::sync::{PoisonError, RwLock};

use servo::WebResourceRequest;

use super::*;

#[derive(Default)]
pub(super) struct RequestGate {
    filter: RwLock<Option<RequestFilter>>,
    pages: RwLock<HashMap<WebViewId, GatePage>>,
    passed: Mutex<Vec<(WebViewId, CheckedRequest)>>,
}

#[derive(Default)]
pub(super) struct GatePage {
    /// Hosts of the shown page and of the one being loaded: requests of both arrive meanwhile.
    pub(super) hosts: [String; 2],
    pub(super) js_blocked: bool,
}

pub(super) struct CheckedRequest {
    pub(super) info: RequestInfo,
    pub(super) decision: RuleDecision,
    pub(super) unsupported_media: bool,
    pub(super) log: (&'static str, String),
}

pub(super) fn is_script_resource_type(resource_type: &str) -> bool {
    resource_type.contains("script")
        || matches!(
            resource_type,
            "worker" | "sharedworker" | "serviceworker" | "audioworklet" | "paintworklet"
        )
}

impl RequestGate {
    pub(super) fn set_filter(&self, filter: Option<RequestFilter>) {
        *self.filter.write().unwrap_or_else(PoisonError::into_inner) = filter;
    }

    pub(super) fn update_page(&self, webview_id: WebViewId, change: impl FnOnce(&mut GatePage)) {
        change(self.pages.write().unwrap_or_else(PoisonError::into_inner).entry(webview_id).or_default());
    }

    pub(super) fn forget_page(&self, webview_id: WebViewId) {
        self.pages.write().unwrap_or_else(PoisonError::into_inner).remove(&webview_id);
    }

    /// Called on a network thread. `false` sends the request to `load_web_resource`.
    pub(super) fn lets_through(&self, webview_id: WebViewId, request: &WebResourceRequest) -> bool {
        if request.is_for_main_frame {
            return false;
        }
        let checked = self.check(webview_id, request);
        if checked.decision != RuleDecision::Allow || checked.unsupported_media {
            return false;
        }
        let mut passed = self.passed.lock().unwrap_or_else(PoisonError::into_inner);
        // Nobody collects the records while the window sleeps; a request sent to it wakes it.
        if passed.len() >= 512 {
            return false;
        }
        passed.push((webview_id, checked));
        true
    }

    pub(super) fn take_passed(&self) -> Vec<(WebViewId, CheckedRequest)> {
        std::mem::take(&mut *self.passed.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn check(&self, webview_id: WebViewId, request: &WebResourceRequest) -> CheckedRequest {
        let url = &request.url;
        let host = extract_host(url.as_str());
        let resource_type = format!("{:?}", request.destination).to_lowercase();
        let pages = self.pages.read().unwrap_or_else(PoisonError::into_inner);
        let page = pages.get(&webview_id);
        let is_third_party = !request.is_for_main_frame
            && !host.is_empty()
            && page.is_some_and(|page| {
                let mut known = page.hosts.iter().filter(|page_host| !page_host.is_empty()).peekable();
                known.peek().is_some() && !known.any(|page_host| is_same_site(&host, page_host))
            });
        // Per-tab JS toggle blocks external script, worker, and worklet sub-resources immediately.
        let js_disabled =
            page.is_some_and(|page| page.js_blocked) && is_script_resource_type(&resource_type);
        drop(pages);

        // The dummy player never sends metadata or an error, so letting these
        // requests through with that backend can leave the page loading forever.
        let unsupported_media = !cfg!(feature = "media-gstreamer")
            && !request.is_for_main_frame
            && matches!(resource_type.as_str(), "video" | "audio");

        let info = RequestInfo {
            url: url.as_str().to_string(),
            host,
            path: extract_path(url.as_str()),
            resource_type,
            is_third_party,
        };
        let filter = self.filter.read().unwrap_or_else(PoisonError::into_inner).clone();
        let decision = if js_disabled {
            RuleDecision::Block
        } else {
            filter.map_or(RuleDecision::Allow, |filter| filter(&info))
        };
        let kind = match &decision {
            RuleDecision::Block if js_disabled => "JS disabled",
            RuleDecision::Block => "Shield blocked",
            _ if unsupported_media => "Media cancelled (no backend)",
            RuleDecision::Redirect(_) => "Redirect rule",
            RuleDecision::Allow => "Request",
        };
        // Never include credentials, query parameters or fragments.
        let target = if matches!(url.scheme(), "http" | "https") {
            format!("{}{}", url.origin().ascii_serialization(), url.path())
        } else {
            format!("{}:", url.scheme())
        };
        let text = format!("{} {} {target}", request.method, info.resource_type);
        CheckedRequest { info, decision, unsupported_media, log: (kind, text) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str, destination: &str) -> WebResourceRequest {
        serde_json::from_value(serde_json::json!({
            "method": "GET", "headers": {}, "url": url, "destination": destination, "referrer_url": null,
            "is_for_main_frame": destination == "Document", "is_redirect": false,
        }))
        .unwrap()
    }

    #[test]
    fn network_threads_pass_only_requests_that_need_no_answer() {
        let page: WebViewId = serde_json::from_str(r#"[1, {"namespace_id": 1, "index": [1, null]}]"#).unwrap();
        let gate = RequestGate::default();
        gate.set_filter(Some(Arc::new(|info: &RequestInfo| match info.host.as_str() {
            "ads.test" if info.is_third_party => RuleDecision::Block,
            "old.test" => RuleDecision::Redirect("https://new.test/".into()),
            _ => RuleDecision::Allow,
        })));
        let hosts = |shown: &str, loading: &str| {
            gate.update_page(page, |page| page.hosts = [shown.into(), loading.into()]);
        };
        hosts("news.test", "news.test");

        assert!(!gate.lets_through(page, &request("https://news.test/", "Document")));
        assert!(!gate.lets_through(page, &request("https://ads.test/a.js", "Script")));
        assert!(!gate.lets_through(page, &request("https://old.test/a.png", "Image")));
        assert!(gate.take_passed().is_empty());
        assert!(gate.lets_through(page, &request("https://news.test/a.js?token=1", "Script")));
        let passed = gate.take_passed();
        assert_eq!(passed[0].1.log, ("Request", "GET script https://news.test/a.js".to_string()));

        // While the next page loads, its own files are not third-party.
        hosts("news.test", "ads.test");
        assert!(gate.lets_through(page, &request("https://ads.test/a.js", "Script")));

        gate.update_page(page, |page| page.js_blocked = true);
        assert!(!gate.lets_through(page, &request("https://news.test/a.js", "Script")));
        for dest in ["Worker", "SharedWorker", "ServiceWorker", "AudioWorklet", "PaintWorklet"] {
            assert!(
                !gate.lets_through(page, &request("https://news.test/w.js", dest)),
                "js_blocked must block {dest} destination"
            );
            assert_eq!(gate.check(page, &request("https://news.test/w.js", dest)).decision, RuleDecision::Block);
        }

        // Records nobody collects must not pile up.
        let image = request("https://news.test/a.png", "Image");
        assert!((0..600).any(|_| !gate.lets_through(page, &image)));
        gate.take_passed();
        assert!(gate.lets_through(page, &image));
    }
}
