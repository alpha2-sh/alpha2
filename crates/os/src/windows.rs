//! Windows implementations of the crate's calls.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION,
    ERROR_NOT_SUPPORTED, ERROR_SHARING_VIOLATION, HANDLE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO,
    FileBasicInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, MOVEFILE_WRITE_THROUGH,
    MoveFileExW,
};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::core::BOOL;

use crate::{ProcessMemory, Termination};

/// Past any offset a signed 64-bit file position can write.
const LOCK_OFFSET: u64 = i64::MAX as u64;

pub(crate) fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    // SAFETY: an all-zero `OVERLAPPED` is valid; only the offset is set.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = (LOCK_OFFSET & 0xFFFF_FFFF) as u32;
    overlapped.Anonymous.Anonymous.OffsetHigh = (LOCK_OFFSET >> 32) as u32;
    // SAFETY: the handle is open and `overlapped` outlives the call, which completes synchronously
    // with `LOCKFILE_FAIL_IMMEDIATELY`.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle() as HANDLE,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &raw mut overlapped,
        )
    };
    if locked != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION.cast_signed()) {
        Ok(false)
    } else {
        Err(error)
    }
}

/// Volume serial and 128-bit file id. The 64-bit file index is not unique on `ReFS`, so it is
/// used only where `FileIdInfo` is refused.
pub(crate) fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    match file_id_info(file) {
        Err(error)
            if error.raw_os_error().is_some_and(|code| {
                code == ERROR_INVALID_PARAMETER.cast_signed()
                    || code == ERROR_INVALID_FUNCTION.cast_signed()
            }) =>
        {
            file_index(file)
        }
        identity => identity,
    }
}

pub(crate) fn file_id_info(file: &File) -> io::Result<(u64, [u8; 16])> {
    // SAFETY: an all-zero `FILE_ID_INFO` is valid, and is overwritten.
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<FILE_ID_INFO>()).unwrap_or(u32::MAX);
    // SAFETY: the handle is open and `info` is a writable `FILE_ID_INFO` of `size` bytes.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileIdInfo,
            (&raw mut info).cast(),
            size,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// The legacy volume serial and file index, widened to [`identity`]'s form.
fn file_index(file: &File) -> io::Result<(u64, [u8; 16])> {
    // SAFETY: an all-zero `BY_HANDLE_FILE_INFORMATION` is valid, and is overwritten.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the call and `info` is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index.to_le_bytes()))
}

pub(crate) fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let named = match File::open(path) {
        Ok(named) => named,
        // A file being deleted refuses new opens until its last handle closes.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    Ok(identity(file)? == identity(&named)?)
}

/// See [`identity`].
pub(crate) type FileIdentity = (u64, [u8; 16]);

pub(crate) fn file_identity(file: &File) -> io::Result<FileIdentity> {
    identity(file)
}

/// FAT stores none, which reads as 0.
pub(crate) fn change_time(file: &File, _: &std::fs::Metadata) -> io::Result<Option<SystemTime>> {
    const UNIX_EPOCH_SECONDS: u64 = 11_644_473_600;
    const TICKS_PER_SECOND: u64 = 10_000_000;
    // SAFETY: an all-zero `FILE_BASIC_INFO` is valid, and is overwritten.
    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<FILE_BASIC_INFO>()).unwrap_or(u32::MAX);
    // SAFETY: the handle is open and `info` is a writable `FILE_BASIC_INFO` of `size` bytes.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&raw mut info).cast(),
            size,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    let ticks = u64::try_from(info.ChangeTime).unwrap_or(0);
    if ticks == 0 {
        return Ok(None);
    }
    let since_1601 = Duration::new(
        ticks / TICKS_PER_SECOND,
        u32::try_from(ticks % TICKS_PER_SECOND * 100).unwrap_or(0),
    );
    Ok(SystemTime::UNIX_EPOCH
        .checked_sub(Duration::from_secs(UNIX_EPOCH_SECONDS))
        .and_then(|epoch| epoch.checked_add(since_1601)))
}

pub(crate) const fn file_number(identity: &FileIdentity) -> [u8; 16] {
    identity.1
}

