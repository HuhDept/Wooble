/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![deny(unsafe_code)]

pub mod async_runtime;
pub mod connector;
pub mod cookie;
pub mod cookie_storage;
mod decoder;
mod devtools;
mod disk_cache;
pub mod embedder;
pub mod filemanager_thread;
mod hosts;
pub mod hsts;
pub mod http_cache;
pub mod http_loader;
pub mod image_cache;
pub mod local_directory_listing;
pub mod protocols;
pub mod request_interceptor;
pub mod resource_thread;
pub mod subresource_integrity;
#[cfg(feature = "test-util")]
pub mod test_util;
mod websocket_loader;

static USER_AGENTS: std::sync::RwLock<Vec<(servo_base::id::WebViewId, http::HeaderValue)>> =
    std::sync::RwLock::new(Vec::new());

/// Send `user_agent` with every request of a WebView; `None` returns it to the default one.
pub fn set_user_agent(webview_id: servo_base::id::WebViewId, user_agent: Option<&str>) {
    let mut agents = USER_AGENTS.write().unwrap();
    agents.retain(|(id, _)| *id != webview_id);
    if let Some(value) = user_agent.and_then(|value| http::HeaderValue::from_str(value).ok()) {
        agents.push((webview_id, value));
    }
}

pub(crate) fn user_agent(webview_id: servo_base::id::WebViewId) -> Option<http::HeaderValue> {
    let agents = USER_AGENTS.read().unwrap();
    agents.iter().find(|(id, _)| *id == webview_id).map(|(_, value)| value.clone())
}

static BROKEN_DOCUMENTS: std::sync::Mutex<Vec<servo_base::id::WebViewId>> =
    std::sync::Mutex::new(Vec::new());

pub(crate) fn document_broke_off(webview_id: servo_base::id::WebViewId) {
    let mut broken = BROKEN_DOCUMENTS.lock().unwrap();
    if !broken.contains(&webview_id) {
        broken.push(webview_id);
    }
}

/// Whether the connection died in the middle of the page this WebView was loading.
pub fn take_broken_document(webview_id: servo_base::id::WebViewId) -> bool {
    let mut broken = BROKEN_DOCUMENTS.lock().unwrap();
    let count = broken.len();
    broken.retain(|id| *id != webview_id);
    broken.len() < count
}

/// Runs on a network thread and tells whether a request may go on without asking the embedder.
pub type RequestGate =
    dyn Fn(servo_base::id::WebViewId, &embedder_traits::WebResourceRequest) -> bool + Send + Sync;

static REQUEST_GATE: std::sync::RwLock<Option<std::sync::Arc<RequestGate>>> =
    std::sync::RwLock::new(None);

/// The embedder answers on its own thread, which often waits for the next frame of the window.
/// Without a gate every request of a page waits for that.
pub fn set_request_gate(gate: std::sync::Arc<RequestGate>) {
    *REQUEST_GATE.write().unwrap() = Some(gate);
}

pub(crate) fn passes_request_gate(
    webview_id: servo_base::id::WebViewId,
    request: &embedder_traits::WebResourceRequest,
) -> bool {
    let gate = REQUEST_GATE.read().unwrap().clone();
    gate.is_some_and(|gate| gate(webview_id, request))
}

/// An implementation of the [Fetch specification](https://fetch.spec.whatwg.org/)
pub mod fetch {
    pub mod cors_cache;
    pub mod fetch_params;
    pub mod headers;
    pub mod methods;
}

/// A module for re-exports of items used in unit tests.
pub mod test {
    pub use crate::decoder::{BodyStreamError, DECODER_BUFFER_SIZE, map_decode_error};
    pub use crate::hosts::parse_hostsfile;
    pub use crate::http_loader::HttpState;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_documents_deduplicates_webview_ids() {
        let id = servo_base::id::TEST_WEBVIEW_ID;
        let _ = take_broken_document(id);

        document_broke_off(id);
        document_broke_off(id);
        document_broke_off(id);

        let occurrences = BROKEN_DOCUMENTS
            .lock()
            .unwrap()
            .iter()
            .filter(|&&stored| stored == id)
            .count();
        assert_eq!(occurrences, 1);
        assert!(take_broken_document(id));
        assert!(!take_broken_document(id));
    }
}
