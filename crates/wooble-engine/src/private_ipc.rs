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
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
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

struct WorkerProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    rx: Receiver<IncomingPacket>,
    _reader: JoinHandle<()>,
}

/// Parent-side proxy managing an isolated ephemeral Servo child process (`--private-engine`).
pub(crate) struct PrivateWorkerProxy {
    process: Option<WorkerProcess>,
    slots: HashMap<u64, SurfaceInfo>,
    frames: HashMap<u64, FrameBuffer>,
    scroll_positions: HashMap<u64, f32>,
    ime_areas: HashMap<u64, ImeArea>,
    context_menu: Option<PageContextMenu>,
    dialog: Option<PageDialog>,
    select: Option<PageSelect>,
    file_picker: Option<PageFilePicker>,
    events: Vec<EngineEvent>,
    find_waiters: HashMap<u64, Sender<PageFindResult>>,
    script_waiters: HashMap<u64, Sender<String>>,
    /// For both of the maps above.
    next_find_id: u64,
    pending_activity: bool,
    dark_mode: bool,
    screen: Option<([i32; 2], [i32; 4])>,
    visible_ids: Vec<u64>,
    script_context: Option<(String, Option<PathBuf>)>,
    repaint_waker: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
}
