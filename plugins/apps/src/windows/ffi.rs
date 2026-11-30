use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;

pub type Handle = *mut c_void;
pub type Hwnd = Handle;
pub type EnumProc = unsafe extern "system" fn(Hwnd, isize) -> i32;

pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const PROCESS_TERMINATE: u32 = 0x0001;
pub const PROCESS_VM_READ: u32 = 0x0010;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
pub const SYNCHRONIZE: u32 = 0x0010_0000;
pub const WAIT_TIMEOUT: u32 = 258;
pub const TOKEN_QUERY: u32 = 0x0008;
pub const TOKEN_INTEGRITY_LEVEL: u32 = 25;
pub const TH32CS_SNAPPROCESS: u32 = 0x0002;
pub const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
pub const GWL_EXSTYLE: i32 = -20;
pub const WS_EX_TOOLWINDOW: isize = 0x0080;
pub const WS_EX_APPWINDOW: isize = 0x0004_0000;
pub const GW_OWNER: u32 = 4;
pub const GA_ROOT: u32 = 2;
pub const GA_ROOTOWNER: u32 = 3;
pub const DWMWA_CLOAKED: u32 = 14;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWMAXIMIZED: i32 = 3;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_SHOWMINNOACTIVE: i32 = 7;
pub const SW_SHOWNA: i32 = 8;
pub const SW_RESTORE: i32 = 9;
pub const HWND_TOP: Hwnd = 0isize as Hwnd;
pub const HWND_BOTTOM: Hwnd = 1isize as Hwnd;
pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const SWP_NOOWNERZORDER: u32 = 0x0200;
pub const SWP_ASYNCWINDOWPOS: u32 = 0x4000;
pub const WM_NULL: u32 = 0;
pub const WM_CLOSE: u32 = 0x0010;
pub const SMTO_ABORTIFHUNG: u32 = 0x0002;
pub const SMTO_ERRORONEXIT: u32 = 0x0020;

#[repr(C)]
#[derive(Default)]
pub struct FileTime {
    lo: u32,
    hi: u32,
}

impl FileTime {
    pub fn ticks(&self) -> u64 {
        (u64::from(self.hi) << 32) | u64::from(self.lo)
    }
}

#[repr(C)]
pub struct ProcessEntry {
    pub size: u32,
    usage: u32,
    pub pid: u32,
    default_heap: usize,
    module: u32,
    threads: u32,
    pub parent: u32,
    priority: i32,
    flags: u32,
    pub exe: [u16; 260],
}