pub(crate) fn file_stamp_at(path: &Path) -> io::Result<crate::FileStamp> {
    crate::file_stamp(&open_for_attributes(path)?)
}

fn open_for_attributes(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Backup semantics also opens directories; asking for no access opens files held unshared.
    std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

pub(crate) fn path_identity(path: &Path) -> io::Result<Option<FileIdentity>> {
    match open_for_attributes(path) {
        Ok(file) => Ok(Some(identity(&file)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn same_file_at(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(match (path_identity(a)?, path_identity(b)?) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    })
}

/// `path` as a NUL-terminated verbatim (`\\?\`) wide path, which escapes the `MAX_PATH` limit.
/// Other paths are made absolute with `GetFullPathNameW` first; UNC paths get `\\?\UNC\` and
/// device paths (`\\.\`) are left as resolved.
fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    const DEVICE: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16];
    const UNC: [u16; 2] = [b'\\' as u16, b'\\' as u16];
    let given: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mut wide = if given.starts_with(&VERBATIM) {
        given
    } else {
        let absolute: Vec<u16> = std::path::absolute(path)?
            .as_os_str()
            .encode_wide()
            .collect();
        if absolute.starts_with(&VERBATIM) || absolute.starts_with(&DEVICE) {
            absolute
        } else if let Some(share) = absolute.strip_prefix(&UNC) {
            "\\\\?\\UNC\\"
                .encode_utf16()
                .chain(share.iter().copied())
                .collect()
        } else {
            VERBATIM.iter().copied().chain(absolute).collect()
        }
    };
    wide.push(0);
    Ok(wide)
}

pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (verbatim(from)?, verbatim(to)?);
    // SAFETY: both are NUL-terminated wide paths that outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether a rename failed because the file system does not support a no-replace move.
pub(crate) fn flag_refused(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == ERROR_NOT_SUPPORTED.cast_signed() || code == ERROR_INVALID_FUNCTION.cast_signed()
    })
}

pub(crate) fn is_retryable_publish_error(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == ERROR_ACCESS_DENIED.cast_signed()
            || code == ERROR_SHARING_VIOLATION.cast_signed()
            || code == ERROR_LOCK_VIOLATION.cast_signed()
    })
}

/// NTFS, `ReFS` and exFAT all take 255 UTF-16 units.
pub(crate) fn name_limit(_dir: &Path) -> crate::NameLimit {
    crate::NameLimit {
        max: 255,
        unit: crate::NameUnit::Utf16,
    }
}

static HANDLER: OnceLock<Box<dyn Fn(Termination) + Send + Sync>> = OnceLock::new();
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_console_event(event: u32) -> BOOL {
    let (name, closing) = match event {
        CTRL_C_EVENT => ("CTRL_C_EVENT", false),
        CTRL_BREAK_EVENT => ("CTRL_BREAK_EVENT", false),
        CTRL_CLOSE_EVENT => ("CTRL_CLOSE_EVENT", true),
        CTRL_LOGOFF_EVENT => ("CTRL_LOGOFF_EVENT", true),
        CTRL_SHUTDOWN_EVENT => ("CTRL_SHUTDOWN_EVENT", true),
        _ => return 0,
    };
    // Not the default handler: its `ExitProcess` runs DLL detach code that can hang in a driver.
    if !closing && INTERRUPTED.swap(true, Ordering::AcqRel) {
        crate::exit_without_handlers(130);
    }
    if let Some(handler) = HANDLER.get() {
        handler(Termination {
            name,
            exit_code: if closing { 143 } else { 130 },
            closing,
        });
    }
    1
}

pub(crate) fn termination_handler() -> Option<&'static (dyn Fn(Termination) + Send + Sync)> {
    HANDLER.get().map(|handler| &**handler)
}

