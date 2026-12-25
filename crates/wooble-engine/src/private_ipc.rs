//! Isolated ephemeral Servo engine worker over framed stdio pipes.
//!
//! Because Servo 0.9.0 binds process-wide storage/constellation options once per process,
//! Wooble hosts tabs belonging to an in-window Private Workspace inside a lazily spawned
//! child process (`wooble --private-engine`) initialized with `temporary_storage = true`.
//!
//! - **Zero cost when unused:** no helper process is spawned until the user opens a tab in
//!   the in-window Private Workspace.
//! - **100% real storage & cookie isolation:** separate cookie jar, HTTP cache, localStorage,
//!   sessionStorage, IndexedDB, and SpiderMonkey heap with zero disk writes.
//! - **Instant complete erasure:** closing/clearing the Private Workspace terminates the
//!   worker process immediately.

mod proxy;
#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
mod win_shm;
mod wire;
mod worker;

pub use worker::run_private_worker_loop;
use wire::*;

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wooble_types::{RendererMode, RuleDecision, tr};

use crate::{
    DownloadHeaders, EngineCursor, EngineEvent, EngineInput, EngineKey, EngineModifiers,
    EngineMouseButton, FindDirection, FrameBuffer, ImeArea, PageContextMenu, PageDialog,
    PageDialogKind, PageDialogResponse, PageFilePicker, PageFindResult, PageInjection, PageSelect,
    PageSelectItem, PageSelectOption, SurfaceInfo, WebEngineBackend, is_internal_url,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// High-bit namespace partition applied to dialog, select, and file-picker control IDs originating
/// from the private worker so they can never collide with parent `ServoEngine` control IDs.
pub(crate) const PRIVATE_CONTROL_ID_BIT: u64 = 1 << 63;

#[inline]
pub(crate) fn is_private_control_id(id: u64) -> bool {
    id & PRIVATE_CONTROL_ID_BIT != 0
}

#[inline]
pub(crate) fn tag_private_control_id(worker_id: u64) -> u64 {
    worker_id | PRIVATE_CONTROL_ID_BIT
}

#[inline]
pub(crate) fn untag_private_control_id(id: u64) -> Option<u64> {
    is_private_control_id(id).then_some(id & !PRIVATE_CONTROL_ID_BIT)
}

struct WorkerProcess {
    child: Option<Child>,
    stdin: BufWriter<Box<dyn Write + Send>>,
    rx: Receiver<IncomingPacket>,
    latest_frames: Arc<Mutex<HashMap<u64, FrameBuffer>>>,
    _reader: Option<JoinHandle<()>>,
}

/// Parent-side proxy managing an isolated ephemeral Servo child process (`--private-engine`).
pub(crate) struct PrivateWorkerProxy {
    process: Option<WorkerProcess>,
    slots: HashMap<u64, SurfaceInfo>,
    /// Tab IDs that currently have a live view created inside the running worker process.
    worker_views: HashSet<u64>,
    frames: HashMap<u64, FrameBuffer>,
    scroll_positions: HashMap<u64, f32>,
    ime_areas: HashMap<u64, ImeArea>,
    context_menu: Option<PageContextMenu>,
    dialog: Option<PageDialog>,
    select: Option<PageSelect>,
    file_picker: Option<PageFilePicker>,
    answered_dialog_id: Option<u64>,
    answered_select_id: Option<u64>,
    answered_file_picker_id: Option<u64>,
    events: Vec<EngineEvent>,
    find_waiters: HashMap<u64, Sender<PageFindResult>>,
    script_waiters: HashMap<u64, Sender<String>>,
    /// For both of the maps above.
    next_find_id: u64,
    pending_activity: bool,
    dark_mode: bool,
    screen: Option<([i32; 2], [i32; 4])>,
    visible_ids: Vec<u64>,
    ram_budget_mib: Option<u64>,
    script_context: Option<(String, Option<PathBuf>)>,
    repaint_waker: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    #[cfg(test)]
    worker_exe_override: Option<PathBuf>,
}
