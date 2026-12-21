//! Moves finished Servo frames off the framebuffer without stalling the UI thread,
//! through a pooled, double-buffered fenced pixel-buffer readback ring.

use std::collections::VecDeque;
use std::rc::Rc;

use glow::HasContext;
use servo::RenderingContext;

use crate::{FrameBuffer, restore_host_gl_context};

const MAX_IN_FLIGHT: usize = 2;

struct Pbo {
    buffer: glow::Buffer,
    byte_len: usize,
}

struct Pending {
    pbo: Pbo,
    fence: glow::Fence,
    width: u32,
    height: u32,
}

pub(crate) struct FrameReader {
    context: Rc<dyn RenderingContext>,
    pending: VecDeque<Pending>,
    /// Reusable PBO pool so steady-state video frames avoid per-frame 10-16 MiB
    /// `glGenBuffers`/`glBufferData`/`glDeleteBuffers` driver stalls.
    pool: Vec<Pbo>,
}

impl FrameReader {
    pub(crate) fn new(context: Rc<dyn RenderingContext>) -> Self {
        Self {
            context,
            pending: VecDeque::with_capacity(MAX_IN_FLIGHT),
            pool: Vec::with_capacity(MAX_IN_FLIGHT),
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Capture the freshly painted frame. Returns `false` when the in-flight PBO ring
    /// is full so the caller keeps the tab dirty and retries once a slot completes.
    pub(crate) fn capture(&mut self) -> bool {
        let size = self.context.size();
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return true;
        }
        if self.pending.len() >= MAX_IN_FLIGHT {
            return false;
        }
        let Some(byte_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return true;
        };
        if self.context.make_current().is_err() {
            return true;
        }
        self.context.prepare_for_rendering();
        let gl = self.context.glow_gl_api();
        let Some(pbo) = self.acquire_pbo(&gl, byte_len) else {
            return true;
        };
        match unsafe { start_readback(&gl, pbo, width, height) } {
            Ok(pending) => self.pending.push_back(pending),
            Err(pbo) => self.recycle_pbo(&gl, pbo),
        }
        true
    }

    /// Publish the newest completed asynchronous readback without blocking the UI thread.
    pub(crate) fn finish(&mut self, frame: &mut Option<FrameBuffer>, generation: &mut u64) {
        if self.pending.is_empty() {
            return;
        }
        if self.context.make_current().is_err() {
            return;
        }
        let gl = self.context.glow_gl_api();
        let mut latest_ready: Option<Pending> = None;
        while let Some(front) = self.pending.front() {
            let status =
                unsafe { gl.client_wait_sync(front.fence, glow::SYNC_FLUSH_COMMANDS_BIT, 0) };
            if status == glow::TIMEOUT_EXPIRED {
                break;
            }
            let done = self.pending.pop_front().expect("checked front");
            unsafe {
                gl.delete_sync(done.fence);
            }
            if let Some(superseded) = latest_ready.replace(done) {
                // A newer frame already finished on the GPU; recycle the older PBO without
                // wasting CPU time mapping or flipping it.
                self.recycle_pbo(&gl, superseded.pbo);
            }
        }

        let Some(ready) = latest_ready else {
            return;
        };
        let stride = ready.width as usize * 4;
        let length = stride * ready.height as usize;
        let mut rgba = frame.take().map(|old| old.rgba).unwrap_or_default();
        if rgba.len() != length {
            rgba.resize(length, 0);
        }
        let mut copied = false;
        unsafe {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(ready.pbo.buffer));
            let mapped = gl.map_buffer_range(
                glow::PIXEL_PACK_BUFFER,
                0,
                length as i32,
                glow::MAP_READ_BIT,
            );
            if !mapped.is_null() {
                let src = std::slice::from_raw_parts(mapped, length);
                // GL rows are bottom-up; copying them in reverse order flips top-down.
                for (dst_row, src_row) in rgba
                    .chunks_exact_mut(stride)
                    .zip(src.chunks_exact(stride).rev())
                {
                    dst_row.copy_from_slice(src_row);
                }
                gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
                copied = true;
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        }
        self.recycle_pbo(&gl, ready.pbo);
        if copied {
            *generation = generation.wrapping_add(1);
            *frame = Some(FrameBuffer {
                width: ready.width,
                height: ready.height,
                rgba,
                generation: *generation,
            });
        }
    }

    /// Drop any readbacks still in flight and release pooled PBOs (e.g. when hiding a tab).
    /// Returns `true` if at least one unfinished frame was thrown away.
    pub(crate) fn release(&mut self) -> bool {
        let had_pending = !self.pending.is_empty();
        if !had_pending && self.pool.is_empty() {
            return false;
        }
        if self.context.make_current().is_ok() {
            let gl = self.context.glow_gl_api();
            unsafe {
                for pending in self.pending.drain(..) {
                    gl.delete_buffer(pending.pbo.buffer);
                    gl.delete_sync(pending.fence);
                }
                for pbo in self.pool.drain(..) {
                    gl.delete_buffer(pbo.buffer);
                }
            }
        } else {
            self.pending.clear();
            self.pool.clear();
        }
        had_pending
    }

    fn acquire_pbo(&mut self, gl: &glow::Context, byte_len: usize) -> Option<Pbo> {
        if let Some(mut pbo) = self.pool.pop() {
            if pbo.byte_len != byte_len {
                unsafe {
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pbo.buffer));
                    gl.buffer_data_size(
                        glow::PIXEL_PACK_BUFFER,
                        byte_len as i32,
                        glow::STREAM_READ,
                    );
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                }
                pbo.byte_len = byte_len;
            }
            return Some(pbo);
        }
        unsafe {
            let buffer = gl.create_buffer().ok()?;
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            gl.buffer_data_size(
                glow::PIXEL_PACK_BUFFER,
                byte_len as i32,
                glow::STREAM_READ,
            );
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            Some(Pbo { buffer, byte_len })
        }
    }

    fn recycle_pbo(&mut self, gl: &glow::Context, pbo: Pbo) {
        if self.pool.len() < MAX_IN_FLIGHT {
            self.pool.push(pbo);
        } else {
            unsafe {
                gl.delete_buffer(pbo.buffer);
            }
        }
    }
}

unsafe fn start_readback(
    gl: &glow::Context,
    pbo: Pbo,
    width: u32,
    height: u32,
) -> Result<Pending, Pbo> {
    unsafe {
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pbo.buffer));
        gl.read_pixels(
            0,
            0,
            width as i32,
            height as i32,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::BufferOffset(0),
        );
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        match gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
            Ok(fence) => {
                gl.flush();
                Ok(Pending {
                    pbo,
                    fence,
                    width,
                    height,
                })
            }
            Err(_) => Err(pbo),
        }
    }
}

impl Drop for FrameReader {
    fn drop(&mut self) {
        if !self.pending.is_empty() || !self.pool.is_empty() {
            self.release();
            restore_host_gl_context();
        }
    }
}
