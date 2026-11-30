mod ffi;
mod icons;
mod installed;
mod processes;
mod shell;

use crate::protocol::{bounded_rows, Action, Error, LaunchTarget, ProcessTarget, Result};
use ffi::*;
pub use processes::CloseWatch;
use processes::{Guard, Process};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::thread;
use std::time::{Duration, Instant};

pub struct Platform {
    guard: Guard,
    apps: installed::Launcher,
    icons: icons::Store,
}

impl Platform {
    pub fn new() -> Self {
        Self {
            guard: Guard::new(),
            apps: installed::Launcher::new(),
            icons: icons::Store::new(),
        }
    }

    pub fn windows(&mut self) -> Result<Value> {
        let windows = app_windows()?;
        let active = unsafe { GetForegroundWindow() };
        let total = windows.len();
        let names = processes::snapshot()
            .ok()
            .into_iter()
            .flatten()
            .map(|entry| (entry.pid, entry.name))
            .collect::<HashMap<_, _>>();
        let mut rows = windows
            .into_iter()
            .map(|window| {
                let (state, foreground) = unsafe {
                    presentation(
                        IsIconic(window.hwnd) != 0,
                        IsZoomed(window.hwnd) != 0,
                        window.hwnd == active,
                    )
                };
                let owner = Process::open(window.pid).ok();
                let app = window
                    .app_pid
                    .filter(|_| owner.as_ref().is_some_and(|p| self.guard.is_frame_host(p)))
                    .and_then(|pid| Process::open(pid).ok());
                let target = app.as_ref().or(owner.as_ref());
                let (process, process_pid, started) = target.map_or(
                    (
                        names.get(&window.pid).map_or("", String::as_str),
                        window.pid,
                        None,
                    ),
                    |p| (p.name(), p.pid, Some(p.started.to_string())),
                );
                let close_protected = owner
                    .as_ref()
                    .is_none_or(|p| self.guard.window_close_protected(p, app.as_ref()));
                let force_protected = target.is_none_or(|p| self.guard.process_protected(p, true));
                let icon = target
                    .and_then(|target| icons::Source::window(window.hwnd, window.pid, target));
                let row = json!({
                    "id":(window.hwnd as usize).to_string(), "pid":window.pid, "process":process,
                    "title":window.title, "state":state, "foreground":foreground,
                    "processPid":process_pid, "started":started, "closeProtected":close_protected,
                    "forceProtected":force_protected
                });
                (process.to_lowercase(), window.hwnd as usize, row, icon)
            })
            .collect::<Vec<_>>();
        // Choose the same rows at the response limit when the Z order changes.
        rows.sort_unstable_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        let rows = bounded_rows(
            rows.into_iter().map(|(_, _, mut row, icon)| {
                row["iconKey"] = json!(icon.map(|source| self.icons.issue(source)));
                row
            }),
            96,
        );
        Ok(json!({"truncated":rows.len() < total,"windows":rows}))
    }

    pub fn window_action(&self, id: usize, pid: u32, action: Action) -> Result<Option<CloseWatch>> {
        let hwnd = id as Hwnd;
        if owner_pid(hwnd) != pid || !eligible_window(hwnd) {
            return Err(Error::WindowGone);
        }
        if action == Action::Close && self.guard.known_protected(pid) {
            return Err(Error::Protected);
        }
        let process = Process::open(pid).map_err(|error| {
            if error == Error::NotFound {
                Error::WindowGone
            } else {
                error
            }
        })?;
        if !self.guard.in_session(&process) {
            return Err(Error::AccessDenied);
        }
        self.guard.check_integrity(&process)?;
        let app = if self.guard.is_frame_host(&process) {
            if let Some(app_pid) = hosted_process(hwnd, pid) {
                let app = Process::open(app_pid).map_err(|_| Error::AccessDenied)?;
                self.guard.check_integrity(&app)?;
                Some(app)
            } else {
                None
            }
        } else {
            None
        };
        if !process.alive() || owner_pid(hwnd) != pid {
            return Err(Error::WindowGone);
        }
        unsafe { SetLastError(0) };
        match action {
            Action::Close => {
                if self.guard.window_close_protected(&process, app.as_ref()) {
                    return Err(Error::Protected);
                }
                if app
                    .as_ref()
                    .is_some_and(|app| !app.alive() || hosted_process(hwnd, pid) != Some(app.pid))
                {
                    return Err(Error::WindowGone);
                }
                processes::post_close(hwnd, &process)?;
                return Ok(Some(CloseWatch::new(
                    vec![app.unwrap_or(process)],
                    false,
                    true,
                )));
            }
            Action::Focus => focus_window(hwnd, &process)?,
            Action::Back => send_to_back(hwnd, &process, &self.guard)?,
            Action::Minimize | Action::Maximize | Action::Restore => {
                let show = match action {
                    Action::Minimize => SW_SHOWMINNOACTIVE,
                    Action::Maximize => SW_SHOWMAXIMIZED,
                    _ => SW_RESTORE,
                };
                if unsafe { ShowWindowAsync(hwnd, show) } == 0 {
                    return Err(action_error(hwnd, pid));
                }
            }
        }
        Ok(None)
    }