pub(crate) fn on_termination(handler: Box<dyn Fn(Termination) + Send + Sync>) -> io::Result<()> {
    if HANDLER.set(handler).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a termination handler is already installed",
        ));
    }
    // SAFETY: the routine has the signature the system calls and lives for the process.
    if unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn process_memory() -> ProcessMemory {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: an all-zero `PROCESS_MEMORY_COUNTERS_EX` is valid; the call fills it.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap_or(u32::MAX);
    // SAFETY: `counters` is `size` bytes and outlives the call; the extended struct begins with the
    // basic one and `cb` says which it is.
    let read = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            std::ptr::addr_of_mut!(counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    } != 0;
    let bytes = |value: usize| read.then(|| u64::try_from(value).ok()).flatten();
    ProcessMemory {
        resident_bytes: bytes(counters.WorkingSetSize),
        peak_resident_bytes: bytes(counters.PeakWorkingSetSize),
        footprint_bytes: bytes(counters.PrivateUsage),
        peak_footprint_bytes: bytes(counters.PeakPagefileUsage),
    }
}

unsafe extern "C" {
    fn _dup2(from: std::ffi::c_int, to: std::ffi::c_int) -> std::ffi::c_int;
    fn _open_osfhandle(handle: isize, flags: std::ffi::c_int) -> std::ffi::c_int;
}

pub(crate) fn claim_stdin() -> io::Result<File> {
    const O_RDONLY: std::ffi::c_int = 0;
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, SetStdHandle};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: any standard handle id may be asked for.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if input.is_null() || input == INVALID_HANDLE_VALUE {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    let mut claimed: HANDLE = std::ptr::null_mut();
    // SAFETY: both process handles are the current-process pseudo-handle, `input` is open, and
    // `claimed` outlives the call; the duplicate is not inheritable.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            input,
            GetCurrentProcess(),
            &raw mut claimed,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !duplicated {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `claimed` is a new handle nothing else owns.
    let claimed = unsafe { File::from_raw_handle(claimed.cast()) };
    let null = std::fs::File::open("NUL")?.into_raw_handle();
    // SAFETY: `null` is an open handle kept for the process's life.
    unsafe { SetStdHandle(STD_INPUT_HANDLE, null.cast()) };
    let runtime = std::fs::File::open("NUL")?.into_raw_handle();
    // SAFETY: the C runtime takes ownership of the open handle.
    let descriptor = unsafe { _open_osfhandle(runtime as isize, O_RDONLY) };
    if descriptor >= 0 {
        // SAFETY: `_dup2` takes any descriptors and fails without effect when one is not open.
        let _ = unsafe { _dup2(descriptor, 0) };
    }
    Ok(claimed)
}

pub(crate) fn claim_stdout() -> io::Result<File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let usable = |handle: HANDLE| !handle.is_null() && handle != INVALID_HANDLE_VALUE;
    // SAFETY: any standard handle id may be asked for.
    let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !usable(output) {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    let mut claimed: HANDLE = std::ptr::null_mut();
    // SAFETY: both process handles are the current-process pseudo-handle, `output` is open, and
    // `claimed` outlives the call; the duplicate is not inheritable.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            output,
            GetCurrentProcess(),
            &raw mut claimed,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !duplicated {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `claimed` is a new handle nothing else owns.
    let claimed = unsafe { File::from_raw_handle(claimed.cast()) };
    // SAFETY: as above.
    let errors = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let target = if usable(errors) {
        errors
    } else {
        let null = std::fs::OpenOptions::new().write(true).open("NUL")?;
        std::os::windows::io::IntoRawHandle::into_raw_handle(null).cast()
    };
    // SAFETY: `target` is an open handle kept for the process's life.
    unsafe { SetStdHandle(STD_OUTPUT_HANDLE, target) };
    // SAFETY: `_dup2` takes any descriptors and fails without effect when one is not open.
    let _ = unsafe { _dup2(2, 1) };
    Ok(claimed)
}

pub(crate) fn open_handles() -> Option<u64> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut count = 0_u32;
    // SAFETY: the pseudo-handle is always valid and `count` outlives the call.
    (unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut count) } != 0)
        .then_some(u64::from(count))
}

