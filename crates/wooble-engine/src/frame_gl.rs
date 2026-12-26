//! Hands finished Servo frames to the UI without stalling its thread: as a texture shared with the
//! window's GL context, or (private worker, sharing unavailable) through a pooled, double-buffered
//! fenced pixel-buffer readback ring.

use std::collections::VecDeque;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use glow::HasContext;
use servo::RenderingContext;

use crate::{FrameBuffer, restore_host_gl_context};

const MAX_IN_FLIGHT: usize = 2;
/// Bounds of the preview kept when a tab is hidden, same as `downscale_frame_preview`.
const THUMBNAIL_BOUNDS: (f64, f64) = (160.0, 100.0);

thread_local! {
    /// Shared textures of hidden or closed tabs that the window may still draw this frame.
    static RETIRED: RefCell<Vec<(Arc<glow::Context>, glow::Texture)>> = const { RefCell::new(Vec::new()) };
    /// GPU fences signalled by offscreen contexts after writing into shared textures.
    static PENDING_SHARED_SYNCS: RefCell<Vec<(Arc<glow::Context>, glow::Fence)>> = const { RefCell::new(Vec::new()) };
}

struct RestoreHostGl;

impl Drop for RestoreHostGl {
    fn drop(&mut self) {
        restore_host_gl_context();
    }
}

/// Call with the window's GL context current before sampling shared textures.
pub(crate) fn wait_shared_texture_syncs() {
    for (gl, fence) in PENDING_SHARED_SYNCS.take() {
        unsafe {
            gl.wait_sync(fence, 0, glow::TIMEOUT_IGNORED);
            gl.delete_sync(fence);
        }
    }
}

/// Call with the window's GL context current, before its next UI pass.
pub(crate) fn delete_retired_textures() {
    for (gl, texture) in RETIRED.take() {
        unsafe { gl.delete_texture(texture) };
    }
}

struct SharedTexture {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    size: (u32, u32),
}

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
    /// The window's GL context can draw textures of `context`.
    shares_with_window: bool,
    shared: Option<SharedTexture>,
}

