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
        fn wglShareLists(existing: *mut c_void, new: *mut c_void) -> i32;
    }

    thread_local! {
        static HOST: Cell<(*mut c_void, *mut c_void)> =
            const { Cell::new((std::ptr::null_mut(), std::ptr::null_mut())) };
    }

    pub fn capture() {
        HOST.set(unsafe { (wglGetCurrentDC(), wglGetCurrentContext()) });
    }

    /// Lets the window draw textures of `context`, which must not own any GL objects yet.
    pub fn share_with(context: *mut c_void) -> bool {
        let (_, host) = HOST.get();
        !host.is_null() && unsafe { wglShareLists(host, context) != 0 }
    }

    pub fn clear_if_matches(context: *mut c_void) {
        if !context.is_null() && HOST.get().1 == context {
            HOST.set((std::ptr::null_mut(), std::ptr::null_mut()));
        }
    }

    pub fn restore() -> bool {
        let (dc, context) = HOST.get();
        if dc.is_null() || context.is_null() {
            return false;
        }
        unsafe {
            if wglGetCurrentContext() == context {
                return true;
            }
            wglMakeCurrent(dc, context) != 0
        }
    }
}

#[cfg(all(windows, feature = "servo-backend"))]
pub(crate) use wgl::clear_if_matches as clear_host_gl_context_if_matches;
#[cfg(all(windows, feature = "servo-backend"))]
pub(crate) use wgl::share_with as share_context_with_host;

/// Call on the UI thread while the window's GL context is current.
pub fn capture_host_gl_context() {
    #[cfg(all(windows, feature = "servo-backend"))]
    wgl::capture();
}

/// Page rendering switches GL contexts; call before issuing window GL commands.
/// Returns `true` when the captured window GL context is current.
pub fn restore_host_gl_context() -> bool {
    #[cfg(all(windows, feature = "servo-backend"))]
    {
        wgl::restore()
    }
    #[cfg(not(all(windows, feature = "servo-backend")))]
    {
        false
    }
}
