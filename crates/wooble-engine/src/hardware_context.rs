//! Offscreen `RenderingContext` backed by a `surfman` GPU adapter. When the browser window exists,
//! its GL context can draw this context's textures, so page frames never travel through RAM.
//!
//! `tab.set_renderer(gpu)` in `.wbl` picks the high-performance adapter. Every other tab uses the
//! low-power one, which is also what `SoftwareRenderingContext` runs on under Windows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use dpi::PhysicalSize;
use euclid::Size2D;
use euclid::default::Size2D as UntypedSize2D;
use gleam::gl::{self, Gl};
use glow::NativeFramebuffer;
use servo::{DeviceIntRect, RenderingContext, RgbaImage};
use wooble_types::RendererMode;
use surfman::chains::{PreserveBuffer, SwapChain};
use surfman::{
    Adapter, Connection, Context, ContextAttributeFlags, ContextAttributes, Device, Error, GLApi,
    GLVersion, Surface, SurfaceAccess, SurfaceInfo, SurfaceTexture, SurfaceType,
};

pub struct HardwareRenderingContext {
    size: Cell<PhysicalSize<u32>>,
    gleam_gl: Rc<dyn Gl>,
    glow_gl: Arc<glow::Context>,
    device: RefCell<Device>,
    context: RefCell<Context>,
    swap_chain: SwapChain<Device>,
    shares_with_window: bool,
}

impl HardwareRenderingContext {
    /// Whether textures of this context can be drawn by the browser window.
    pub fn shares_with_window(&self) -> bool {
        self.shares_with_window
    }

    pub fn new(size: PhysicalSize<u32>, mode: RendererMode) -> Result<Self, Error> {
        if size.width == 0 || size.height == 0 {
            return Err(Error::Failed);
        }

        let connection = Connection::new()?;
        let adapter = match mode {
            RendererMode::Gpu => connection
                .create_hardware_adapter()
                .or_else(|_| connection.create_adapter())?,
            RendererMode::Software => connection.create_software_adapter()?,
        };
        let mut device = connection.create_device(&adapter)?;

        let flags = ContextAttributeFlags::ALPHA
            | ContextAttributeFlags::DEPTH
            | ContextAttributeFlags::STENCIL;
        let gl_api = connection.gl_api();
        let version = match &gl_api {
            GLApi::GLES => GLVersion { major: 3, minor: 0 },
            GLApi::GL => GLVersion { major: 3, minor: 2 },
        };
        let descriptor = device.create_context_descriptor(&ContextAttributes { flags, version })?;
        let mut context = device.create_context(&descriptor, None)?;
        // Must happen before the new context owns any objects.
        #[cfg(all(windows, not(feature = "angle")))]
        let shares_with_window =
            crate::host_gl::share_context_with_host(device.native_context(&context).0.cast());
        // ANGLE's context is EGL/GLES: a WGL context cannot share lists with it, frames are copied instead.
        #[cfg(any(not(windows), feature = "angle"))]
        let shares_with_window = false;

        if let Err(err) = device.make_context_current(&context) {
            let _ = device.destroy_context(&mut context);
            return Err(err);
        }

        let gleam_gl: Rc<dyn Gl> = match gl_api {
            GLApi::GL => unsafe {
                gl::GlFns::load_with(|name| device.get_proc_address(&context, name))
            },
            GLApi::GLES => unsafe {
                gl::GlesFns::load_with(|name| device.get_proc_address(&context, name))
            },
        };
        let glow_gl = Arc::new(unsafe {
            glow::Context::from_loader_function(|name| device.get_proc_address(&context, name))
        });

        let surfman_size = Size2D::new(size.width as i32, size.height as i32);
        let surface = match device.create_surface(
            &context,
            SurfaceAccess::GPUOnly,
            SurfaceType::Generic { size: surfman_size },
        ) {
            Ok(surface) => surface,
            Err(err) => {
                let _ = device.destroy_context(&mut context);
                return Err(err);
            }
        };

        if let Err((err, mut surface)) = device.bind_surface_to_context(&mut context, surface) {
            let _ = device.destroy_surface(&mut context, &mut surface);
            let _ = device.destroy_context(&mut context);
            return Err(err);
        }
        if let Err(err) = device.make_context_current(&context) {
            let _ = device.destroy_context(&mut context);
            return Err(err);
        }

        let swap_chain =
            match SwapChain::create_attached(&mut device, &mut context, SurfaceAccess::GPUOnly) {
                Ok(swap_chain) => swap_chain,
                Err(err) => {
                    let _ = device.destroy_context(&mut context);
                    return Err(err);
                }
            };

        Ok(Self {
            size: Cell::new(size),
            gleam_gl,
            glow_gl,
            device: RefCell::new(device),
            context: RefCell::new(context),
            swap_chain,
            shares_with_window,
        })
    }

