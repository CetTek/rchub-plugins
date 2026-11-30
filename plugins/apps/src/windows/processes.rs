use super::ffi::*;
use super::icons::{Source, Store};
use crate::protocol::{bounded_rows, fold, Error, ProcessTarget, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

pub struct Entry {
    pub pid: u32,
    parent: u32,
    pub name: String,
}

pub fn snapshot() -> Result<Vec<Entry>> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(Error::OperationFailed);
    }
    let snapshot = OwnedHandle(raw);
    let mut entry: ProcessEntry = unsafe { zeroed() };
    entry.size = size_of::<ProcessEntry>() as u32;
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        return Err(Error::OperationFailed);
    }
    let mut result = Vec::new();
    loop {
        result.push(Entry {
            pid: entry.pid,
            parent: entry.parent,
            name: narrow(&entry.exe),
        });
        if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
            // ERROR_NO_MORE_FILES is the expected end of the snapshot.
            return if unsafe { GetLastError() } == 18 {
                Ok(result)
            } else {
                Err(Error::OperationFailed)
            };
        }
    }
}

pub fn protected_pids() -> Option<HashSet<u32>> {
    let entries = snapshot().ok()?;
    let parents = entries
        .iter()
        .map(|item| (item.pid, item.parent))
        .collect::<HashMap<_, _>>();
    let own_pid = std::process::id();
    if !parents.contains_key(&own_pid) {
        return None;
    }
    let mut protected = HashSet::new();
    let mut pid = own_pid;
    while pid != 0 && protected.insert(pid) {
        // Keep even an exited ancestor's ID reserved for this plugin lifetime.
        let Some(parent) = parents.get(&pid) else {
            break;
        };
        pid = *parent;
    }
    Some(protected)
}

pub fn windows_dir() -> Option<String> {
    let mut path = [0; 260];
    let len = unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    (len != 0 && len < path.len()).then(|| narrow(&path[..len]).to_lowercase())
}

fn windows_image(image: &str, directory: &str) -> bool {
    image
        .to_lowercase()
        .strip_prefix(directory)
        .is_some_and(|rest| rest.starts_with('\\'))
}

fn system_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "system"
            | "system idle process"
            | "[system process]"
            | "registry"
            | "secure system"
            | "memory compression"
            | "csrss.exe"
            | "wininit.exe"
            | "winlogon.exe"
            | "services.exe"
            | "lsass.exe"
            | "smss.exe"
            | "svchost.exe"
            | "applicationframehost.exe"
            | "shellhost.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "searchui.exe"
            | "textinputhost.exe"
            | "sihost.exe"
            | "dwm.exe"
            | "lockapp.exe"
            | "logonui.exe"
    )
}

fn system_process(
    name: &str,
    session: Option<u32>,
    own_session: Option<u32>,
    image: Option<&str>,
    windows_directory: Option<&str>,
    has_window: bool,
) -> bool {
    system_name(name)
        || session.is_none()
        || session == Some(0)
        || session != own_session
        || image
            .zip(windows_directory)
            .is_none_or(|(image, dir)| !has_window && windows_image(image, dir))
}

fn protected_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("explorer.exe") || system_name(name)
}

fn hard_protected(
    name: &str,
    pid: u32,
    ancestors: Option<&HashSet<u32>>,
    critical: Option<bool>,
) -> bool {
    protected_name(name)
        || ancestors.is_none_or(|ids| ids.contains(&pid))
        || critical != Some(false)
}

fn os_error(fallback: Error) -> Error {
    if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        Error::AccessDenied
    } else {
        fallback
    }
}

pub struct Process {
    handle: OwnedHandle,
    pub pid: u32,
    pub started: u64,
    pub image: String,
    pub session: Option<u32>,
    critical: Option<bool>,
}