impl FrameReader {
    pub(crate) fn new(context: Rc<dyn RenderingContext>, shares_with_window: bool) -> Self {
        Self {
            shares_with_window,
            shared: None,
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
    pub(crate) fn capture(
        &mut self,
        frame: &mut Option<FrameBuffer>,
        generation: &mut u64,
    ) -> bool {
        let size = self.context.size();
        let (width, height) = (size.width, size.height);
        if width == 0 || height == 0 {
            return true;
        }
        if self.shares_with_window {
            if let Some(texture) = self.copy_to_shared_texture(width, height) {
                *generation = generation.wrapping_add(1);
                *frame = Some(FrameBuffer {
                    width,
                    height,
                    rgba: Vec::new(),
                    texture: Some(texture.0),
                    generation: *generation,
                });
                return true;
            }
            self.shares_with_window = false;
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

    /// Copy the page inside the GPU into a texture the window can draw, flipping it top-down.
    fn copy_to_shared_texture(&mut self, width: u32, height: u32) -> Option<glow::Texture> {
        let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height)) else {
            return None;
        };
        self.context.make_current().ok()?;
        let gl = self.context.glow_gl_api();
        unsafe {
            if self.shared.is_none() {
                let texture = gl.create_texture().ok()?;
                let Ok(framebuffer) = gl.create_framebuffer() else {
                    gl.delete_texture(texture);
                    return None;
                };
                self.shared = Some(SharedTexture { texture, framebuffer, size: (0, 0) });
            }
            let shared = self.shared.as_mut()?;
            let mut allocated_or_resized = false;
            if shared.size != (width, height) {
                let previous = gl.get_parameter_i32(glow::TEXTURE_BINDING_2D);
                let prev_unpack = gl.get_parameter_i32(glow::PIXEL_UNPACK_BUFFER_BINDING);
                if prev_unpack != 0 {
                    gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
                }
                gl.bind_texture(glow::TEXTURE_2D, Some(shared.texture));
                for (parameter, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
                }
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w,
                    h,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.bind_texture(
                    glow::TEXTURE_2D,
                    std::num::NonZeroU32::new(previous as u32).map(glow::NativeTexture),
                );
                if prev_unpack != 0 {
                    gl.bind_buffer(
                        glow::PIXEL_UNPACK_BUFFER,
                        std::num::NonZeroU32::new(prev_unpack as u32).map(glow::NativeBuffer),
                    );
                }
                shared.size = (width, height);
                allocated_or_resized = true;
            }
            let (texture, framebuffer) = (shared.texture, shared.framebuffer);
            let complete = blit_page(&self.context, &gl, framebuffer, (width, height), || {
                gl.framebuffer_texture_2d(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
            });
            // OpenGL §5.3 requires cross-context synchronization before the host context
            // observes newly allocated storage or blitted texels.
            if allocated_or_resized {
                gl.finish();
            } else if complete {
                match gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
                    Ok(fence) => {
                        gl.flush();
                        PENDING_SHARED_SYNCS.with_borrow_mut(|syncs| {
                            if syncs.len() >= 16 {
                                for (old_gl, old_fence) in syncs.drain(..) {
                                    old_gl.delete_sync(old_fence);
                                }
                            }
                            syncs.push((gl.clone(), fence));
                        });
                    }
                    Err(_) => gl.finish(),
                }
            }
            complete.then_some(texture)
        }
    }

    /// Small copy of the shared frame, for the preview of a tab that is being hidden.
    /// `None` when frames already live in RAM.
    pub(crate) fn shared_thumbnail(&self) -> Option<FrameBuffer> {
        let (width, height) = self.shared.as_ref()?.size;
        if width == 0 || height == 0 {
            return None;
        }
        self.context.make_current().ok()?;
        let _restore = RestoreHostGl;
        let gl = self.context.glow_gl_api();
        let scale = (THUMBNAIL_BOUNDS.0 / f64::from(width))
            .min(THUMBNAIL_BOUNDS.1 / f64::from(height))
            .min(1.0);
        let small = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
        let (width, height) = (small(width), small(height));
        let mut rgba = vec![0; width as usize * height as usize * 4];
        let complete = unsafe {
            let framebuffer = gl.create_framebuffer().ok()?;
            let Ok(buffer) = gl.create_renderbuffer() else {
                gl.delete_framebuffer(framebuffer);
                return None;
            };
            let complete = blit_page(&self.context, &gl, framebuffer, (width, height), || {
                let prev_rb = gl.get_parameter_i32(glow::RENDERBUFFER_BINDING);
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width as i32, height as i32);
                gl.framebuffer_renderbuffer(
                    glow::DRAW_FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::RENDERBUFFER,
                    Some(buffer),
                );
                gl.bind_renderbuffer(
                    glow::RENDERBUFFER,
                    std::num::NonZeroU32::new(prev_rb as u32).map(glow::NativeRenderbuffer),
                );
            });
            if complete {
                let prev_pack_buf = gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING);
                let prev_row_length = gl.get_parameter_i32(glow::PACK_ROW_LENGTH);
                let prev_alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
                if prev_pack_buf != 0 {
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                }
                if prev_row_length != 0 {
                    gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
                }
                if prev_alignment != 4 {
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
                }
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(framebuffer));
                gl.read_pixels(
                    0,
                    0,
                    width as i32,
                    height as i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut rgba)),
                );
                if prev_alignment != 4 {
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, prev_alignment);
                }
                if prev_row_length != 0 {
                    gl.pixel_store_i32(glow::PACK_ROW_LENGTH, prev_row_length);
                }
                if prev_pack_buf != 0 {
                    gl.bind_buffer(
                        glow::PIXEL_PACK_BUFFER,
                        std::num::NonZeroU32::new(prev_pack_buf as u32).map(glow::NativeBuffer),
                    );
                }
                self.context.prepare_for_rendering();
            }
            gl.delete_framebuffer(framebuffer);
            gl.delete_renderbuffer(buffer);
            complete
        };
        complete.then_some(FrameBuffer { width, height, rgba, texture: None, generation: 0 })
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
            match status {
                glow::TIMEOUT_EXPIRED => break,
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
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
                _ => {
                    // `WAIT_FAILED` or unexpected status: drop without mapping.
                    let failed = self.pending.pop_front().expect("checked front");
                    unsafe {
                        gl.delete_sync(failed.fence);
                    }
                    self.recycle_pbo(&gl, failed.pbo);
                }
            }
        }

        let Some(ready) = latest_ready else {
            return;
        };
        let Some(stride) = (ready.width as usize).checked_mul(4) else {
            self.recycle_pbo(&gl, ready.pbo);
            return;
        };
        let Some(length) = stride.checked_mul(ready.height as usize) else {
            self.recycle_pbo(&gl, ready.pbo);
            return;
        };
        if length == 0 || length > i32::MAX as usize {
            self.recycle_pbo(&gl, ready.pbo);
            return;
        }
        let mut copied = false;
        let mut next_rgba: Option<Vec<u8>> = None;
        unsafe {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(ready.pbo.buffer));
            let mapped = gl.map_buffer_range(
                glow::PIXEL_PACK_BUFFER,
                0,
                length as i32,
                glow::MAP_READ_BIT,
            );
            if !mapped.is_null() {
                let mut rgba = frame.take().map(|old| old.rgba).unwrap_or_default();
                if rgba.len() != length {
                    rgba.resize(length, 0);
                }
                let src = std::slice::from_raw_parts(mapped, length);
                // GL rows are bottom-up; copying them in reverse order flips top-down.
                for (dst_row, src_row) in rgba
                    .chunks_exact_mut(stride)
                    .zip(src.chunks_exact(stride).rev())
                {
                    dst_row.copy_from_slice(src_row);
                }
                gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
                next_rgba = Some(rgba);
                copied = true;
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        }
        self.recycle_pbo(&gl, ready.pbo);
        if copied && let Some(rgba) = next_rgba {
            *generation = generation.wrapping_add(1);
            *frame = Some(FrameBuffer {
                width: ready.width,
                height: ready.height,
                rgba,
                texture: None,
                generation: *generation,
            });
        }
    }

    /// Drop any readbacks still in flight and release pooled PBOs (e.g. when hiding a tab).
    /// Returns `true` if at least one unfinished frame was thrown away.
    pub(crate) fn release(&mut self) -> bool {
        let _restore = RestoreHostGl;
        if let Some(shared) = self.shared.take() {
            let gl = self.context.glow_gl_api();
            if self.context.make_current().is_ok() {
                unsafe { gl.delete_framebuffer(shared.framebuffer) };
            }
            RETIRED.with_borrow_mut(|retired| retired.push((gl, shared.texture)));
        }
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
        if byte_len == 0 || byte_len > i32::MAX as usize {
            return None;
        }
        let size = byte_len as i32;
        if let Some(mut pbo) = self.pool.pop() {
            if pbo.byte_len != byte_len {
                let ok = unsafe {
                    drain_gl_errors(gl);
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pbo.buffer));
                    gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, size, glow::STREAM_READ);
                    let err = gl.get_error();
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                    if err != glow::NO_ERROR {
                        gl.delete_buffer(pbo.buffer);
                        false
                    } else {
                        true
                    }
                };
                if !ok {
                    return None;
                }
                pbo.byte_len = byte_len;
            }
            return Some(pbo);
        }
        unsafe {
            let buffer = gl.create_buffer().ok()?;
            drain_gl_errors(gl);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, size, glow::STREAM_READ);
            let err = gl.get_error();
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            if err != glow::NO_ERROR {
                gl.delete_buffer(buffer);
                return None;
            }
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