    fn framebuffer(&self) -> Option<NativeFramebuffer> {
        let device = self.device.borrow();
        let context = self.context.borrow();
        device
            .context_surface_info(&context)
            .unwrap_or(None)
            .and_then(|info| info.framebuffer_object)
    }
}

impl Drop for HardwareRenderingContext {
    fn drop(&mut self) {
        let mut device = self.device.borrow_mut();
        let mut context = self.context.borrow_mut();
        let _ = self.swap_chain.destroy(&mut device, &mut context);
        let _ = device.destroy_context(&mut context);
    }
}

impl RenderingContext for HardwareRenderingContext {
    fn prepare_for_rendering(&self) {
        let framebuffer_id = self.framebuffer().map_or(0, |fb| fb.0.into());
        self.gleam_gl
            .bind_framebuffer(gl::FRAMEBUFFER, framebuffer_id);
    }

    fn read_to_image(&self, source_rectangle: DeviceIntRect) -> Option<RgbaImage> {
        let framebuffer_id = self.framebuffer().map_or(0, |fb| fb.0.into());
        self.gleam_gl
            .bind_framebuffer(gl::FRAMEBUFFER, framebuffer_id);
        self.gleam_gl.bind_vertex_array(0);

        let mut pixels = self.gleam_gl.read_pixels(
            source_rectangle.min.x,
            source_rectangle.min.y,
            source_rectangle.width(),
            source_rectangle.height(),
            gl::RGBA,
            gl::UNSIGNED_BYTE,
        );

        let rect = source_rectangle.to_usize();
        let stride = rect.width() * 4;
        let height = rect.height();
        for y in 0..height / 2 {
            let (top, bottom) = pixels.split_at_mut((height - y - 1) * stride);
            top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
        }

        RgbaImage::from_raw(rect.width() as u32, rect.height() as u32, pixels)
    }

    fn size(&self) -> PhysicalSize<u32> {
        self.size.get()
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 || self.size.get() == size {
            return;
        }
        self.size.set(size);
        let mut device = self.device.borrow_mut();
        let mut context = self.context.borrow_mut();
        let surfman_size = Size2D::new(size.width as i32, size.height as i32);
        let _ = self
            .swap_chain
            .resize(&mut device, &mut context, surfman_size);
    }

    fn present(&self) {
        let mut device = self.device.borrow_mut();
        let mut context = self.context.borrow_mut();
        let _ = self
            .swap_chain
            .swap_buffers(&mut device, &mut context, PreserveBuffer::No);
    }

    fn make_current(&self) -> Result<(), Error> {
        let device = self.device.borrow();
        let context = self.context.borrow();
        device.make_context_current(&context)
    }

    fn gleam_gl_api(&self) -> Rc<dyn Gl> {
        self.gleam_gl.clone()
    }

    fn glow_gl_api(&self) -> Arc<glow::Context> {
        self.glow_gl.clone()
    }

    fn create_texture(&self, surface: Surface) -> Option<(SurfaceTexture, u32, UntypedSize2D<i32>)> {
        let device = self.device.borrow();
        let mut context = self.context.borrow_mut();
        let SurfaceInfo { size, .. } = device.surface_info(&surface);
        let surface_texture = device.create_surface_texture(&mut context, surface).ok()?;
        let gl_texture = device
            .surface_texture_object(&surface_texture)
            .map(|tex| tex.0.get())
            .unwrap_or(0);
        Some((surface_texture, gl_texture, size))
    }

    fn destroy_texture(&self, surface_texture: SurfaceTexture) -> Option<Surface> {
        let device = self.device.borrow();
        let mut context = self.context.borrow_mut();
        device
            .destroy_surface_texture(&mut context, surface_texture)
            .ok()
    }

    fn connection(&self) -> Option<Connection> {
        Some(self.device.borrow().connection())
    }

    fn adapter(&self) -> Option<Adapter> {
        Some(self.device.borrow().adapter())
    }
}
