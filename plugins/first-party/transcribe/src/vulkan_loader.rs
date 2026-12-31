//! The Vulkan loader, opened at run time, behind the three of its functions ggml calls by name.

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

use libloading::Library;

const VK_ERROR_INITIALIZATION_FAILED: i32 = -3;

type GetInstanceProcAddr = unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void;
type GetPhysicalDeviceFeatures2 = unsafe extern "system" fn(*mut c_void, *mut c_void);
type CmdCopyBuffer = unsafe extern "system" fn(*mut c_void, u64, u64, u32, *const c_void);

struct Loader {
    get_instance_proc_addr: GetInstanceProcAddr,
    get_physical_device_features2: GetPhysicalDeviceFeatures2,
    cmd_copy_buffer: CmdCopyBuffer,
    _library: Library,
}

static LOADER: OnceLock<Option<Loader>> = OnceLock::new();

#[cfg(windows)]
fn library() -> Result<Library, libloading::Error> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_SYSTEM32, Library};
    // SAFETY: the system's own loader, whose initialization any Vulkan program runs.
    unsafe { Library::load_with_flags("vulkan-1.dll", LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map(Into::into)
}

#[cfg(not(windows))]
fn library() -> Result<Library, libloading::Error> {
    // SAFETY: the system's own loader, whose initialization any Vulkan program runs.
    unsafe { Library::new("libvulkan.so.1") }
}

fn load() -> Option<Loader> {
    let library = library().ok()?;
    // SAFETY: the types are the Vulkan specification's, and `library` outlives the pointers.
    unsafe {
        Some(Loader {
            get_instance_proc_addr: *library.get(b"vkGetInstanceProcAddr\0").ok()?,
            get_physical_device_features2: *library.get(b"vkGetPhysicalDeviceFeatures2\0").ok()?,
            cmd_copy_buffer: *library.get(b"vkCmdCopyBuffer\0").ok()?,
            _library: library,
        })
    }
}

pub fn open() -> bool {
    LOADER.get_or_init(load).is_some()
}

fn opened() -> Option<&'static Loader> {
    LOADER.get()?.as_ref()
}

unsafe extern "system" fn no_instance_version(_: *mut u32) -> i32 {
    VK_ERROR_INITIALIZATION_FAILED
}

#[unsafe(no_mangle)]
unsafe extern "system" fn alpha2_transcribe_vkGetInstanceProcAddr(
    instance: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if let Some(loader) = opened() {
        // SAFETY: the caller's arguments, unchanged.
        return unsafe { (loader.get_instance_proc_addr)(instance, name) };
    }
    // SAFETY: Vulkan passes a NUL-terminated name.
    if unsafe { CStr::from_ptr(name) } == c"vkEnumerateInstanceVersion" {
        return no_instance_version as *mut c_void;
    }
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
unsafe extern "system" fn alpha2_transcribe_vkGetPhysicalDeviceFeatures2(
    device: *mut c_void,
    features: *mut c_void,
) {
    if let Some(loader) = opened() {
        // SAFETY: the caller's arguments, unchanged.
        unsafe { (loader.get_physical_device_features2)(device, features) };
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn alpha2_transcribe_vkCmdCopyBuffer(
    buffer: *mut c_void,
    from: u64,
    to: u64,
    count: u32,
    regions: *const c_void,
) {
    if let Some(loader) = opened() {
        // SAFETY: the caller's arguments, unchanged.
        unsafe { (loader.cmd_copy_buffer)(buffer, from, to, count, regions) };
    }
}