#[repr(C)]
#[derive(Default)]
pub struct ProcessMemory {
    pub size: u32,
    page_faults: u32,
    peak_working_set: usize,
    pub working_set: usize,
    peak_paged_pool: usize,
    paged_pool: usize,
    peak_nonpaged_pool: usize,
    nonpaged_pool: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

#[repr(C)]
#[derive(Default)]
pub struct MandatoryLabel {
    pub sid: Handle,
    attributes: u32,
}

#[link(name = "kernel32")]
extern "system" {
    pub fn CloseHandle(handle: Handle) -> i32;
    pub fn GetLastError() -> u32;
    pub fn SetLastError(code: u32);
    pub fn GetStdHandle(which: u32) -> Handle;
    pub fn SetHandleInformation(handle: Handle, mask: u32, flags: u32) -> i32;
    pub fn GetCurrentProcess() -> Handle;
    pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    pub fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    pub fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    pub fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub fn QueryFullProcessImageNameW(
        handle: Handle,
        flags: u32,
        exe: *mut u16,
        size: *mut u32,
    ) -> i32;
    pub fn IsProcessCritical(handle: Handle, critical: *mut i32) -> i32;
    pub fn GetApplicationUserModelId(handle: Handle, length: *mut u32, id: *mut u16) -> i32;
    pub fn GetProcessTimes(
        handle: Handle,
        created: *mut FileTime,
        exited: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
    pub fn K32GetProcessMemoryInfo(handle: Handle, memory: *mut ProcessMemory, size: u32) -> i32;
    pub fn TerminateProcess(handle: Handle, code: u32) -> i32;
    pub fn GetSystemWindowsDirectoryW(path: *mut u16, capacity: u32) -> u32;
    pub fn GetSystemDirectoryW(path: *mut u16, capacity: u32) -> u32;
    pub fn GetDriveTypeW(root: *const u16) -> u32;
    pub fn ExpandEnvironmentStringsW(source: *const u16, output: *mut u16, size: u32) -> u32;
    pub fn GetPackagesByPackageFamily(
        family: *const u16,
        count: *mut u32,
        full_names: *mut *mut u16,
        length: *mut u32,
        buffer: *mut u16,
    ) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    pub fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    pub fn GetTokenInformation(
        token: Handle,
        class: u32,
        output: Handle,
        capacity: u32,
        size: *mut u32,
    ) -> i32;
    pub fn GetSidSubAuthorityCount(sid: Handle) -> *mut u8;
    pub fn GetSidSubAuthority(sid: Handle, index: u32) -> *mut u32;
    pub fn RegGetValueW(
        key: Handle,
        subkey: *const u16,
        name: *const u16,
        flags: u32,
        ty: *mut u32,
        data: Handle,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    pub fn EnumWindows(callback: EnumProc, data: isize) -> i32;
    pub fn EnumChildWindows(window: Hwnd, callback: EnumProc, data: isize) -> i32;
    pub fn GetAncestor(window: Hwnd, kind: u32) -> Hwnd;
    pub fn GetWindow(window: Hwnd, command: u32) -> Hwnd;
    pub fn GetWindowLongPtrW(window: Hwnd, index: i32) -> isize;
    pub fn GetWindowThreadProcessId(window: Hwnd, pid: *mut u32) -> u32;
    pub fn GetWindowTextW(window: Hwnd, title: *mut u16, capacity: i32) -> i32;
    pub fn GetClassNameW(window: Hwnd, name: *mut u16, capacity: i32) -> i32;
    pub fn IsWindowVisible(window: Hwnd) -> i32;
    pub fn GetShellWindow() -> Hwnd;
    pub fn GetDesktopWindow() -> Hwnd;
    pub fn GetForegroundWindow() -> Hwnd;
    pub fn IsIconic(window: Hwnd) -> i32;
    pub fn IsZoomed(window: Hwnd) -> i32;
    pub fn ShowWindowAsync(window: Hwnd, show: i32) -> i32;
    pub fn SetWindowPos(
        window: Hwnd,
        after: Hwnd,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> i32;
    pub fn SetForegroundWindow(window: Hwnd) -> i32;
    pub fn PostMessageW(window: Hwnd, message: u32, wparam: usize, lparam: isize) -> i32;
    pub fn SendMessageTimeoutW(
        window: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
}

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmGetWindowAttribute(window: Hwnd, attribute: u32, output: Handle, size: u32) -> i32;
}

pub struct OwnedHandle(pub Handle);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

pub fn narrow(value: &[u16]) -> String {
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

pub fn session_id(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

pub fn owner_pid(hwnd: Hwnd) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

pub fn class_name(hwnd: Hwnd) -> String {
    let mut class = [0; 96];
    unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    narrow(&class)
}

pub fn windows() -> Option<Vec<Hwnd>> {
    unsafe extern "system" fn collect(hwnd: Hwnd, data: isize) -> i32 {
        unsafe { &mut *(data as *mut Vec<Hwnd>) }.push(hwnd);
        1
    }
    let mut result = Vec::new();
    let ok = unsafe { EnumWindows(collect, (&mut result as *mut Vec<Hwnd>) as isize) };
    (ok != 0).then_some(result)
}

pub fn core_window_pid(frame: Hwnd, host: u32) -> Option<u32> {
    unsafe extern "system" fn locate(hwnd: Hwnd, data: isize) -> i32 {
        let (host, found) = unsafe { &mut *(data as *mut (u32, Option<u32>)) };
        let pid = owner_pid(hwnd);
        if pid != 0 && pid != *host && class_name(hwnd) == "Windows.UI.Core.CoreWindow" {
            *found = Some(pid);
            return 0;
        }
        1
    }
    let mut result = (host, None);
    unsafe {
        EnumChildWindows(
            frame,
            locate,
            (&mut result as *mut (u32, Option<u32>)) as isize,
        )
    };
    result.1
}

pub fn responds(hwnd: Hwnd, milliseconds: u32) -> bool {
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            milliseconds,
            null_mut(),
        ) != 0
    }
}
