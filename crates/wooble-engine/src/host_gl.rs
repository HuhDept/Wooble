//! The window's WGL context: page rendering leaves its own context current.

#[cfg(all(windows, feature = "servo-backend"))]
mod wgl {
    use std::cell::Cell;
    use std::ffi::c_void;

    #[link(name = "opengl32")]
    unsafe extern "system" {
        fn wglGetCurrentContext() -> *mut c_void;
        fn wglGetCurrentDC() -> *mut c_void;
        fn wglMakeCurrent(dc: *mut c_void, context: *mut c_void) -> i32;
    }

    thread_local! {
        static HOST: Cell<(*mut c_void, *mut c_void)> =
            const { Cell::new((std::ptr::null_mut(), std::ptr::null_mut())) };
    }

    pub fn capture() {
        HOST.set(unsafe { (wglGetCurrentDC(), wglGetCurrentContext()) });
    }

    pub fn restore() {
        let (dc, context) = HOST.get();
        if !context.is_null() && unsafe { wglGetCurrentContext() } != context {
            unsafe { wglMakeCurrent(dc, context) };
        }
    }
}

/// Call on the UI thread while the window's GL context is current.
pub fn capture_host_gl_context() {
    #[cfg(all(windows, feature = "servo-backend"))]
    wgl::capture();
}

/// Page rendering switches GL contexts; call before issuing window GL commands.
pub fn restore_host_gl_context() {
    #[cfg(all(windows, feature = "servo-backend"))]
    wgl::restore();
}
