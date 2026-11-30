use super::{ffi::*, installed::local_drive, processes::Process, shell};
use crate::protocol::icon_result;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;
use std::ptr::null_mut;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CACHE_SIZE: usize = 512;
const QUEUE_SIZE: usize = 32;
const WORKERS: usize = 2;
const WAIT: Duration = Duration::from_secs(3);
const SIDE: usize = 32;
const PIXELS: usize = SIDE * SIDE * 4;
const MAX_SOURCE_BYTES: usize = 4096;
const MAX_URL_BYTES: usize = 8192;

#[derive(Clone, Hash, PartialEq, Eq)]
pub enum Source {
    Image {
        path: String,
        package: Option<String>,
    },
    Shortcut(String),
    Package(String),
    Window {
        hwnd: usize,
        pid: u32,
        started: u64,
        image: String,
    },
}

impl Source {
    pub fn shortcut(path: &str) -> Option<Self> {
        (path.len() <= MAX_SOURCE_BYTES).then(|| Self::Shortcut(path.into()))
    }

    pub fn process(process: &Process) -> Option<Self> {
        (process.image.len() <= MAX_SOURCE_BYTES).then(|| Self::Image {
            path: process.image.clone(),
            package: process.application_id(),
        })
    }

    pub fn window(hwnd: Hwnd, owner: u32, app: &Process) -> Option<Self> {
        let image = Self::process(app)?;
        if owner != app.pid
            || matches!(
                &image,
                Self::Image {
                    package: Some(_),
                    ..
                }
            )
        {
            return Some(image);
        }
        Some(Self::Window {
            hwnd: hwnd as usize,
            pid: owner,
            started: app.started,
            image: app.image.clone(),
        })
    }

    fn extract(&self) -> Option<String> {
        let icon = match self {
            Self::Image { path, package } => package
                .as_deref()
                .and_then(package_icon)
                .or_else(|| file_icon(path)),
            Self::Shortcut(path) => shortcut_icon(path),
            Self::Package(id) => package_icon(id),
            Self::Window {
                hwnd,
                pid,
                started,
                image,
            } => window_icon(*hwnd as Hwnd, *pid, *started).or_else(|| file_icon(image)),
        }?;
        let rgba = icon_pixels(&icon)?;
        encode(&rgba)
    }
}

struct Job {
    key: String,
    source: Source,
    deadline: Instant,
}

type Completed = (String, Instant, Option<String>);

enum State {
    Idle,
    Waiting { deadline: Instant, queued: bool },
    Ready(Option<String>),
}

struct Entry {
    source: Source,
    touched: u64,
    state: State,
}

pub struct Store {
    entries: HashMap<String, Entry>,
    hasher: RandomState,
    clock: u64,
    jobs: mpsc::SyncSender<Job>,
    completed: mpsc::Receiver<Completed>,
}

impl Store {
    pub fn new() -> Self {
        let (jobs, worker_jobs) = mpsc::sync_channel::<Job>(QUEUE_SIZE);
        let (results, completed) = mpsc::sync_channel(QUEUE_SIZE + WORKERS);
        let worker_jobs = Arc::new(Mutex::new(worker_jobs));
        for i in 0..WORKERS {
            let jobs = Arc::clone(&worker_jobs);
            let results = results.clone();
            let _ = thread::Builder::new()
                .name(format!("apps-icon-{i}"))
                .spawn(move || {
                    let Ok(_apartment) = shell::Apartment::new() else {
                        return;
                    };
                    loop {
                        let job = jobs.lock().expect("icon job queue").recv();
                        let Ok(job) = job else { break };
                        let image = (Instant::now() < job.deadline)
                            .then(|| job.source.extract())
                            .flatten()
                            .filter(|_| Instant::now() < job.deadline);
                        if results.send((job.key, job.deadline, image)).is_err() {
                            break;
                        }
                    }
                });
        }
        Self {
            entries: HashMap::new(),
            hasher: RandomState::new(),
            clock: 0,
            jobs,
            completed,
        }
    }

