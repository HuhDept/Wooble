/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::any::Any;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use glib::object::ObjectExt;
use gstreamer::ClockTime;
use gstreamer_mse::{
    MediaSourceEOSError, MediaSourceError, MediaSourceReadyState, SourceBufferAppendMode,
};
use malloc_size_of_derive::MallocSizeOf;
use servo_media_player::mse::{
    AppendEndCallback, AppendMode, EndOfStreamError, MediaSource, MseCallback, MseError,
    ReadyState, SourceBuffer,
};

fn to_mse_error(error: glib::Error) -> MseError {
    match error.kind::<MediaSourceError>() {
        Some(MediaSourceError::Type) => MseError::Type,
        Some(MediaSourceError::NotSupported) => MseError::NotSupported,
        Some(MediaSourceError::NotFound) => MseError::NotFound,
        Some(MediaSourceError::QuotaExceeded) => MseError::QuotaExceeded,
        _ => MseError::InvalidState,
    }
}

/// Convert a time in seconds to a `ClockTime`, where an infinite time maps to `None`.
fn to_clock_time(seconds: f64) -> Result<Option<ClockTime>, MseError> {
    if seconds == f64::INFINITY {
        return Ok(None);
    }
    ClockTime::try_from_seconds_f64(seconds)
        .map(Some)
        .map_err(|_| MseError::Type)
}

fn to_seconds(time: Option<ClockTime>, none: f64) -> f64 {
    time.map_or(none, ClockTime::seconds_f64)
}

/// Emptied by `release_buffer`, so that a page holding on to a removed `SourceBuffer` does not keep
/// its media data and threads.
type SharedBuffer = Arc<Mutex<Option<gstreamer_mse::SourceBuffer>>>;

#[derive(Clone, MallocSizeOf)]
pub struct GStreamerMediaSource {
    #[ignore_malloc_size_of = "External Type"]
    source: gstreamer_mse::MediaSource,
    #[ignore_malloc_size_of = "External Type"]
    buffers: Arc<Mutex<Vec<SharedBuffer>>>,
    #[ignore_malloc_size_of = "External Type"]
    handlers: Arc<Mutex<Vec<glib::SignalHandlerId>>>,
}

/// Joins the buffer's threads, frees its data and drops its callbacks. The callbacks own the DOM
/// object that owns the buffer, so without this neither of them would ever be freed.
fn release_buffer(buffer: &SharedBuffer) {
    let buffer = buffer.lock().unwrap().take();
    if let Some(buffer) = buffer {
        // SAFETY: no `GStreamerSourceBuffer` can reach the object any more.
        unsafe { buffer.run_dispose() };
    }
}

impl GStreamerMediaSource {
    pub fn new() -> Self {
        Self {
            source: gstreamer_mse::MediaSource::new(),
            buffers: Default::default(),
            handlers: Default::default(),
        }
    }

    pub fn is_type_supported(mime: &str) -> bool {
        gstreamer_mse::MediaSource::is_type_supported(mime)
    }

    pub(crate) fn attach(&self, src: &gstreamer_mse::MseSrc) {
        self.source.attach(src);
    }

    /// Must only be called once the pipeline of the attached element has been shut down.
    pub(crate) fn detach(&self) {
        for handler in self.handlers.lock().unwrap().drain(..) {
            self.source.disconnect(handler);
        }
        for buffer in self.buffers.lock().unwrap().drain(..) {
            release_buffer(&buffer);
        }
        self.source.detach();
    }

    pub(crate) fn buffered(&self) -> Vec<Range<f64>> {
        media_source_ranges(&self.source)
    }
}

impl MediaSource for GStreamerMediaSource {
    fn add_source_buffer(&self, mime: &str) -> Result<Box<dyn SourceBuffer>, MseError> {
        let buffer = self.source.add_source_buffer(mime).map_err(to_mse_error)?;
        let buffer = Arc::new(Mutex::new(Some(buffer)));
        self.buffers.lock().unwrap().push(buffer.clone());
        Ok(Box::new(GStreamerSourceBuffer(buffer)))
    }