/// The limit is the lower of the job's process and job memory limits, when there are any.
pub(crate) fn memory_capacity() -> crate::MemoryCapacity {
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        QueryInformationJobObject,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: an all-zero `MEMORYSTATUSEX` is valid once `dwLength` is set.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).unwrap_or(u32::MAX);
    // SAFETY: `status` is a `MEMORYSTATUSEX` with its length set and outlives the call.
    let read = unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0;
    let physical = read.then_some(status.ullTotalPhys);
    // SAFETY: an all-zero `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is valid; the call fills it.
    let mut job: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
        .unwrap_or(u32::MAX);
    // SAFETY: a null handle means the calling process's job; `job` is `size` bytes of the class
    // asked for and outlives the call.
    let in_job = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of_mut!(job).cast(),
            size,
            std::ptr::null_mut(),
        )
    } != 0;
    let flags = if in_job {
        job.BasicLimitInformation.LimitFlags
    } else {
        0
    };
    let job_limit = [
        (flags & JOB_OBJECT_LIMIT_PROCESS_MEMORY != 0).then_some(job.ProcessMemoryLimit),
        (flags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0).then_some(job.JobMemoryLimit),
    ]
    .into_iter()
    .flatten()
    .filter_map(|limit| u64::try_from(limit).ok())
    .min()
    .filter(|limit| physical.is_none_or(|physical| *limit < physical));
    crate::MemoryCapacity {
        physical_bytes: physical,
        available_bytes: read.then_some(status.ullAvailPhys),
        limit_bytes: job_limit.or(physical),
        limit_source: if job_limit.is_some() {
            "job"
        } else {
            "physical"
        },
        used_in_limit_bytes: None,
        charged_in_limit_bytes: None,
    }
}

/// Opts the thread out of `EcoQoS`, which may move it to efficiency cores at a lower clock.
pub(crate) fn prefer_fast_cores() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadInformation, THREAD_POWER_THROTTLING_CURRENT_VERSION,
        THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE,
        ThreadPowerThrottling,
    };
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: `state` matches this information class and size, and outlives the call.
    let _ = unsafe {
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            (&raw const state).cast(),
            u32::try_from(std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>()).unwrap_or(0),
        )
    };
}

pub(crate) fn process_cpu_time() -> Option<std::time::Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = || FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero(), zero(), zero(), zero());
    // SAFETY: the four structures outlive the call, which writes only them.
    let read = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    } != 0;
    // FILETIME durations count 100 ns intervals.
    let hundreds =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    read.then(|| {
        std::time::Duration::from_nanos((hundreds(kernel) + hundreds(user)).saturating_mul(100))
    })
}

/// 100 ns units since boot, excluding sleep and hibernation.
pub(crate) fn unbiased_interrupt_time() -> u64 {
    use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTimePrecise;
    let mut time = 0_u64;
    // SAFETY: `time` outlives the call, which writes only it.
    unsafe { QueryUnbiasedInterruptTimePrecise(&raw mut time) };
    time
}

pub(crate) fn thread_cpu_work() -> Option<u64> {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    let mut cycles = 0_u64;
    // SAFETY: `cycles` outlives the call, which writes only it.
    let read = unsafe { QueryThreadCycleTime(GetCurrentThread(), &raw mut cycles) } != 0;
    read.then_some(cycles)
}