    pub fn issue(&mut self, source: Source) -> String {
        let a = self.hasher.hash_one((0u8, &source));
        let b = self.hasher.hash_one((1u8, &source));
        let key = format!("{a:016x}{b:016x}");
        self.clock += 1;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.touched = self.clock;
        } else {
            if self.entries.len() >= CACHE_SIZE {
                if let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.touched)
                    .map(|(key, _)| key.clone())
                {
                    self.entries.remove(&oldest);
                }
            }
            self.entries.insert(
                key.clone(),
                Entry {
                    source,
                    touched: self.clock,
                    state: State::Idle,
                },
            );
        }
        key
    }

    pub fn batch(&mut self, keys: Vec<&str>) -> Value {
        // Keep the protocol thread independent of file and Shell calls.
        for _ in 0..QUEUE_SIZE + WORKERS {
            let Ok((key, deadline, image)) = self.completed.try_recv() else {
                break;
            };
            if let Some(entry) = self.entries.get_mut(&key) {
                if matches!(entry.state, State::Waiting { deadline: current, .. } if current == deadline)
                {
                    entry.state = State::Ready(image);
                }
            }
        }
        let now = Instant::now();
        for &key in &keys {
            let Some(entry) = self.entries.get_mut(key) else {
                continue;
            };
            self.clock += 1;
            entry.touched = self.clock;
            if matches!(entry.state, State::Idle) {
                entry.state = State::Waiting {
                    deadline: now + WAIT,
                    queued: false,
                };
            }
            if let State::Waiting {
                deadline,
                ref mut queued,
            } = entry.state
            {
                if now >= deadline {
                    entry.state = State::Ready(None);
                } else if !*queued {
                    let job = Job {
                        key: key.into(),
                        source: entry.source.clone(),
                        deadline,
                    };
                    match self.jobs.try_send(job) {
                        Ok(()) => *queued = true,
                        Err(mpsc::TrySendError::Full(_)) => {}
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            entry.state = State::Ready(None)
                        }
                    }
                }
            }
        }
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for key in keys {
            match self.entries.get(key).map(|entry| &entry.state) {
                Some(State::Ready(Some(image))) => ready.push((key, image.as_str())),
                Some(State::Waiting { .. }) => pending.push(key),
                _ => {}
            }
        }
        icon_result(ready, pending)
    }
}

struct Icon(Handle);

impl Icon {
    fn owned(handle: Handle) -> Option<Self> {
        (!handle.is_null()).then(|| Self(handle))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.0) };
    }
}

fn package_icon(id: &str) -> Option<Icon> {
    Icon::owned(shell::file_icon(&format!(r"shell:AppsFolder\{id}")))
}

fn file_icon(path: &str) -> Option<Icon> {
    if local_drive(path) {
        Icon::owned(shell::file_icon(path))
    } else {
        None
    }
}

fn shortcut_icon(path: &str) -> Option<Icon> {
    let link = shell::Shortcut::open(&local_icon_path(path)?)?;
    link.icon_location()
        .and_then(|(path, index)| resource_icon(path, index))
        .or_else(|| resource_icon(link.target()?, 0))
}

fn resource_icon(path: String, index: i32) -> Option<Icon> {
    let path = if path.contains('%') {
        let source = wide(path);
        let mut expanded = [0; MAX_SOURCE_BYTES];
        let length = unsafe {
            ExpandEnvironmentStringsW(
                source.as_ptr(),
                expanded.as_mut_ptr(),
                expanded.len() as u32,
            )
        } as usize;
        if length == 0 || length > expanded.len() {
            return None;
        }
        String::from_utf16(&expanded[..length - 1]).ok()?
    } else {
        path
    };
    Icon::owned(shell::resource_icon(&local_icon_path(&path)?, index))
}

fn local_icon_path(path: &str) -> Option<String> {
    if path.len() > MAX_SOURCE_BYTES || !local_drive(path) {
        return None;
    }
    // Check again after resolving reparse points, which can lead to a remote path.
    let canonical = std::fs::canonicalize(path).ok()?;
    let path = canonical.to_str()?;
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    (path.len() <= MAX_SOURCE_BYTES && local_drive(path)).then(|| path.to_owned())
}

fn window_icon(hwnd: Hwnd, pid: u32, started: u64) -> Option<Icon> {
    const WM_GETICON: u32 = 0x7f;
    const SMTO_ABORTIFHUNG: u32 = 2;
    const SMTO_ERRORONEXIT: u32 = 0x20;
    let process = Process::open(pid).ok()?;
    if process.started != started || owner_pid(hwnd) != pid {
        return None;
    }
    for kind in [1, 2, 0] {
        let mut icon = 0;
        let sent = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                kind,
                0,
                SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                60,
                &mut icon,
            )
        };
        if !process.alive() || owner_pid(hwnd) != pid {
            return None;
        }
        if sent == 0 {
            break;
        }
        if icon != 0 {
            if let Some(icon) = Icon::owned(unsafe { CopyIcon(icon as Handle) }) {
                return Some(icon);
            }
        }
    }
    for index in [-14, -34] {
        // GCLP_HICON, GCLP_HICONSM
        let icon = unsafe { GetClassLongPtrW(hwnd, index) };
        if icon != 0 {
            if let Some(icon) = Icon::owned(unsafe { CopyIcon(icon as Handle) }) {
                return Some(icon);
            }
        }
    }
    None
}

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    remaining: [u32; 7], // Six BITMAPINFOHEADER fields and one RGBQUAD.
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut Handle,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn GdiFlush() -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CopyIcon(icon: Handle) -> Handle;
    fn DestroyIcon(icon: Handle) -> i32;
    fn GetClassLongPtrW(hwnd: Hwnd, index: i32) -> usize;
    fn DrawIconEx(
        dc: Handle,
        x: i32,
        y: i32,
        icon: Handle,
        width: i32,
        height: i32,
        step: u32,
        brush: Handle,
        flags: u32,
    ) -> i32;
}