impl Process {
    pub fn open(pid: u32) -> Result<Self> {
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(os_error(Error::NotFound));
        }
        let handle = OwnedHandle(handle);
        let started = creation(handle.0).ok_or_else(|| os_error(Error::OperationFailed))?;
        let image = image_path(handle.0).ok_or_else(|| os_error(Error::OperationFailed))?;
        let session = session_id(pid);
        let mut critical = 0;
        let critical =
            (unsafe { IsProcessCritical(handle.0, &mut critical) } != 0).then_some(critical != 0);
        let process = Self {
            handle,
            pid,
            started,
            image,
            session,
            critical,
        };
        if process.alive() {
            Ok(process)
        } else {
            Err(Error::NotFound)
        }
    }

    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle.0, 0) == WAIT_TIMEOUT }
    }

    pub fn name(&self) -> &str {
        self.image.rsplit('\\').next().unwrap_or(&self.image)
    }

    pub fn application_id(&self) -> Option<String> {
        let mut id = [0; 256];
        let mut length = id.len() as u32;
        if unsafe { GetApplicationUserModelId(self.handle.0, &mut length, id.as_mut_ptr()) } != 0 {
            return None;
        }
        let id = narrow(&id);
        id.contains('!').then_some(id).filter(|id| {
            id.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-!".contains(&c))
        })
    }

    pub fn integrity(&self) -> Option<u32> {
        integrity(self.handle.0)
    }

    pub fn hard_protected(&self, ancestors: Option<&HashSet<u32>>) -> bool {
        hard_protected(self.name(), self.pid, ancestors, self.critical)
    }

    fn memory(&self) -> u64 {
        let mut memory = ProcessMemory::default();
        memory.size = size_of::<ProcessMemory>() as u32;
        if unsafe { K32GetProcessMemoryInfo(self.handle.0, &mut memory, memory.size) } == 0 {
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                    0,
                    self.pid,
                )
            };
            if handle.is_null() {
                return 0;
            }
            let handle = OwnedHandle(handle);
            if creation(handle.0) != Some(self.started)
                || unsafe { K32GetProcessMemoryInfo(handle.0, &mut memory, memory.size) } == 0
            {
                return 0;
            }
        }
        memory.working_set as u64
    }
}

fn creation(handle: Handle) -> Option<u64> {
    let mut created = FileTime::default();
    let mut exited = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    (unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } != 0)
        .then(|| created.ticks())
}

fn image_path(handle: Handle) -> Option<String> {
    let mut buffer = vec![0; 1024];
    loop {
        let mut len = buffer.len() as u32;
        if unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) } != 0 {
            return Some(narrow(buffer.get(..len as usize)?));
        }
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || buffer.len() >= 32768 {
            return None;
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

pub fn integrity(process: Handle) -> Option<u32> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = OwnedHandle(token);
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.0, TOKEN_INTEGRITY_LEVEL, null_mut(), 0, &mut bytes) };
    if (bytes as usize) < size_of::<MandatoryLabel>() || bytes > 4096 {
        return None;
    }
    // Allocate pointer-aligned storage for TOKEN_MANDATORY_LABEL and its SID.
    let mut data = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let buffer = data.as_mut_ptr().cast();
    let ok =
        unsafe { GetTokenInformation(token.0, TOKEN_INTEGRITY_LEVEL, buffer, bytes, &mut bytes) };
    if ok == 0 {
        return None;
    }
    let sid = unsafe { (*buffer.cast::<MandatoryLabel>()).sid };
    let last = unsafe { *GetSidSubAuthorityCount(sid) }.checked_sub(1)?;
    Some(unsafe { *GetSidSubAuthority(sid, u32::from(last)) })
}

struct Group {
    name: String,
    count: usize,
    memory: u64,
    system: bool,
    protected: bool,
    has_window: bool,
    icon: Option<Source>,
    instances: Vec<Value>,
}

pub struct Guard {
    pub ancestors: Option<HashSet<u32>>,
    pub session: Option<u32>,
    pub integrity: Option<u32>,
    directory: Option<String>,
}

impl Guard {
    pub fn new() -> Self {
        Self {
            ancestors: protected_pids(),
            session: session_id(std::process::id()),
            integrity: integrity(unsafe { GetCurrentProcess() }),
            directory: windows_dir(),
        }
    }

    fn is_system(&self, name: &str, process: Option<&Process>, has_window: bool) -> bool {
        system_process(
            name,
            process.and_then(|p| p.session),
            self.session,
            process.map(|p| p.image.as_str()),
            self.directory.as_deref(),
            has_window,
        )
    }

    pub fn process_protected(&self, process: &Process, has_window: bool) -> bool {
        self.is_system(process.name(), Some(process), has_window)
            || process.hard_protected(self.ancestors.as_ref())
    }

    pub fn in_session(&self, process: &Process) -> bool {
        process.session.is_some() && process.session != Some(0) && process.session == self.session
    }