    fn remove_source_buffer(&self, buffer: &dyn SourceBuffer) -> Result<(), MseError> {
        let buffer = buffer
            .as_any()
            .downcast_ref::<GStreamerSourceBuffer>()
            .ok_or(MseError::NotFound)?;
        self.source
            .remove_source_buffer(&buffer.get()?)
            .map_err(to_mse_error)?;
        self.buffers
            .lock()
            .unwrap()
            .retain(|other| !Arc::ptr_eq(other, &buffer.0));
        release_buffer(&buffer.0);
        Ok(())
    }

    fn set_live_seekable_range(&self, start: f64, end: f64) -> Result<(), MseError> {
        self.source
            .set_live_seekable_range(to_clock_time(start)?, to_clock_time(end)?)
            .map_err(to_mse_error)
    }

    fn clear_live_seekable_range(&self) -> Result<(), MseError> {
        self.source.clear_live_seekable_range().map_err(to_mse_error)
    }

    fn duration(&self) -> f64 {
        to_seconds(self.source.duration(), f64::NAN)
    }

    fn set_duration(&self, duration: f64) -> Result<(), MseError> {
        self.source
            .set_duration(to_clock_time(duration)?)
            .map_err(to_mse_error)
    }

    fn end_of_stream(&self, error: Option<EndOfStreamError>) -> Result<(), MseError> {
        let error = match error {
            None => MediaSourceEOSError::None,
            Some(EndOfStreamError::Network) => MediaSourceEOSError::Network,
            Some(EndOfStreamError::Decode) => MediaSourceEOSError::Decode,
        };
        self.source.end_of_stream(error).map_err(to_mse_error)
    }

    fn ready_state(&self) -> ReadyState {
        match self.source.ready_state() {
            MediaSourceReadyState::Open => ReadyState::Open,
            MediaSourceReadyState::Ended => ReadyState::Ended,
            _ => ReadyState::Closed,
        }
    }

    fn on_source_open(&self, callback: MseCallback) {
        let callback = Mutex::new(callback);
        let handler = self
            .source
            .connect_on_source_open(move |_| callback.lock().unwrap()());
        self.handlers.lock().unwrap().push(handler);
    }