pub(crate) fn file_version(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated path; the handle argument may be null.
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut()) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0_u8; usize::try_from(size).ok()?];
    // SAFETY: `data` holds the `size` bytes the call writes.
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let root: [u16; 2] = [u16::from(b'\\'), 0];
    let mut info: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut length = 0_u32;
    // SAFETY: `data` is the version resource just read; `info` points into it on success.
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            root.as_ptr(),
            &raw mut info,
            &raw mut length,
        )
    } == 0
        || info.is_null()
        || usize::try_from(length).ok()? < std::mem::size_of::<VS_FIXEDFILEINFO>()
    {
        return None;
    }
    // SAFETY: `info` points at a `VS_FIXEDFILEINFO` inside `data`, which is still alive; the
    // resource keeps it 4-byte aligned.
    let fixed = unsafe { info.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    Some(format!(
        "{}.{}.{}.{}",
        fixed.dwFileVersionMS >> 16,
        fixed.dwFileVersionMS & 0xffff,
        fixed.dwFileVersionLS >> 16,
        fixed.dwFileVersionLS & 0xffff
    ))
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned Win32 handle closed once on drop.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

fn current_user_sid() -> io::Result<Vec<u32>> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut raw_token: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `raw_token` outlives the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw_token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = OwnedHandle(raw_token);

    let mut needed = 0_u32;
    // SAFETY: null buffer queries the required byte size for `TokenUser`.
    let queried = unsafe {
        GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &raw mut needed)
    };
    if queried == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER.cast_signed()) {
            return Err(error);
        }
    }
    let mut storage = vec![0_u64; usize::try_from(needed).unwrap_or(0).div_ceil(8).max(1)];
    let storage_bytes = u32::try_from(storage.len() * std::mem::size_of::<u64>()).unwrap_or(0);
    // SAFETY: `storage` is 8-byte aligned and holds `storage_bytes` writable bytes.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            storage.as_mut_ptr().cast(),
            storage_bytes,
            &raw mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `GetTokenInformation(TokenUser)` initializes a `TOKEN_USER` at the start of `storage`.
    let sid_ptr = unsafe { (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: `sid_ptr` points into `storage` at a valid SID returned by Windows.
    let sid_len = usize::try_from(unsafe { GetLengthSid(sid_ptr) }).unwrap_or(0);
    if sid_len == 0 {
        return Err(io::Error::other("current user SID has zero length"));
    }
    let mut copy = vec![0_u32; sid_len.div_ceil(4)];
    // SAFETY: `sid_ptr` is readable for `sid_len` bytes and `copy` has room for at least `sid_len` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(
            sid_ptr.cast::<u8>(),
            copy.as_mut_ptr().cast::<u8>(),
            sid_len,
        );
    }
    Ok(copy)
}

fn well_known_sid(
    kind: windows_sys::Win32::Security::WELL_KNOWN_SID_TYPE,
) -> io::Result<[u32; 17]> {
    use windows_sys::Win32::Security::{CreateWellKnownSid, SECURITY_MAX_SID_SIZE};

    let mut buffer = [0_u32; 17];
    let mut size = SECURITY_MAX_SID_SIZE;
    // SAFETY: `buffer` holds `SECURITY_MAX_SID_SIZE` (68) bytes and is 4-byte aligned.
    if unsafe {
        CreateWellKnownSid(
            kind,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &raw mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

fn sid_string(sid: windows_sys::Win32::Security::PSID) -> String {
    use std::fmt::Write as _;
    use windows_sys::Win32::Security::{
        GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount,
    };

    // SAFETY: `sid` is a valid SID, so its identifier authority is readable.
    let authority = unsafe { (*GetSidIdentifierAuthority(sid)).Value };
    let value = authority
        .iter()
        .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte));
    let mut text = if value >> 32 == 0 {
        format!("S-1-{value}")
    } else {
        format!("S-1-0x{value:012X}")
    };
    // SAFETY: `sid` is a valid SID, so its sub-authority count is readable.
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    for index in 0..count {
        // SAFETY: `index` is below the SID's sub-authority count.
        let sub = unsafe { *GetSidSubAuthority(sid, u32::from(index)) };
        let _ = write!(text, "-{sub}");
    }
    text
}

fn sid_in(sid: windows_sys::Win32::Security::PSID, allowed: &[&[u32]]) -> bool {
    use windows_sys::Win32::Security::EqualSid;

    allowed.iter().any(|known| {
        // SAFETY: `sid` and every `known` buffer hold valid SIDs.
        unsafe { EqualSid(sid, known.as_ptr().cast_mut().cast()) != 0 }
    })
}

fn administrators_enabled(admin_sid: &[u32; 17]) -> io::Result<bool> {
    use windows_sys::Win32::Security::CheckTokenMembership;

    let mut member = 0;
    // SAFETY: a null token checks the calling thread's token; `admin_sid` is a valid SID.
    if unsafe {
        CheckTokenMembership(
            std::ptr::null_mut(),
            admin_sid.as_ptr().cast_mut().cast(),
            &raw mut member,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(member != 0)
}

fn verify_dacl(sd: &mut [u64], allowed: &[&[u32]]) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, GetAce,
        GetAclInformation, GetSecurityDescriptorDacl, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    };

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPES: [u8; 4] = [1, 6, 10, 12];
    const WRITE_RIGHTS: u32 = FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | GENERIC_WRITE
        | GENERIC_ALL;

    let mut dacl_present = 0;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut dacl_defaulted = 0;
    // SAFETY: `sd` holds a valid security descriptor; `dacl` borrows from `sd`.
    if unsafe {
        GetSecurityDescriptorDacl(
            sd.as_mut_ptr().cast(),
            &raw mut dacl_present,
            &raw mut dacl,
            &raw mut dacl_defaulted,
        )
    } == 0
        || dacl_present == 0
        || dacl.is_null()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the directory has no DACL",
        ));
    }

    // SAFETY: an all-zero `ACL_SIZE_INFORMATION` is valid and overwritten by `GetAclInformation`.
    let mut size_info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
    let info_len = u32::try_from(std::mem::size_of::<ACL_SIZE_INFORMATION>()).unwrap_or(0);
    // SAFETY: `dacl` points into `sd` and `size_info` matches `AclSizeInformation`.
    if unsafe {
        GetAclInformation(
            dacl,
            (&raw mut size_info).cast(),
            info_len,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    for index in 0..size_info.AceCount {
        let mut ace_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `index < size_info.AceCount` for valid `dacl`.
        if unsafe { GetAce(dacl, index, &raw mut ace_ptr) } == 0 || ace_ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE in a valid ACL begins with an `ACE_HEADER`.
        let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
        if ACCESS_DENIED_ACE_TYPES.contains(&header.AceType) {
            continue;
        }
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the directory has an access entry of type {} that cannot be checked",
                    header.AceType
                ),
            ));
        }
        // SAFETY: an ACE with `ACCESS_ALLOWED_ACE_TYPE` has layout `ACCESS_ALLOWED_ACE`.
        let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
        let ace_sid: PSID = std::ptr::addr_of!(ace.SidStart).cast_mut().cast();
        if (ace.Mask & WRITE_RIGHTS) != 0 && !sid_in(ace_sid, allowed) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} can write the directory; only this user, SYSTEM and Administrators may",
                    sid_string(ace_sid)
                ),
            ));
        }
    }
    Ok(())
}