    pub fn window_close_protected(&self, owner: &Process, app: Option<&Process>) -> bool {
        let app_is_protected =
            |app: &Process| !self.in_session(app) || app.hard_protected(self.ancestors.as_ref());
        if owner
            .name()
            .eq_ignore_ascii_case("applicationframehost.exe")
        {
            // Closing a verified packaged app frame leaves its shared host running.
            return !self.is_frame_host(owner) || app.is_none_or(app_is_protected);
        }
        !self.in_session(owner)
            || owner.hard_protected(self.ancestors.as_ref())
            || app.is_some_and(app_is_protected)
    }

    pub fn check_integrity(&self, process: &Process) -> Result<()> {
        const HIGH_INTEGRITY: u32 = 0x3000;
        if self
            .integrity
            .zip(process.integrity())
            .is_none_or(|(own, target)| target > own || target >= HIGH_INTEGRITY)
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }

    pub fn is_frame_host(&self, process: &Process) -> bool {
        self.directory.as_deref().is_some_and(|dir| {
            process.image.to_lowercase() == format!("{dir}\\system32\\applicationframehost.exe")
        }) && !self.known_protected(process.pid)
            && process.critical == Some(false)
            && self.in_session(process)
    }

    pub fn known_protected(&self, pid: u32) -> bool {
        pid <= 4 || self.ancestors.as_ref().is_none_or(|ids| ids.contains(&pid))
    }

    pub fn list(
        &self,
        query: &str,
        show_system: bool,
        offset: usize,
        window_pids: &HashSet<u32>,
        icons: &mut Store,
    ) -> Result<Value> {
        const INSTANCE_CAP: usize = 12;
        const PAGE_CAP: usize = 36;
        let query = fold(query.trim());
        let mut groups = BTreeMap::<String, Group>::new();
        let mut entries = snapshot()?;
        entries.sort_unstable_by_key(|entry| (!window_pids.contains(&entry.pid), entry.pid));
        for entry in entries {
            if entry.name.is_empty() || (!query.is_empty() && !fold(&entry.name).contains(&query)) {
                continue;
            }
            let process = Process::open(entry.pid)
                .ok()
                .filter(|p| p.name().to_lowercase() == entry.name.to_lowercase());
            let has_window = window_pids.contains(&entry.pid);
            let system = self.is_system(&entry.name, process.as_ref(), has_window);
            if system && !show_system {
                continue;
            }
            let protected = system
                || process
                    .as_ref()
                    .is_none_or(|p| p.hard_protected(self.ancestors.as_ref()));
            let group = groups
                .entry(entry.name.to_lowercase())
                .or_insert_with(|| Group {
                    name: entry.name,
                    count: 0,
                    memory: 0,
                    system: true,
                    protected: true,
                    has_window: false,
                    icon: None,
                    instances: Vec::new(),
                });
            group.count += 1;
            group.system &= system;
            group.protected &= protected;
            group.has_window |= has_window;
            if let Some(process) = process {
                group.memory = group.memory.saturating_add(process.memory());
                if group.icon.is_none() {
                    group.icon = Source::process(&process);
                }
                if group.instances.len() < INSTANCE_CAP {
                    group
                        .instances
                        .push(json!({"pid": process.pid, "started": process.started.to_string()}));
                }
            }
        }
        let mut groups = groups.into_values().collect::<Vec<_>>();
        groups.sort_by(|a, b| {
            b.memory
                .cmp(&a.memory)
                .then_with(|| fold(&a.name).cmp(&fold(&b.name)))
        });
        let total = groups.len();
        let page = bounded_rows(groups.into_iter().skip(offset).take(PAGE_CAP).map(|group| json!({
            "name":group.name, "count":group.count, "memoryBytes":group.memory, "system":group.system,
            "protected":group.protected, "hasWindow":group.has_window, "instances":group.instances,
            "iconKey":group.icon.map(|source| icons.issue(source))
        })), PAGE_CAP);
        let next = offset + page.len();
        Ok(json!({"groups": page, "total": total, "nextOffset": (next < total).then_some(next)}))
    }