    fn on_source_ended(&self, callback: MseCallback) {
        let callback = Mutex::new(callback);
        let handler = self
            .source
            .connect_on_source_ended(move |_| callback.lock().unwrap()());
        self.handlers.lock().unwrap().push(handler);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(MallocSizeOf)]
pub struct GStreamerSourceBuffer(#[ignore_malloc_size_of = "External Type"] SharedBuffer);

impl GStreamerSourceBuffer {
    fn get(&self) -> Result<gstreamer_mse::SourceBuffer, MseError> {
        self.0.lock().unwrap().clone().ok_or(MseError::InvalidState)
    }
}

impl SourceBuffer for GStreamerSourceBuffer {
    fn buffered(&self) -> Vec<Range<f64>> {
        self.get().map_or_else(|_| Vec::new(), |buffer| source_buffer_ranges(&buffer))
    }
    fn append_mode(&self) -> AppendMode {
        match self.get().map(|buffer| buffer.append_mode()) {
            Ok(SourceBufferAppendMode::Sequence) => AppendMode::Sequence,
            _ => AppendMode::Segments,
        }
    }

    fn set_append_mode(&self, mode: AppendMode) -> Result<(), MseError> {
        let mode = match mode {
            AppendMode::Segments => SourceBufferAppendMode::Segments,
            AppendMode::Sequence => SourceBufferAppendMode::Sequence,
        };
        self.get()?.set_append_mode(mode).map_err(to_mse_error)
    }

    fn timestamp_offset(&self) -> f64 {
        to_seconds(self.get().ok().and_then(|buffer| buffer.timestamp_offset()), 0.)
    }

    fn set_timestamp_offset(&self, offset: f64) -> Result<(), MseError> {
        self.get()?
            .set_timestamp_offset(to_clock_time(offset)?)
            .map_err(to_mse_error)
    }

    fn append_window_start(&self) -> f64 {
        to_seconds(self.get().ok().and_then(|buffer| buffer.append_window_start()), 0.)
    }

    fn set_append_window_start(&self, start: f64) -> Result<(), MseError> {
        // GstSourceBuffer rejects any start that is not after the append window end, so
        // avoid the call when nothing changes, e.g. when resetting the window on abort.
        if start == self.append_window_start() {
            return Ok(());
        }
        self.get()?
            .set_append_window_start(to_clock_time(start)?)
            .map_err(to_mse_error)
    }

    fn append_window_end(&self) -> f64 {
        to_seconds(self.get().ok().and_then(|buffer| buffer.append_window_end()), f64::INFINITY)
    }

    fn set_append_window_end(&self, end: f64) -> Result<(), MseError> {
        self.get()?
            .set_append_window_end(to_clock_time(end)?)
            .map_err(to_mse_error)
    }

    fn append_buffer(&self, data: Vec<u8>) -> Result<(), MseError> {
        self.get()?
            .append_buffer(gstreamer::Buffer::from_mut_slice(data))
            .map_err(to_mse_error)
    }

    fn abort(&self) -> Result<(), MseError> {
        // `gst_source_buffer_abort` sends EOS to the parser, which ends the tracks instead
        // of resetting the parser state, and there is no API to cancel a pending append.
        Ok(())
    }

    fn change_type(&self, mime: &str) -> Result<(), MseError> {
        self.get()?.change_content_type(mime).map_err(to_mse_error)
    }

    fn remove(&self, start: f64, end: f64) -> Result<(), MseError> {
        self.get()?
            .remove(to_clock_time(start)?, to_clock_time(end)?)
            .map_err(to_mse_error)
    }

    fn on_append_end(&self, callback: AppendEndCallback) {
        // The append task of GstSourceBuffer also emits `on-update` and `on-update-end` each
        // time it wakes up without pending data, so only report the end of an append once its
        // `on-update-start` has been seen. Signals are emitted in order from a single task.
        let Ok(buffer) = self.get() else {
            return;
        };
        let state = Arc::new(Mutex::new((false, callback)));
        let started = state.clone();
        buffer.connect_on_update_start(move |_| {
            started.lock().unwrap().0 = true;
        });
        let errored = state.clone();
        buffer.connect_on_error(move |_| {
            let (appending, callback) = &mut *errored.lock().unwrap();
            if std::mem::take(appending) {
                callback(false);
            }
        });
        buffer.connect_on_update_end(move |_| {
            let (appending, callback) = &mut *state.lock().unwrap();
            if std::mem::take(appending) {
                callback(true);
            }
        });
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn source_buffer_ranges(buffer: &gstreamer_mse::SourceBuffer) -> Vec<Range<f64>> {
    use glib::translate::ToGlibPtr;
    // GstSourceBuffer returns an owned GArray containing GstMediaSourceRange values.
    unsafe {
        let array = gstreamer_mse::ffi::gst_source_buffer_get_buffered(
            buffer.to_glib_none().0, std::ptr::null_mut(),
        );
        if array.is_null() {
            return Vec::new();
        }
        let len = (*array).len as usize;
        let mut ranges = Vec::with_capacity(len);
        let data = (*array).data.cast::<gstreamer_mse::ffi::GstMediaSourceRange>();
        for index in 0..len {
            let range = &*data.add(index);
            ranges.push(ClockTime::from_nseconds(range.start).seconds_f64()
                ..ClockTime::from_nseconds(range.end).seconds_f64());
        }
        glib::ffi::g_array_unref(array);
        ranges
    }
}

fn media_source_ranges(source: &gstreamer_mse::MediaSource) -> Vec<Range<f64>> {
    let active = source.active_source_buffers();
    let mut buffers = (0..active.length()).filter_map(|index| active.index(index));
    let Some(first) = buffers.next() else {
        return Vec::new();
    };
    let mut intersection = source_buffer_ranges(&first);
    for buffer in buffers {
        let ranges = source_buffer_ranges(&buffer);
        intersection = intersection.iter().flat_map(|left| {
            ranges.iter().filter_map(move |right| {
                let start = left.start.max(right.start);
                let end = left.end.min(right.end);
                (start < end).then_some(start..end)
            })
        }).collect();
    }
    intersection
}
