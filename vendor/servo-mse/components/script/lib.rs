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