struct PrivateSids {
    user: Vec<u32>,
    system: [u32; 17],
    administrators: [u32; 17],
}

impl PrivateSids {
    fn current() -> io::Result<Self> {
        use windows_sys::Win32::Security::{WinBuiltinAdministratorsSid, WinLocalSystemSid};

        Ok(Self {
            user: current_user_sid()?,
            system: well_known_sid(WinLocalSystemSid)?,
            administrators: well_known_sid(WinBuiltinAdministratorsSid)?,
        })
    }

    fn all(&self) -> [&[u32]; 3] {
        [&self.user, &self.system, &self.administrators]
    }
}

fn verify_private_directory(wide: &[u16], sids: &PrivateSids) -> io::Result<()> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, GetSecurityDescriptorOwner,
        OWNER_SECURITY_INFORMATION, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW,
        INVALID_FILE_ATTRIBUTES,
    };

    // SAFETY: `wide` is a NUL-terminated UTF-16 path.
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the directory is a reparse point",
        ));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the path is not a directory",
        ));
    }

    let requested = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0_u32;
    // SAFETY: null buffer queries the required security descriptor size for `wide`.
    let queried = unsafe {
        GetFileSecurityW(
            wide.as_ptr(),
            requested,
            std::ptr::null_mut(),
            0,
            &raw mut needed,
        )
    };
    if queried == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER.cast_signed()) {
            return Err(error);
        }
    }
    let mut sd = vec![0_u64; usize::try_from(needed).unwrap_or(0).div_ceil(8).max(1)];
    let sd_bytes = u32::try_from(sd.len() * std::mem::size_of::<u64>()).unwrap_or(0);
    // SAFETY: `sd` is 8-byte aligned and writable for `sd_bytes` bytes.
    if unsafe {
        GetFileSecurityW(
            wide.as_ptr(),
            requested,
            sd.as_mut_ptr().cast(),
            sd_bytes,
            &raw mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    let mut owner: PSID = std::ptr::null_mut();
    let mut owner_defaulted = 0;
    // SAFETY: `sd` holds a valid self-relative security descriptor returned by `GetFileSecurityW`.
    if unsafe {
        GetSecurityDescriptorOwner(
            sd.as_mut_ptr().cast(),
            &raw mut owner,
            &raw mut owner_defaulted,
        )
    } == 0
        || owner.is_null()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the directory owner cannot be read",
        ));
    }
    let allowed_owner = sid_in(owner, &[&sids.user])
        || (sid_in(owner, &[&sids.administrators])
            && administrators_enabled(&sids.administrators)?);
    if !allowed_owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the directory belongs to {}", sid_string(owner)),
        ));
    }
    verify_dacl(&mut sd, &sids.all())
}