    pub fn close(&self, target: ProcessTarget<'_>, force: bool) -> Result<CloseWatch> {
        let mut targets = Vec::new();
        match target {
            ProcessTarget::Instance { pid, started } => {
                if self.known_protected(pid) {
                    return Err(Error::Protected);
                }
                let process = Process::open(pid).map_err(|error| {
                    if error == Error::AccessDenied {
                        Error::Protected
                    } else {
                        error
                    }
                })?;
                if process.started != started {
                    return Err(Error::NotFound);
                }
                if !self.in_session(&process) || process.hard_protected(self.ancestors.as_ref()) {
                    return Err(Error::Protected);
                }
                targets.push(process);
            }
            ProcessTarget::Name(name) => {
                if protected_name(name) {
                    return Err(Error::Protected);
                }
                let name = name.to_lowercase();
                let mut found = false;
                for entry in snapshot()?
                    .into_iter()
                    .filter(|entry| entry.name.to_lowercase() == name)
                {
                    found = true;
                    if self.known_protected(entry.pid) {
                        continue;
                    }
                    if let Ok(process) = Process::open(entry.pid) {
                        if process.name().to_lowercase() == name
                            && self.in_session(&process)
                            && !process.hard_protected(self.ancestors.as_ref())
                        {
                            targets.push(process);
                        }
                    }
                }
                if targets.is_empty() {
                    return Err(if found {
                        Error::Protected
                    } else {
                        Error::NotFound
                    });
                }
            }
        }
        let visible_pids = super::app_window_pids(self)?;
        targets.retain(|process| {
            !self.process_protected(process, visible_pids.contains(&process.pid))
        });
        if targets.is_empty() {
            return Err(Error::Protected);
        }
        let mut window_map = HashMap::<u32, Vec<(Hwnd, u32)>>::new();
        if !force {
            let pids = targets.iter().map(|p| p.pid).collect::<HashSet<_>>();
            for window in super::app_windows()? {
                let (hwnd, pid) = (window.hwnd, window.pid);
                if pids.contains(&pid) {
                    window_map.entry(pid).or_default().push((hwnd, pid));
                } else if let Some(app) = window.app_pid.filter(|app| pids.contains(app)) {
                    window_map.entry(app).or_default().push((hwnd, pid));
                }
            }
        }
        let mut sent = false;
        for process in &targets {
            if self.check_integrity(process).is_err() {
                continue;
            }
            if force {
                sent |= self.terminate(process).is_ok();
            } else if let Some(windows) = window_map.get(&process.pid) {
                for &(hwnd, pid) in windows {
                    let result = if pid == process.pid {
                        post_close(hwnd, process)
                    } else {
                        self.close_hosted_window(hwnd, pid, process)
                    };
                    sent |= result.is_ok();
                }
            }
        }
        Ok(CloseWatch::new(targets, force, sent))
    }

    fn terminate(&self, process: &Process) -> Result<()> {
        let handle = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                0,
                process.pid,
            )
        };
        if handle.is_null() {
            return Err(os_error(Error::NotFound));
        }
        let handle = OwnedHandle(handle);
        if creation(handle.0) != Some(process.started) || !process.alive() {
            return Err(Error::NotFound);
        }
        let mut critical = 0;
        if unsafe { IsProcessCritical(handle.0, &mut critical) } == 0 || critical != 0 {
            return Err(Error::Protected);
        }
        if unsafe { TerminateProcess(handle.0, 1) } == 0 {
            return Err(os_error(Error::OperationFailed));
        }
        Ok(())
    }

    fn close_hosted_window(&self, hwnd: Hwnd, pid: u32, app: &Process) -> Result<()> {
        let host = Process::open(pid)?;
        if !self.is_frame_host(&host) {
            return Err(Error::Protected);
        }
        self.check_integrity(&host)?;
        if !app.alive() || super::hosted_process(hwnd, pid) != Some(app.pid) {
            return Err(Error::WindowGone);
        }
        post_close(hwnd, &host)
    }
}

pub struct CloseWatch {
    targets: Vec<Process>,
    force: bool,
    deadline: std::time::Instant,
}

impl CloseWatch {
    pub fn new(targets: Vec<Process>, force: bool, sent: bool) -> Self {
        let delay = std::time::Duration::from_millis(if sent { 2500 } else { 0 });
        Self {
            targets,
            force,
            deadline: std::time::Instant::now() + delay,
        }
    }

    pub fn poll(&self) -> Option<Value> {
        let remaining = self
            .targets
            .iter()
            .filter(|process| process.alive())
            .count();
        close_outcome(
            self.targets.len(),
            remaining,
            self.force,
            std::time::Instant::now() >= self.deadline,
        )
    }
}