fn icon_pixels(icon: &Icon) -> Option<[u8; PIXELS]> {
    const DI_NORMAL: u32 = 3;
    let side = SIDE as i32;
    let info = BitmapInfo {
        size: 40,
        width: side,
        height: -side,
        planes: 1,
        bits: 32,
        remaining: [0; 7],
    };
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, null_mut(), 0);
        let result = if bitmap.is_null() || bits.is_null() {
            None
        } else {
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() {
                None
            } else {
                let draw = |background| {
                    std::ptr::write_bytes(bits.cast::<u8>(), background, PIXELS);
                    let drawn = DrawIconEx(dc, 0, 0, icon.0, side, side, 0, null_mut(), DI_NORMAL);
                    GdiFlush();
                    (drawn != 0).then(|| bits.cast::<[u8; PIXELS]>().read())
                };
                let pair = draw(0).zip(draw(255));
                SelectObject(dc, previous);
                pair.map(|(black, white)| rgba_from_backgrounds(&black, &white))
            }
        };
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
        result
    }
}

fn rgba_from_backgrounds(black: &[u8; PIXELS], white: &[u8; PIXELS]) -> [u8; PIXELS] {
    let mut rgba = [0; PIXELS];
    // The two composites recover opacity for both alpha icons and legacy masks.
    for ((dst, black), white) in rgba
        .chunks_exact_mut(4)
        .zip(black.chunks_exact(4))
        .zip(white.chunks_exact(4))
    {
        let light: u16 = (0..3)
            .map(|i| u16::from(white[i].saturating_sub(black[i])))
            .sum();
        let alpha = 255 - (light + 1) / 3;
        if alpha != 0 {
            for i in 0..3 {
                dst[i] = ((u16::from(black[2 - i]) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
            dst[3] = alpha as u8;
        }
    }
    rgba
}

fn encode(rgba: &[u8; PIXELS]) -> Option<String> {
    if rgba.chunks_exact(4).all(|pixel| pixel[3] == 0) {
        return None;
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, SIDE as u32, SIDE as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(rgba).ok()?;
    writer.finish().ok()?;
    let url = format!("data:image/png;base64,{}", STANDARD.encode(bytes));
    (url.len() <= MAX_URL_BYTES).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn shortcut_icon_resources_are_local_and_support_environment_paths() {
        assert!(resource_icon(r"\\server\share\icon.ico".into(), 0).is_none());
        assert!(resource_icon(r"\\?\C:\Windows\explorer.exe".into(), 0).is_none());
        assert!(resource_icon(r"..\icon.ico".into(), 0).is_none());
        let icon = resource_icon(r"%SystemRoot%\explorer.exe".into(), 0).unwrap();
        assert!(icon_pixels(&icon)
            .and_then(|pixels| encode(&pixels))
            .is_some());
    }

    #[test]
    fn png_keeps_transparency_and_straight_rgba() {
        let mut black = [0; PIXELS];
        let mut white = [255; PIXELS];
        black[4..12].copy_from_slice(&[30, 20, 10, 0, 64, 32, 128, 0]);
        white[4..12].copy_from_slice(&[30, 20, 10, 0, 191, 159, 255, 0]);
        let rgba = rgba_from_backgrounds(&black, &white);
        assert_eq!(
            &rgba[..12],
            &[0, 0, 0, 0, 10, 20, 30, 255, 255, 64, 128, 128]
        );
        assert!(encode(&[0; PIXELS]).is_none());
        let url = encode(&rgba).unwrap();
        let bytes = STANDARD
            .decode(url.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let mut decoder = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut pixels = [0; PIXELS];
        let info = decoder.next_frame(&mut pixels).unwrap();
        assert_eq!(
            (info.width, info.height, info.color_type),
            (32, 32, png::ColorType::Rgba)
        );
        assert_eq!(pixels, rgba);
    }
}