/// Scale the page's framebuffer into `target` top-down. `attach` binds the
/// color attachment to `DRAW_FRAMEBUFFER`. Leaves the page's framebuffer bound.
unsafe fn blit_page(
    context: &Rc<dyn RenderingContext>,
    gl: &glow::Context,
    target: glow::Framebuffer,
    (width, height): (u32, u32),
    attach: impl FnOnce(),
) -> bool {
    let page = context.size();
    unsafe {
        context.prepare_for_rendering();
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
        attach();
        let complete =
            gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        if complete {
            // Scissoring would crop the copy, and WebRender expects its own setting back.
            let scissor = gl.is_enabled(glow::SCISSOR_TEST);
            gl.disable(glow::SCISSOR_TEST);
            gl.blit_framebuffer(
                0,
                0,
                page.width as i32,
                page.height as i32,
                0,
                height as i32,
                width as i32,
                0,
                glow::COLOR_BUFFER_BIT,
                glow::LINEAR,
            );
            if scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
        }
        context.prepare_for_rendering();
        complete
    }
}

unsafe fn drain_gl_errors(gl: &glow::Context) {
    for _ in 0..16 {
        if unsafe { gl.get_error() } == glow::NO_ERROR {
            break;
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
        let prev_row_length = gl.get_parameter_i32(glow::PACK_ROW_LENGTH);
        let prev_alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
        if prev_row_length != 0 {
            gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
        }
        if prev_alignment != 4 {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
        }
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
        if prev_alignment != 4 {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, prev_alignment);
        }
        if prev_row_length != 0 {
            gl.pixel_store_i32(glow::PACK_ROW_LENGTH, prev_row_length);
        }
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
        if !self.pending.is_empty() || !self.pool.is_empty() || self.shared.is_some() {
            self.release();
        }
        restore_host_gl_context();
    }
}
