use super::ffi::*;
use crate::protocol::{Error, Result};
use std::ptr::{null, null_mut};

#[repr(C)]
pub struct Guid(u32, u16, u16, [u8; 8]);

pub const PROGRAMS: Guid = Guid(
    0xa77f5d77,
    0x2e2b,
    0x44c3,
    [0xa6, 0xa2, 0xab, 0xa6, 0x01, 0x05, 0x4a, 0x51],
);
pub const COMMON_PROGRAMS: Guid = Guid(
    0x0139d44e,
    0x6afe,
    0x49f2,
    [0x86, 0x90, 0x3d, 0xaf, 0xca, 0xe6, 0xff, 0xb8],
);
const SHELL_ITEM: Guid = Guid(
    0x43826d1e,
    0xe718,
    0x42ee,
    [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
);
const SHELL_ITEM_2: Guid = Guid(
    0x7e9fb0d3,
    0x919f,
    0x4307,
    [0xab, 0x2e, 0x9b, 0x18, 0x60, 0x31, 0x0c, 0x93],
);
const SHELL_LINK_CLASS: Guid = Guid(0x00021401, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const SHELL_LINK_W: Guid = Guid(0x000214f9, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const PERSIST_FILE: Guid = Guid(0x0000010b, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const APP_USER_MODEL_ID: PropertyKey = PropertyKey(
    Guid(
        0x9f4c2855,
        0x9f79,
        0x4b39,
        [0xa8, 0xd0, 0xe1, 0xd4, 0x2d, 0xe1, 0xd5, 0xf3],
    ),
    5,
);
const ENUM_ITEMS_HANDLER: Guid = Guid(
    0x94f60519,
    0x2850,
    0x4924,
    [0xaa, 0x5a, 0xd1, 0x5e, 0x84, 0x86, 0x80, 0x39],
);
const ENUM_SHELL_ITEMS: Guid = Guid(
    0x70629033,
    0xe363,
    0x4a28,
    [0xa5, 0x67, 0x0d, 0xb7, 0x80, 0x06, 0xe6, 0xd7],
);
const ACTIVATION_MANAGER: Guid = Guid(
    0x45ba127d,
    0x10a8,
    0x46ea,
    [0x8a, 0xb7, 0x56, 0xea, 0x90, 0x78, 0x94, 0x3c],
);
const APPLICATION_ACTIVATION_MANAGER: Guid = Guid(
    0x2e941141,
    0x7f97,
    0x4756,
    [0xba, 0x1d, 0x9d, 0xec, 0xde, 0x89, 0x4a, 0x3d],
);
const SIGDN_NORMALDISPLAY: u32 = 0;
const SIGDN_PARENTRELATIVEPARSING: u32 = 0x8001_8001;
const SIGDN_DESKTOPABSOLUTEPARSING: u32 = 0x8002_8000;

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: Handle, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: Handle);
    fn CoCreateInstance(
        class: *const Guid,
        outer: Handle,
        context: u32,
        interface: *const Guid,
        result: *mut Handle,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ExtractIconExW(
        path: *const u16,
        index: i32,
        large: *mut Handle,
        small: *mut Handle,
        count: u32,
    ) -> u32;
    fn SHParseDisplayName(
        path: *const u16,
        context: Handle,
        pidl: *mut Handle,
        attributes: u32,
        found: *mut u32,
    ) -> i32;
    fn SHGetFileInfoW(
        path: *const u16,
        attributes: u32,
        info: *mut ShellFileInfo,
        size: u32,
        flags: u32,
    ) -> usize;
    fn SHGetKnownFolderPath(
        folder: *const Guid,
        flags: u32,
        token: Handle,
        path: *mut *mut u16,
    ) -> i32;
    fn SHCreateItemFromParsingName(
        path: *const u16,
        context: Handle,
        interface: *const Guid,
        item: *mut Handle,
    ) -> i32;
    fn ShellExecuteW(
        parent: Hwnd,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

#[repr(C)]
struct ShellFileInfo {
    icon: Handle,
    index: i32,
    attributes: u32,
    display_name: [u16; 260],
    type_name: [u16; 80],
}

// The caller owns the HICON and releases it with DestroyIcon.
pub fn file_icon(path: &str) -> Handle {
    const SHGFI_ICON: u32 = 0x100;
    const SHGFI_PIDL: u32 = 8;
    let path = wide(path);
    let mut pidl = null_mut();
    let status = unsafe { SHParseDisplayName(path.as_ptr(), null_mut(), &mut pidl, 0, null_mut()) };
    let mut info: ShellFileInfo = unsafe { std::mem::zeroed() };
    if !pidl.is_null() {
        if status >= 0 {
            unsafe {
                SHGetFileInfoW(
                    pidl.cast(),
                    0,
                    &mut info,
                    std::mem::size_of::<ShellFileInfo>() as u32,
                    SHGFI_ICON | SHGFI_PIDL,
                );
            }
        }
        unsafe { CoTaskMemFree(pidl) };
    }
    info.icon
}

// Extract the configured resource directly, without Shell item overlays.
pub fn resource_icon(path: &str, index: i32) -> Handle {
    let path = wide(path);
    let mut icon = null_mut();
    unsafe { ExtractIconExW(path.as_ptr(), index, &mut icon, null_mut(), 1) };
    icon
}

pub struct Apartment;

impl Apartment {
    pub fn new() -> Result<Self> {
        const COINIT_APARTMENTTHREADED: u32 = 2;
        if unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) } < 0 {
            return Err(Error::OperationFailed);
        }
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Com(Handle);

#[repr(C)]
struct UnknownVtable {
    query_interface: unsafe extern "system" fn(Handle, *const Guid, *mut Handle) -> i32,
    add_ref: usize,
    release: unsafe extern "system" fn(Handle) -> u32,
}

#[repr(C)]
struct PersistFileVtable {
    unknown: UnknownVtable,
    get_class_id: usize,
    is_dirty: usize,
    load: unsafe extern "system" fn(Handle, *const u16, u32) -> i32,
}

#[repr(C)]
struct ShellLinkVtable {
    unknown: UnknownVtable,
    get_path: unsafe extern "system" fn(Handle, *mut u16, i32, Handle, u32) -> i32,
    before_get_icon_location: [usize; 12],
    get_icon_location: unsafe extern "system" fn(Handle, *mut u16, i32, *mut i32) -> i32,
}

#[repr(C)]
struct ItemVtable {
    unknown: UnknownVtable,
    bind: unsafe extern "system" fn(Handle, Handle, *const Guid, *const Guid, *mut Handle) -> i32,
    get_parent: usize,
    display_name: unsafe extern "system" fn(Handle, u32, *mut *mut u16) -> i32,
}

#[repr(C)]
struct PropertyKey(Guid, u32);

#[repr(C)]
struct Item2Vtable {
    item: ItemVtable,
    // IShellItem::GetAttributes through IShellItem2::GetInt32.
    before_get_string: [usize; 11],
    get_string: unsafe extern "system" fn(Handle, *const PropertyKey, *mut *mut u16) -> i32,
}

#[repr(C)]
struct EnumVtable {
    unknown: UnknownVtable,
    next: unsafe extern "system" fn(Handle, u32, *mut Handle, *mut u32) -> i32,
}

#[repr(C)]
struct ActivationVtable {
    unknown: UnknownVtable,
    activate: unsafe extern "system" fn(Handle, *const u16, *const u16, u32, *mut u32) -> i32,
}

impl Com {
    fn from_call(call: impl FnOnce(*mut Handle) -> i32) -> Option<Self> {
        let mut raw = null_mut();
        let status = call(&mut raw);
        (status >= 0 && !raw.is_null()).then(|| Self(raw))
    }

    // Each call site uses the vtable corresponding to the IID it requested.
    unsafe fn table<T>(&self) -> &T {
        unsafe { &**self.0.cast::<*const T>() }
    }

    fn display_name(&self, kind: u32) -> Option<String> {
        task_string(|name| unsafe { (self.table::<ItemVtable>().display_name)(self.0, kind, name) })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { (self.table::<UnknownVtable>().release)(self.0) };
    }
}

pub struct Shortcut(Com);

impl Shortcut {
    pub fn open(path: &str) -> Option<Self> {
        const CLSCTX_INPROC_SERVER: u32 = 1;
        const STGM_READ: u32 = 0;
        let link = Com::from_call(|link| unsafe {
            CoCreateInstance(
                &SHELL_LINK_CLASS,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &SHELL_LINK_W,
                link,
            )
        })?;
        let file = Com::from_call(|file| unsafe {
            (link.table::<UnknownVtable>().query_interface)(link.0, &PERSIST_FILE, file)
        })?;
        let path = wide(path);
        let status =
            unsafe { (file.table::<PersistFileVtable>().load)(file.0, path.as_ptr(), STGM_READ) };
        (status >= 0).then_some(Self(link))
    }

    pub fn icon_location(&self) -> Option<(String, i32)> {
        let link = &self.0;
        let mut index = 0;
        let path = shortcut_path(|path, size| unsafe {
            (link.table::<ShellLinkVtable>().get_icon_location)(link.0, path, size, &mut index)
        })?;
        Some((path, index))
    }

    pub fn target(&self) -> Option<String> {
        const SLGP_RAWPATH: u32 = 4;
        let link = &self.0;
        // Read the stored path without resolving or searching for a moved target.
        shortcut_path(|path, size| unsafe {
            (link.table::<ShellLinkVtable>().get_path)(link.0, path, size, null_mut(), SLGP_RAWPATH)
        })
    }
}

fn shortcut_path(read: impl FnOnce(*mut u16, i32) -> i32) -> Option<String> {
    let mut path = [0; 4096];
    if read(path.as_mut_ptr(), path.len() as i32) != 0 {
        return None;
    }
    let end = path.iter().position(|&c| c == 0)?;
    if end == 0 || end == path.len() - 1 {
        return None;
    }
    String::from_utf16(&path[..end]).ok()
}

fn task_string(call: impl FnOnce(*mut *mut u16) -> i32) -> Option<String> {
    let mut data = null_mut();
    let hr = call(&mut data);
    if data.is_null() {
        return None;
    }
    // These Shell methods return CoTaskMem-allocated, NUL-terminated UTF-16.
    let mut len = 0;
    if hr >= 0 {
        while len < 32768 && unsafe { *data.add(len) } != 0 {
            len += 1;
        }
    }
    let value = (hr >= 0 && len < 32768)
        .then(|| String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(data, len) }));
    unsafe { CoTaskMemFree(data.cast()) };
    value
}

pub fn known_folder(id: &Guid) -> Option<String> {
    task_string(|value| unsafe { SHGetKnownFolderPath(id, 0, null_mut(), value) })
}

fn shell_item(path: impl AsRef<std::ffi::OsStr>, interface: &Guid) -> Option<Com> {
    let path = wide(path);
    Com::from_call(|item| unsafe {
        SHCreateItemFromParsingName(path.as_ptr(), null_mut(), interface, item)
    })
}

pub fn shortcut_names(path: &std::path::Path) -> (Option<String>, Option<String>) {
    let Some(item) = shell_item(path.as_os_str(), &SHELL_ITEM_2) else {
        let name = shell_item(path.as_os_str(), &SHELL_ITEM)
            .and_then(|item| item.display_name(SIGDN_NORMALDISPLAY));
        return (name, None);
    };
    let name = item.display_name(SIGDN_NORMALDISPLAY);
    let app_id = task_string(|value| unsafe {
        (item.table::<Item2Vtable>().get_string)(item.0, &APP_USER_MODEL_ID, value)
    })
    .filter(|id| !id.is_empty());
    (name, app_id)
}

pub struct AppsFolder(Com);

impl AppsFolder {
    pub fn open() -> Option<Self> {
        let item = shell_item("shell:AppsFolder", &SHELL_ITEM)?;
        let enumerator = Com::from_call(|items| unsafe {
            (item.table::<ItemVtable>().bind)(
                item.0,
                null_mut(),
                &ENUM_ITEMS_HANDLER,
                &ENUM_SHELL_ITEMS,
                items,
            )
        })?;
        Some(Self(enumerator))
    }
}

impl Iterator for AppsFolder {
    type Item = Option<(String, String)>;

    fn next(&mut self) -> Option<Self::Item> {
        let enumerator = &self.0;
        let item = Com::from_call(|item| unsafe {
            (enumerator.table::<EnumVtable>().next)(enumerator.0, 1, item, null_mut())
        })?;
        let id = item
            .display_name(SIGDN_PARENTRELATIVEPARSING)
            .filter(|id| id.contains('!'))
            .or_else(|| item.display_name(SIGDN_DESKTOPABSOLUTEPARSING));
        Some(item.display_name(SIGDN_NORMALDISPLAY).zip(id))
    }
}

pub fn execute(file: &str, directory: Option<&std::path::Path>) -> Result<()> {
    let verb = wide("open");
    let file = wide(file);
    let directory = directory.map(|dir| wide(dir.as_os_str()));
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            directory.as_ref().map_or(null(), |dir| dir.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    match result {
        33.. => Ok(()),
        2 | 3 => Err(Error::NotFound),
        5 => Err(Error::AccessDenied),
        _ => Err(Error::LaunchFailed),
    }
}

pub fn activate_packaged(id: &str) -> Result<()> {
    let namespace_path = format!(r"shell:AppsFolder\{id}");
    match execute(&namespace_path, None) {
        Ok(()) => return Ok(()),
        Err(Error::AccessDenied) => return Err(Error::AccessDenied),
        Err(_) => {}
    }
    // Some Shell versions require the app activation interface for an AUMID.
    const CLSCTX_LOCAL_SERVER: u32 = 4;
    let manager = Com::from_call(|manager| unsafe {
        CoCreateInstance(
            &ACTIVATION_MANAGER,
            null_mut(),
            CLSCTX_LOCAL_SERVER,
            &APPLICATION_ACTIVATION_MANAGER,
            manager,
        )
    })
    .ok_or(Error::LaunchFailed)?;
    let mut pid = 0;
    let id = wide(id);
    let hr = unsafe {
        (manager.table::<ActivationVtable>().activate)(manager.0, id.as_ptr(), null(), 0, &mut pid)
    };
    match hr {
        0.. => Ok(()),
        _ if hr as u32 == 0x8007_0005 => Err(Error::AccessDenied),
        _ => Err(Error::LaunchFailed),
    }
}