    pub fn processes(&mut self, query: &str, show_system: bool, offset: usize) -> Result<Value> {
        let window_pids = app_window_pids(&self.guard)?;
        self.guard
            .list(query, show_system, offset, &window_pids, &mut self.icons)
    }

    pub fn process_close(&self, target: ProcessTarget<'_>, force: bool) -> Result<CloseWatch> {
        self.guard.close(target, force)
    }

    pub fn search(&mut self, query: &str) -> Result<Value> {
        self.apps.search(query, &mut self.icons)
    }

    pub fn icons(&mut self, keys: Vec<&str>) -> Value {
        self.icons.batch(keys)
    }

    pub fn launch(&mut self, target: LaunchTarget<'_>) -> Result<Value> {
        self.apps.launch(target)
    }
}

pub fn clear_stdio_inheritance() {
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for which in [-10i32, -11, -12] {
        let handle = unsafe { GetStdHandle(which as u32) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

struct AppWindow {
    hwnd: Hwnd,
    pid: u32,
    app_pid: Option<u32>,
    title: String,
}

fn app_windows() -> Result<Vec<AppWindow>> {
    let mut result = Vec::new();
    for hwnd in ffi::windows().ok_or(Error::OperationFailed)? {
        if !eligible_window(hwnd) {
            continue;
        }
        let pid = owner_pid(hwnd);
        if pid != 0 && pid != std::process::id() {
            let title = title(hwnd);
            if !title.trim().is_empty() {
                result.push(AppWindow {
                    hwnd,
                    pid,
                    app_pid: hosted_process(hwnd, pid),
                    title,
                });
            }
        }
    }
    Ok(result)
}

fn app_window_pids(guard: &Guard) -> Result<HashSet<u32>> {
    let mut pids = HashSet::new();
    for window in app_windows()? {
        if owner_pid(window.hwnd) != window.pid {
            continue;
        }
        pids.insert(window.pid);
        if let Some(app) = window.app_pid {
            if Process::open(window.pid).is_ok_and(|owner| guard.is_frame_host(&owner)) {
                pids.insert(app);
            }
        }
    }
    Ok(pids)
}

pub fn hosted_process(hwnd: Hwnd, pid: u32) -> Option<u32> {
    if class_name(hwnd) != "ApplicationFrameWindow" {
        return None;
    }
    core_window_pid(hwnd, pid)
}

fn eligible_window(hwnd: Hwnd) -> bool {
    if unsafe {
        IsWindowVisible(hwnd) == 0
            || GetAncestor(hwnd, GA_ROOT) != hwnd
            || hwnd == GetShellWindow()
            || hwnd == GetDesktopWindow()
    } {
        return false;
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if style & WS_EX_TOOLWINDOW != 0 {
        return false;
    }
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
    if !owner.is_null() && style & WS_EX_APPWINDOW == 0 && unsafe { IsWindowVisible(owner) } != 0 {
        return false;
    }
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    cloaked == 0
        && !matches!(
            class_name(hwnd).as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "MultitaskingViewFrame"
        )
}

fn title(hwnd: Hwnd) -> String {
    let mut title = [0; 257];
    unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
    narrow(&title)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn presentation(minimized: bool, maximized: bool, active: bool) -> (&'static str, bool) {
    if minimized {
        ("minimized", false)
    } else if maximized {
        ("maximized", active)
    } else {
        ("normal", active)
    }
}

fn action_error(hwnd: Hwnd, pid: u32) -> Error {
    let error = unsafe { GetLastError() };
    if owner_pid(hwnd) != pid {
        Error::WindowGone
    } else if error == ERROR_ACCESS_DENIED {
        Error::AccessDenied
    } else {
        Error::OperationFailed
    }
}

fn focus_window(hwnd: Hwnd, process: &Process) -> Result<()> {
    let minimized = unsafe { IsIconic(hwnd) != 0 };
    let maximized = unsafe { IsZoomed(hwnd) != 0 } && !minimized;
    if minimized {
        unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
        if wait_for_window(hwnd, process, 250, || is_foreground(hwnd, maximized))? {
            return Ok(());
        }
    }

    unsafe { SetForegroundWindow(hwnd) };
    if wait_for_window(hwnd, process, 120, || is_foreground(hwnd, maximized))? {
        return Ok(());
    }

    // Request activation on the window's own input queue.
    let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
    unsafe { SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, flags) };
    if wait_for_window(hwnd, process, 120, || is_foreground(hwnd, maximized))? {
        return Ok(());
    }
    unsafe { ShowWindowAsync(hwnd, SW_SHOW) };
    if wait_for_window(hwnd, process, 120, || is_foreground(hwnd, maximized))? {
        return Ok(());
    }

    // Repeat the working minimize/restore path for a window that is already
    // visible. Queue the restore even if the minimize confirmation times out.
    let responsive = responds(hwnd, 150);
    if wait_for_window(hwnd, process, 0, || is_foreground(hwnd, maximized))? {
        return Ok(());
    }
    if responsive {
        let restore = if maximized {
            SW_SHOWMAXIMIZED
        } else {
            SW_RESTORE
        };
        if unsafe { IsIconic(hwnd) == 0 && ShowWindowAsync(hwnd, SW_SHOWMINNOACTIVE) != 0 } {
            wait_for_window(hwnd, process, 300, || unsafe { IsIconic(hwnd) != 0 })?;
        }
        unsafe { ShowWindowAsync(hwnd, restore) };
        if wait_for_window(hwnd, process, 300, || is_foreground(hwnd, maximized))? {
            return Ok(());
        }
        unsafe { SetForegroundWindow(hwnd) };
        if wait_for_window(hwnd, process, 120, || is_foreground(hwnd, maximized))? {
            return Ok(());
        }
    }
    Err(Error::FocusBlocked)
}

fn is_foreground(hwnd: Hwnd, maximized: bool) -> bool {
    unsafe {
        GetForegroundWindow() == hwnd && IsIconic(hwnd) == 0 && (!maximized || IsZoomed(hwnd) != 0)
    }
}

fn wait_for_window(
    hwnd: Hwnd,
    process: &Process,
    milliseconds: u64,
    satisfied: impl Fn() -> bool,
) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(milliseconds);
    loop {
        if !process.alive() || owner_pid(hwnd) != process.pid {
            return Err(Error::WindowGone);
        }
        if satisfied() {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        thread::sleep(remaining.min(Duration::from_millis(15)));
    }
}

fn send_to_back(hwnd: Hwnd, process: &Process, guard: &Guard) -> Result<()> {
    let maximized = unsafe { IsIconic(hwnd) == 0 && IsZoomed(hwnd) != 0 };
    let finished = || window_is_in_background(hwnd, maximized);
    lower_window(hwnd, 0);
    if wait_for_window(hwnd, process, 120, finished)? {
        return Ok(());
    }

    // Use the same activation escalation as Bring to front for the next
    // accessible app window. A minimized window is left in the taskbar.
    if unsafe { GetForegroundWindow() == hwnd } {
        let owner = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        if let Some((next, next_process)) =
            app_windows().ok().into_iter().flatten().find_map(|window| {
                if window.hwnd == hwnd
                    || unsafe {
                        IsIconic(window.hwnd) != 0
                            || GetAncestor(window.hwnd, GA_ROOTOWNER) == owner
                    }
                {
                    return None;
                }
                let next_process = Process::open(window.pid).ok()?;
                (guard.in_session(&next_process) && guard.check_integrity(&next_process).is_ok())
                    .then_some((window.hwnd, next_process))
            })
        {
            if wait_for_window(hwnd, process, 0, finished)? {
                return Ok(());
            }
            if unsafe { GetForegroundWindow() == hwnd && IsIconic(next) == 0 }
                && eligible_window(next)
                && next_process.alive()
                && owner_pid(next) == next_process.pid
            {
                let _ = focus_window(next, &next_process);
            }
            if wait_for_window(hwnd, process, 0, finished)? {
                return Ok(());
            }
            lower_window(hwnd, 0);
            if wait_for_window(hwnd, process, 120, finished)? {
                return Ok(());
            }
        }
    }

    if wait_for_window(hwnd, process, 0, finished)? {
        return Ok(());
    }

    if !maximized {
        if unsafe { IsIconic(hwnd) == 0 && ShowWindowAsync(hwnd, SW_MINIMIZE) != 0 } {
            wait_for_window(hwnd, process, 300, || unsafe {
                IsIconic(hwnd) != 0 && GetForegroundWindow() != hwnd
            })?;
        }
        // Queue the restore even if the minimize confirmation timed out.
        unsafe { ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE) };
        lower_window(hwnd, 0);
        if wait_for_window(hwnd, process, 300, finished)? {
            return Ok(());
        }
    }

    // Hiding also relinquishes foreground when the shell is the only fallback.
    // It preserves maximized placement, which SW_SHOWNOACTIVATE can reset.
    // Keep a pending non-activating restore intact if the window is still iconic.
    if unsafe { IsIconic(hwnd) == 0 && ShowWindowAsync(hwnd, SW_HIDE) != 0 } {
        wait_for_window(hwnd, process, 300, || unsafe {
            IsWindowVisible(hwnd) == 0 && GetForegroundWindow() != hwnd
        })?;
        let sent = lower_window(hwnd, SWP_SHOWWINDOW);
        if sent && wait_for_window(hwnd, process, 300, finished)? {
            return Ok(());
        }
        if !sent || unsafe { IsWindowVisible(hwnd) == 0 } {
            unsafe { ShowWindowAsync(hwnd, SW_SHOWNA) };
            lower_window(hwnd, 0);
        }
    }
    if wait_for_window(hwnd, process, 300, finished)? {
        Ok(())
    } else {
        Err(Error::FocusBlocked)
    }
}

fn lower_window(hwnd: Hwnd, extra_flags: u32) -> bool {
    let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
    unsafe { SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, flags | extra_flags) != 0 }
}

fn window_is_in_background(hwnd: Hwnd, keep_maximized: bool) -> bool {
    if !background_state(
        unsafe { IsWindowVisible(hwnd) != 0 },
        unsafe { IsIconic(hwnd) != 0 },
        unsafe { GetForegroundWindow() == hwnd },
        unsafe { IsZoomed(hwnd) != 0 },
        keep_maximized,
    ) {
        return false;
    }
    let owner = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
    // Owned windows must stay above their owner. Other app windows should be above the target.
    ffi::windows().is_some_and(|ordered| {
        is_behind_apps(&ordered, hwnd, |other| {
            (unsafe { IsIconic(other) == 0 && GetAncestor(other, GA_ROOTOWNER) != owner })
                && eligible_window(other)
        })
    })
}

fn background_state(
    visible: bool,
    iconic: bool,
    foreground: bool,
    maximized: bool,
    keep_maximized: bool,
) -> bool {
    visible && !iconic && !foreground && (!keep_maximized || maximized)
}

fn is_behind_apps(ordered: &[Hwnd], hwnd: Hwnd, is_other_app: impl Fn(Hwnd) -> bool) -> bool {
    ordered
        .iter()
        .position(|&window| window == hwnd)
        .is_some_and(|index| !ordered[index + 1..].iter().copied().any(is_other_app))
}

#[cfg(test)]
mod tests {
    use super::{background_state, is_behind_apps, presentation, Hwnd};

    #[test]
    fn minimized_windows_never_report_foreground() {
        assert_eq!(presentation(true, false, true), ("minimized", false));
        assert_eq!(presentation(true, true, true), ("minimized", false));
        assert_eq!(presentation(false, true, true), ("maximized", true));
        assert_eq!(presentation(false, false, false), ("normal", false));
    }

    #[test]
    fn back_requires_a_visible_restored_window_out_of_foreground() {
        assert!(background_state(true, false, false, false, false));
        assert!(background_state(true, false, false, true, true));
        assert!(!background_state(false, false, false, true, true));
        assert!(!background_state(true, true, false, false, false));
        assert!(!background_state(true, false, true, false, false));
        assert!(!background_state(true, false, false, false, true));
    }

    #[test]
    fn back_checks_z_order_even_with_no_other_app() {
        let target = 1usize as Hwnd;
        let other_app = 2usize as Hwnd;
        let shell = 3usize as Hwnd;
        let is_other_app = |hwnd| hwnd == other_app;
        assert!(is_behind_apps(
            &[other_app, target, shell],
            target,
            is_other_app
        ));
        assert!(!is_behind_apps(
            &[target, other_app, shell],
            target,
            is_other_app
        ));
        assert!(is_behind_apps(&[target, shell], target, is_other_app));
        assert!(!is_behind_apps(&[shell], target, is_other_app));
    }
}
