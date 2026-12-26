//! A window drawn with OpenGL, standing in for the app's: its context must still be current after
//! the machine's GPU device has been set up, or the window stops drawing when a disc opens.

use std::ffi::c_void;
use std::ptr::null_mut;

use super::{acquire_on, backends};

type Handle = *mut c_void;

/// `PIXELFORMATDESCRIPTOR`: the fields set here, then 32 bytes of which only two are used.
#[repr(C)]
struct PixelFormat {
    size: u16,
    version: u16,
    flags: u32,
    rest: [u8; 32],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExA(
        ex_style: u32,
        class: *const u8,
        name: *const u8,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: Handle,
    ) -> Handle;
    fn GetDC(window: Handle) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn ChoosePixelFormat(dc: Handle, format: *const PixelFormat) -> i32;
    fn SetPixelFormat(dc: Handle, index: i32, format: *const PixelFormat) -> i32;
}

#[link(name = "opengl32")]
unsafe extern "system" {
    fn wglCreateContext(dc: Handle) -> Handle;
    fn wglMakeCurrent(dc: Handle, context: Handle) -> i32;
    fn wglGetCurrentContext() -> Handle;
    fn wglDeleteContext(context: Handle) -> i32;
}

#[test]
fn opening_a_device_leaves_the_windows_gl_context_current() {
    let mut format = PixelFormat {
        size: 40,
        version: 1,
        flags: 0x25, // double buffered, draws to a window, OpenGL
        rest: [0; 32],
    };
    format.rest[1] = 32; // colour bits
    // SAFETY: plain Win32 calls on a window, DC and context this test creates and destroys.
    let (window, context) = unsafe {
        let window = CreateWindowExA(
            0,
            c"STATIC".as_ptr().cast(),
            std::ptr::null(),
            0,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        let dc = GetDC(window);
        let index = ChoosePixelFormat(dc, &format);
        assert_ne!(SetPixelFormat(dc, index, &format), 0, "a GL pixel format");
        let context = wglCreateContext(dc);
        assert_ne!(wglMakeCurrent(dc, context), 0, "the window's context");
        (window, context)
    };

    acquire_on(backends(true)).expect("a device without the GL backend");
    // SAFETY: as above.
    let current = unsafe { wglGetCurrentContext() };

    // SAFETY: as above.
    unsafe {
        wglMakeCurrent(null_mut(), null_mut());
        wglDeleteContext(context);
        DestroyWindow(window);
    }
    assert_eq!(current, context, "the window's GL context is still current");
}
