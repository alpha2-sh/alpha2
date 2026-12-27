//! X11 windows that stand in for a phone's in tests.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex, PoisonError};

use libloading::Library;

type OpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type RootWindow = unsafe extern "C" fn(*mut c_void) -> c_ulong;
type CreateWindow = unsafe extern "C" fn(
    *mut c_void,
    c_ulong,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_uint,
    c_ulong,
    c_ulong,
) -> c_ulong;
type MapWindow = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
type Sync = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

struct Display {
    xlib: Library,
    connection: NonNull<c_void>,
}

// SAFETY: `XInitThreads` ran before the connection opened, so Xlib locks it itself.
unsafe impl Send for Display {}
// SAFETY: as above.
unsafe impl std::marker::Sync for Display {}

static DISPLAY: LazyLock<Result<Display, String>> = LazyLock::new(open);
static WINDOWS: Mutex<Vec<c_ulong>> = Mutex::new(Vec::new());

fn open() -> Result<Display, String> {
    // SAFETY: libX11 has no initializers with preconditions, and the symbols have these types.
    let (xlib, connection) = unsafe {
        let xlib = Library::new("libX11.so.6").map_err(|error| error.to_string())?;
        let connection = {
            let threads = xlib
                .get::<unsafe extern "C" fn() -> c_int>(b"XInitThreads")
                .map_err(|error| error.to_string())?;
            let open = xlib
                .get::<OpenDisplay>(b"XOpenDisplay")
                .map_err(|error| error.to_string())?;
            threads();
            open(std::ptr::null())
        };
        (xlib, connection)
    };
    let connection = NonNull::new(connection).ok_or("no X display (DISPLAY)")?;
    Ok(Display { xlib, connection })
}

pub(crate) fn connection() -> Option<NonNull<c_void>> {
    DISPLAY.as_ref().ok().map(|display| display.connection)
}

pub(crate) fn is_window(id: c_ulong) -> bool {
    WINDOWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(&id)
}

pub(crate) fn lasting_window(width: u32, height: u32) -> Result<c_ulong, String> {
    let display = DISPLAY.as_ref().map_err(Clone::clone)?;
    let connection = display.connection.as_ptr();
    let missing = |error: libloading::Error| error.to_string();
    // SAFETY: the symbols have these types, and the connection stays open.
    let window = unsafe {
        let root = display.xlib.get::<RootWindow>(b"XDefaultRootWindow");
        let create = display.xlib.get::<CreateWindow>(b"XCreateSimpleWindow");
        let map = display.xlib.get::<MapWindow>(b"XMapWindow");
        let sync = display.xlib.get::<Sync>(b"XSync");
        let root = root.map_err(missing)?(connection);
        let window = create.map_err(missing)?(connection, root, 0, 0, width, height, 0, 0, 0);
        map.map_err(missing)?(connection, window);
        sync.map_err(missing)?(connection, 0);
        window
    };
    WINDOWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(window);
    Ok(window)
}