pub(crate) fn create_private_directory(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE,
        GetLengthSid, InitializeAcl, InitializeSecurityDescriptor, OBJECT_INHERIT_ACE,
        SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
        SetSecurityDescriptorDacl,
    };
    use windows_sys::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_ALL_ACCESS};

    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    let path = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut ancestor = path.parent();
    while let Some(directory) = ancestor {
        if directory.parent().is_none() || std::fs::symlink_metadata(directory).is_ok() {
            break;
        }
        missing.push(directory);
        ancestor = directory.parent();
    }

    let sids = PrivateSids::current()?;
    let granted = sids.all();
    let mut acl_bytes = std::mem::size_of::<ACL>();
    for sid in granted {
        // SAFETY: each element in `granted` points to a valid SID buffer kept alive across the loop.
        let sid_len =
            usize::try_from(unsafe { GetLengthSid(sid.as_ptr().cast_mut().cast()) }).unwrap_or(0);
        acl_bytes +=
            std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>() + sid_len;
    }
    acl_bytes = (acl_bytes + 3) & !3;
    let mut acl_buf = vec![0_u32; acl_bytes / 4];
    let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();
    let acl_len = u32::try_from(acl_bytes).unwrap_or(0);

    // SAFETY: `acl_buf` is 4-byte aligned and holds `acl_len` writable bytes.
    if unsafe { InitializeAcl(acl_ptr, acl_len, ACL_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let inherit = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    for sid in granted {
        // SAFETY: `acl_ptr` was sized for all three ACEs and `sid` is a valid SID.
        if unsafe {
            AddAccessAllowedAceEx(
                acl_ptr,
                ACL_REVISION,
                inherit,
                FILE_ALL_ACCESS,
                sid.as_ptr().cast_mut().cast(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }

    // SAFETY: an all-zero `SECURITY_DESCRIPTOR` is valid before `InitializeSecurityDescriptor`.
    let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    // SAFETY: `sd` is a valid writable `SECURITY_DESCRIPTOR`.
    if unsafe { InitializeSecurityDescriptor((&raw mut sd).cast(), SECURITY_DESCRIPTOR_REVISION) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `sd` and `acl_ptr` are valid and both outlive the `CreateDirectoryW` calls below.
    if unsafe { SetSecurityDescriptorDacl((&raw mut sd).cast(), 1, acl_ptr, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `sd` is an initialized security descriptor.
    if unsafe {
        SetSecurityDescriptorControl((&raw mut sd).cast(), SE_DACL_PROTECTED, SE_DACL_PROTECTED)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: (&raw mut sd).cast(),
        bInheritHandle: 0,
    };
    let create = |wide: &[u16]| {
        // SAFETY: `wide` is NUL-terminated and `sa` references live `sd` and `acl_buf`.
        if unsafe { CreateDirectoryW(wide.as_ptr(), &raw const sa) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS.cast_signed()) {
                return Err(error);
            }
        }
        Ok(())
    };
    for directory in missing.into_iter().rev() {
        create(&verbatim(directory)?)?;
    }
    let wide = verbatim(&path)?;
    create(&wide)?;
    verify_private_directory(&wide, &sids)
}