fn close_outcome(requested: usize, remaining: usize, force: bool, expired: bool) -> Option<Value> {
    (remaining == 0 || expired)
        .then(|| json!({"requested":requested,"remaining":remaining,"force":force}))
}

pub fn post_close(hwnd: Hwnd, process: &Process) -> Result<()> {
    if !process.alive() || owner_pid(hwnd) != process.pid || !super::eligible_window(hwnd) {
        return Err(Error::WindowGone);
    }
    if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
        return Err(os_error(Error::OperationFailed));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_reports_live_targets_after_the_grace_period() {
        assert_eq!(close_outcome(12, 9, false, false), None);
        assert_eq!(
            close_outcome(12, 9, false, true),
            Some(json!({"requested":12,"remaining":9,"force":false}))
        );
        assert_eq!(
            close_outcome(12, 0, false, false),
            Some(json!({"requested":12,"remaining":0,"force":false}))
        );
        assert_eq!(
            close_outcome(12, 2, true, true),
            Some(json!({"requested":12,"remaining":2,"force":true}))
        );
    }

    #[test]
    fn close_watch_can_report_a_live_process_without_a_sent_message() {
        let current = Process::open(std::process::id()).unwrap();
        let watch = CloseWatch::new(vec![current], false, false);
        assert_eq!(
            watch.poll(),
            Some(json!({"requested":1,"remaining":1,"force":false}))
        );
    }

    #[test]
    fn system_classification_uses_session_path_and_open_status() {
        let dir = Some(r"c:\windows");
        let app = Some(r"C:\Program Files\Tool\tool.exe");
        assert!(system_process(
            "svchost.exe",
            Some(2),
            Some(2),
            app,
            dir,
            true
        ));
        assert!(system_process(
            "ShellHost.exe",
            Some(2),
            Some(2),
            app,
            dir,
            true
        ));
        assert!(system_process("tool.exe", Some(0), Some(2), app, dir, true));
        assert!(system_process("tool.exe", Some(3), Some(2), app, dir, true));
        assert!(system_process(
            "tool.exe",
            Some(2),
            Some(2),
            None,
            dir,
            true
        ));
        assert!(system_process(
            "tool.exe",
            Some(2),
            Some(2),
            Some(r"C:\Windows\tool.exe"),
            dir,
            false,
        ));
        assert!(!system_process(
            "tool.exe",
            Some(2),
            Some(2),
            Some(r"C:\WindowsExtra\tool.exe"),
            dir,
            false,
        ));
        assert!(!system_process(
            "PowerToys.exe",
            Some(2),
            Some(2),
            app,
            dir,
            false
        ));
    }

    #[test]
    fn windows_accessories_with_app_windows_are_user_processes() {
        let dir = Some(r"c:\windows");
        let ancestors = HashSet::new();
        for (name, image) in [
            ("charmap.exe", r"C:\Windows\System32\charmap.exe"),
            (
                "powershell.exe",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            ),
        ] {
            assert!(!system_process(
                name,
                Some(2),
                Some(2),
                Some(image),
                dir,
                true
            ));
            assert!(system_process(
                name,
                Some(2),
                Some(2),
                Some(image),
                dir,
                false
            ));
            assert!(!hard_protected(name, 100, Some(&ancestors), Some(false)));
        }
    }

    #[test]
    fn hard_protection_includes_ancestry_critical_status_and_shell() {
        let ancestors = HashSet::from([50, 51]);
        let ids = Some(&ancestors);
        assert!(hard_protected("explorer.EXE", 10, ids, Some(false)));
        assert!(hard_protected(
            "ApplicationFrameHost.exe",
            10,
            ids,
            Some(false)
        ));
        assert!(hard_protected(
            "ShellExperienceHost.exe",
            10,
            ids,
            Some(false)
        ));
        assert!(hard_protected("rc-hub.exe", 50, ids, Some(false)));
        assert!(hard_protected("plugin.exe", 51, ids, Some(false)));
        assert!(hard_protected("tool.exe", 10, ids, Some(true)));
        assert!(hard_protected("tool.exe", 10, ids, None));
        assert!(hard_protected("tool.exe", 10, None, Some(false)));
        assert!(!hard_protected("tool.exe", 10, ids, Some(false)));
    }
}
