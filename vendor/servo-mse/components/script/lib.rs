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

/// JavaScript contexts of the script threads. Each entry is removed synchronously before its
/// `Runtime` is dropped via [`ScriptContextGuard`].
static SCRIPT_CONTEXTS: std::sync::Mutex<
    Vec<(
        u64,
        std::sync::Weak<std::sync::atomic::AtomicBool>,
        js::rust::ThreadSafeJSContext,
    )>,
> = std::sync::Mutex::new(Vec::new());

static NEXT_SCRIPT_CONTEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Closed WebViews whose scripts must not go on.
static STOPPED_WEBVIEWS: std::sync::RwLock<Vec<servo_base::id::WebViewId>> =
    std::sync::RwLock::new(Vec::new());

/// Removes a script thread's context from [`SCRIPT_CONTEXTS`] before its JS runtime is destroyed.
pub(crate) struct ScriptContextGuard(u64);

impl Drop for ScriptContextGuard {
    fn drop(&mut self) {
        unregister_script_context(self.0);
    }
}

pub(crate) fn register_script_context(
    alive: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    context: js::rust::ThreadSafeJSContext,
) -> ScriptContextGuard {
    let id = NEXT_SCRIPT_CONTEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut contexts = SCRIPT_CONTEXTS.lock().unwrap();
    contexts.retain(|(_, alive, _)| alive.strong_count() > 0);
    contexts.push((id, std::sync::Arc::downgrade(alive), context));
    ScriptContextGuard(id)
}

fn unregister_script_context(id: u64) {
    let mut contexts = SCRIPT_CONTEXTS.lock().unwrap();
    contexts.retain(|(entry_id, alive, _)| *entry_id != id && alive.strong_count() > 0);
}

struct StopRequest {
    webview_id: servo_base::id::WebViewId,
    start_at: std::time::Instant,
    next_interrupt_at: std::time::Instant,
    remaining_interrupts: u8,
    end_at: std::time::Instant,
    active: bool,
}

fn script_stopper() -> &'static std::sync::Arc<(
    std::sync::Mutex<Vec<StopRequest>>,
    std::sync::Condvar,
)> {
    static STOPPER: std::sync::OnceLock<
        std::sync::Arc<(std::sync::Mutex<Vec<StopRequest>>, std::sync::Condvar)>,
    > = std::sync::OnceLock::new();
    STOPPER.get_or_init(|| {
        let state = std::sync::Arc::new((
            std::sync::Mutex::new(Vec::<StopRequest>::new()),
            std::sync::Condvar::new(),
        ));
        let worker_state = std::sync::Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("StopScripts".into())
            .spawn(move || loop {
                let mut requests = worker_state.0.lock().unwrap();
                if requests.is_empty() {
                    let _ = worker_state.1.wait(requests).unwrap();
                    continue;
                }

                let now = std::time::Instant::now();
                let mut should_interrupt = false;
                let mut newly_active = Vec::new();
                let mut expired = Vec::new();

                requests.retain_mut(|req| {
                    if now >= req.end_at {
                        if req.active {
                            expired.push(req.webview_id);
                        }
                        return false;
                    }
                    if !req.active && now >= req.start_at {
                        req.active = true;
                        newly_active.push(req.webview_id);
                    }
                    if req.active && req.remaining_interrupts > 0 && now >= req.next_interrupt_at {
                        should_interrupt = true;
                        req.remaining_interrupts -= 1;
                        req.next_interrupt_at = now + std::time::Duration::from_secs(1);
                    }
                    true
                });
                drop(requests);

                if !newly_active.is_empty() || !expired.is_empty() {
                    let mut stopped = STOPPED_WEBVIEWS.write().unwrap();
                    for id in newly_active {
                        if !stopped.contains(&id) {
                            stopped.push(id);
                        }
                    }
                    if !expired.is_empty() {
                        stopped.retain(|id| !expired.contains(id));
                    }
                }

                if should_interrupt {
                    let mut contexts = SCRIPT_CONTEXTS.lock().unwrap();
                    contexts.retain(|(_, alive, _)| alive.strong_count() > 0);
                    for (_, _, context) in contexts.iter() {
                        context.request_interrupt_callback();
                    }
                }

                let requests = worker_state.0.lock().unwrap();
                if requests.is_empty() {
                    continue;
                }
                let now = std::time::Instant::now();
                let earliest = requests
                    .iter()
                    .map(|req| {
                        if now >= req.end_at {
                            now
                        } else if !req.active {
                            req.start_at
                        } else if req.remaining_interrupts > 0 {
                            req.next_interrupt_at.min(req.end_at)
                        } else {
                            req.end_at
                        }
                    })
                    .min();
                if let Some(wake) = earliest {
                    if let Some(wait) = wake.checked_duration_since(now) {
                        let _ = worker_state.1.wait_timeout(requests, wait).unwrap();
                    }
                }
            });
        state
    })
}

/// Stop the scripts of a closed WebView that never return, such as `while (true) alert()`: their
/// thread cannot get to the message that closes the page. The delay leaves time for `pagehide`.
pub fn stop_scripts_of_closed(webview_id: servo_base::id::WebViewId) {
    let now = std::time::Instant::now();
    let start_at = now + std::time::Duration::from_secs(2);
    let end_at = start_at + std::time::Duration::from_secs(5);
    let state = script_stopper();
    let mut requests = state.0.lock().unwrap();
    if let Some(existing) = requests.iter_mut().find(|req| req.webview_id == webview_id) {
        existing.end_at = existing.end_at.max(end_at);
        existing.remaining_interrupts = 5;
        existing.next_interrupt_at = if existing.active { now } else { existing.start_at };
    } else {
        requests.push(StopRequest {
            webview_id,
            start_at,
            next_interrupt_at: start_at,
            remaining_interrupts: 5,
            end_at,
            active: false,
        });
    }
    state.1.notify_one();
}

pub(crate) fn must_stop_scripts(webview_id: servo_base::id::WebViewId) -> bool {
    STOPPED_WEBVIEWS.read().unwrap().contains(&webview_id)
}
