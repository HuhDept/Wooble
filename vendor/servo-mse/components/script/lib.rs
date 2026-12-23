/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![cfg_attr(crown, feature(register_tool))]
#![deny(unsafe_code)]
#![doc = "The script crate contains all matters DOM."]
// Register the linter `crown`, which is the Servo-specific linter for the script crate.
#![cfg_attr(crown, register_tool(crown))]

// These are used a lot so let's keep them for now
#[macro_use]
extern crate js;
#[macro_use]
extern crate jstraceable_derive;
#[macro_use]
extern crate log;
#[macro_use]
extern crate malloc_size_of_derive;
#[macro_use]
extern crate stylo_atoms;

#[macro_use]
mod tasks;

#[macro_use]
extern crate script_bindings;

pub(crate) mod conversions;
mod css;
mod fetch;
#[macro_use]
mod dom;
pub(crate) use dom::canvas_context;
mod drag;
mod engine;
mod event_loop;
pub mod layout_dom;
pub(crate) mod messaging;
pub(crate) mod mime;
mod navigation;
mod realms;
mod routed_promise;
mod runtime;
mod scripting;
pub mod test;
mod unminify;
mod url;
mod window_named_properties;
mod xpath;

pub use event_loop::script_thread::{ScriptThread, request_memory_pressure_gc};
pub(crate) use script_bindings::DomTypes;
pub(crate) use script_bindings::reflector::{DomObject, MutDomObject, Reflector};

pub(crate) use crate::dom::bindings::codegen::DomTypeHolder::DomTypeHolder;
// These trait exports are public, because they are used in the DOM bindings.
// Since they are used in derive macros,
// it is useful that they are accessible at the root of the crate.
pub(crate) use crate::dom::bindings::inheritance::HasParent;
pub(crate) use crate::dom::bindings::trace::{CustomTraceable, JSTraceable};
pub use crate::dom::html::form_controls::input_type::submit_input_type::DEFAULT_SUBMIT_VALUE as HTML_INPUT_TYPE_SUBMIT_DEFAULT_VALUE;
pub use crate::dom::serviceworker::serviceworker_manager::ServiceWorkerManager;
pub use crate::engine::handle::JSEngineSetup;
pub use crate::engine::init::init;

/// WebViews whose embedder turned page scripts off.
// shortcut: process-wide, works only while Servo runs single-process (Wooble's setup). Send this
// through the constellation if `multiprocess` is ever enabled.
static SCRIPTING_DISABLED: std::sync::RwLock<Vec<servo_base::id::WebViewId>> =
    std::sync::RwLock::new(Vec::new());

/// Allow or forbid scripts written by the pages of a WebView: elements, inline event handlers and
/// `javascript:` URLs. Embedder user scripts and `evaluate_javascript` are not affected.
pub fn set_scripting_enabled(webview_id: servo_base::id::WebViewId, enabled: bool) {
    let mut disabled = SCRIPTING_DISABLED.write().unwrap();
    disabled.retain(|id| *id != webview_id);
    if !enabled {
        disabled.push(webview_id);
    }
}

pub(crate) fn embedder_allows_scripting(webview_id: servo_base::id::WebViewId) -> bool {
    !SCRIPTING_DISABLED.read().unwrap().contains(&webview_id)
}

/// The screen and the browser window, as the embedder last reported them. Pages used to ask the
/// embedder on every read and stood still until its next tick, up to a frame per `screen.width`.
// shortcut: process-wide, one browser window (Wooble's setup). Key it by WebView for more windows.
static SCREEN_GEOMETRY: std::sync::RwLock<Option<embedder_traits::ScreenGeometry>> =
    std::sync::RwLock::new(None);

pub fn set_screen_geometry(geometry: embedder_traits::ScreenGeometry) {
    *SCREEN_GEOMETRY.write().unwrap() = Some(geometry);
}

pub(crate) fn screen_geometry() -> embedder_traits::ScreenGeometry {
    SCREEN_GEOMETRY.read().unwrap().unwrap_or_default()
}

/// JavaScript contexts of the script threads. The flag lives as long as its thread.
static SCRIPT_CONTEXTS: std::sync::Mutex<
    Vec<(std::sync::Weak<std::sync::atomic::AtomicBool>, js::rust::ThreadSafeJSContext)>,
> = std::sync::Mutex::new(Vec::new());

/// Closed WebViews whose scripts must not go on.
static STOPPED_WEBVIEWS: std::sync::RwLock<Vec<servo_base::id::WebViewId>> =
    std::sync::RwLock::new(Vec::new());

pub(crate) fn register_script_context(
    alive: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    context: js::rust::ThreadSafeJSContext,
) {
    let mut contexts = SCRIPT_CONTEXTS.lock().unwrap();
    contexts.retain(|(alive, _)| alive.strong_count() > 0);
    contexts.push((std::sync::Arc::downgrade(alive), context));
}

/// Stop the scripts of a closed WebView that never return, such as `while (true) alert()`: their
/// thread cannot get to the message that closes the page. The delay leaves time for `pagehide`.
pub fn stop_scripts_of_closed(webview_id: servo_base::id::WebViewId) {
    let stop = move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        STOPPED_WEBVIEWS.write().unwrap().push(webview_id);
        // The next task of the page may hang as well.
        for _ in 0..5 {
            for (_, context) in &*SCRIPT_CONTEXTS.lock().unwrap() {
                context.request_interrupt_callback();
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        STOPPED_WEBVIEWS.write().unwrap().retain(|id| *id != webview_id);
    };
    let _ = std::thread::Builder::new().name("StopScripts".into()).spawn(stop);
}

pub(crate) fn must_stop_scripts(webview_id: servo_base::id::WebViewId) -> bool {
    STOPPED_WEBVIEWS.read().unwrap().contains(&webview_id)
}
