use super::{ffi::*, icons, shell};
use crate::protocol::{
    absolute_local_syntax, bounded_rows, fold, valid_target, Error, LaunchTarget, Result,
};
use serde_json::{json, Value};
use std::collections::{hash_map::RandomState, HashMap, HashSet};
use std::fs;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(60);
const INDEX_WAIT: Duration = Duration::from_secs(5);
const LAUNCH_WAIT: Duration = Duration::from_secs(5);
const SCAN_LIMIT: usize = 8192;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Location {
    Shortcut(PathBuf),
    Package(String),
}

impl Location {
    fn kind(&self) -> &'static str {
        match self {
            Self::Shortcut(_) => "shortcut",
            Self::Package(_) => "packaged",
        }
    }
}

struct Record {
    name: String,
    location: Location,
    aliases: Vec<String>,
    shortcut_app_id: Option<String>,
}

struct App {
    id: String,
    name: String,
    folded: String,
    folded_aliases: Vec<String>,
    location: Location,
}

pub struct Launcher {
    index: Vec<App>,
    refreshed: Option<Instant>,
    id_prefix: u64,
    next_id: u64,
    scan: Option<Receiver<Result<Vec<Record>>>>,
    active_launch: Option<Receiver<Result<()>>>,
}

impl Launcher {
    pub fn new() -> Self {
        Self {
            index: Vec::new(),
            refreshed: None,
            id_prefix: RandomState::new().hash_one(0u8),
            next_id: 1,
            scan: None,
            active_launch: None,
        }
    }

    pub fn search(&mut self, query: &str, icons: &mut icons::Store) -> Result<Value> {
        self.ensure_index()?;
        let query = fold(query.trim());
        let mut matches = self
            .index
            .iter()
            .filter_map(|app| {
                std::iter::once(&app.folded)
                    .chain(&app.folded_aliases)
                    .filter_map(|name| match_rank(name, &query))
                    .min()
                    .map(|rank| (rank, app))
            })
            .collect::<Vec<_>>();
        matches.sort_by(|(rank_a, a), (rank_b, b)| {
            rank_a
                .cmp(rank_b)
                .then_with(|| {
                    if query.is_empty() {
                        std::cmp::Ordering::Equal
                    } else {
                        a.folded.len().cmp(&b.folded.len())
                    }
                })
                .then_with(|| a.folded.cmp(&b.folded))
                .then_with(|| a.id.cmp(&b.id))
        });
        let total = matches.len();
        let rows = bounded_rows(
            matches.into_iter().map(|(_, app)| {
                let source = match &app.location {
                    Location::Shortcut(path) => path.to_str().and_then(icons::Source::shortcut),
                    Location::Package(id) => Some(icons::Source::Package(id.clone())),
                };
                json!({
                    "appId":app.id, "name":app.name, "kind":app.location.kind(),
                    "iconKey":source.map(|source| icons.issue(source))
                })
            }),
            80,
        );
        Ok(json!({"truncated":rows.len() < total,"apps":rows}))
    }

    fn ensure_index(&mut self) -> Result<()> {
        let has_index = self.refreshed.is_some();
        if self.scan.is_none() && self.refreshed.is_none_or(|time| time.elapsed() >= TTL) {
            self.scan = Some(start_worker("apps-index", scan_installed)?);
        }
        let Some(scan) = &self.scan else {
            return Ok(());
        };
        let wait = if has_index {
            Duration::ZERO
        } else {
            INDEX_WAIT
        };
        match scan.recv_timeout(wait) {
            Ok(Ok(records)) => {
                self.scan = None;
                self.replace_index(records);
                Ok(())
            }
            Ok(Err(error)) => {
                self.scan = None;
                if has_index {
                    self.refreshed = Some(Instant::now());
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(RecvTimeoutError::Timeout) if has_index => Ok(()),
            Err(RecvTimeoutError::Timeout) => Err(Error::Busy),
            Err(RecvTimeoutError::Disconnected) => {
                self.scan = None;
                if has_index {
                    self.refreshed = Some(Instant::now());
                    Ok(())
                } else {
                    Err(Error::OperationFailed)
                }
            }
        }
    }

    fn replace_index(&mut self, records: Vec<Record>) {
        let mut previous = self
            .index
            .drain(..)
            .map(|app| (app.location, app.id))
            .collect::<HashMap<_, _>>();
        let mut seen = HashSet::new();
        for record in merge_packaged_shortcuts(records) {
            if !seen.insert(record.location.clone()) {
                continue;
            }
            let id = previous.remove(&record.location).unwrap_or_else(|| {
                let id = format!("{:016x}{:016x}", self.id_prefix, self.next_id);
                self.next_id += 1;
                id
            });
            let name: String = record.name.chars().take(256).collect();
            self.index.push(App {
                id,
                folded: fold(&name),
                folded_aliases: record.aliases.iter().map(|name| fold(name)).collect(),
                name,
                location: record.location,
            });
        }
        self.refreshed = Some(Instant::now());
    }

    pub fn launch(&mut self, target: LaunchTarget<'_>) -> Result<Value> {
        if let Some(active) = &self.active_launch {
            if matches!(active.try_recv(), Err(TryRecvError::Empty)) {
                return Err(Error::Busy);
            }
            self.active_launch = None;
        }
        let request = match target {
            LaunchTarget::AppId(id) => {
                // A new or refreshed index is only authoritative for IDs it issued.
                let app = self
                    .index
                    .iter()
                    .find(|app| app.id == id)
                    .ok_or(Error::NotFound)?;
                Launch::Indexed(app.location.clone())
            }
            LaunchTarget::Direct(target) => Launch::Direct(target.to_owned()),
        };
        let receiver = start_worker("apps-launch", move || request.execute())?;
        match receiver.recv_timeout(LAUNCH_WAIT) {
            Ok(result) => {
                result?;
                Ok(json!({"accepted":true}))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.active_launch = Some(receiver);
                Err(Error::LaunchPending)
            }
            Err(RecvTimeoutError::Disconnected) => Err(Error::OperationFailed),
        }
    }
}

fn start_worker<T: Send + 'static>(
    name: &str,
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<Receiver<Result<T>>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let result = shell::Apartment::new().and_then(|_apartment| operation());
            let _ = sender.send(result);
        })
        .map_err(|_| Error::OperationFailed)?;
    Ok(receiver)
}

fn match_rank(name: &str, query: &str) -> Option<u8> {
    if query.is_empty() || name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        Some(2)
    } else if name.contains(query) {
        Some(3)
    } else {
        None
    }
}

fn merge_packaged_shortcuts(records: Vec<Record>) -> Vec<Record> {
    let (mut packaged, shortcuts): (Vec<_>, Vec<_>) = records
        .into_iter()
        .partition(|record| matches!(record.location, Location::Package(_)));
    let mut by_id = HashMap::new();
    let mut by_name = HashMap::new();
    for (index, record) in packaged.iter().enumerate() {
        if let Location::Package(id) = &record.location {
            by_id.insert(id.to_ascii_lowercase(), index);
            by_name
                .entry(fold(&record.name))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(index));
        }
    }
    for shortcut in shortcuts {
        let duplicate = match &shortcut.shortcut_app_id {
            Some(id) => by_id.get(&id.to_ascii_lowercase()).copied(),
            None => by_name.get(&fold(&shortcut.name)).copied().flatten(),
        };
        if let Some(index) = duplicate {
            packaged[index].aliases.push(shortcut.name);
            packaged[index].aliases.extend(shortcut.aliases);
        } else {
            packaged.push(shortcut);
        }
    }
    packaged
}

fn scan_installed() -> Result<Vec<Record>> {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut records = Vec::new();
    let mut available = false;
    // Enumerate virtual apps first so redirected Start Menu folders do not delay them.
    if let Some(items) = shell::AppsFolder::open() {
        available = true;
        let mut families = HashMap::new();
        for (name, id) in items
            .take_while(|_| Instant::now() < deadline)
            .take(SCAN_LIMIT)
            .flatten()
        {
            let id = id.rsplit('\\').next().unwrap_or(&id);
            if let Some((family, app)) = id.split_once('!') {
                if !app.is_empty()
                    && id.len() <= 256
                    && id
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || b"._-!".contains(&ch))
                    && *families
                        .entry(family.to_owned())
                        .or_insert_with(|| installed_family(family))
                    && !name.trim().is_empty()
                {
                    records.push(Record {
                        name,
                        location: Location::Package(id.to_owned()),
                        aliases: Vec::new(),
                        shortcut_app_id: None,
                    });
                }
            }
        }
    }
    for folder in [&shell::PROGRAMS, &shell::COMMON_PROGRAMS] {
        if Instant::now() >= deadline {
            break;
        }
        if let Some(path) = shell::known_folder(folder) {
            if local_drive(&path) {
                available |= scan_shortcuts(PathBuf::from(path), &mut records, deadline);
            }
        }
    }
    if available {
        Ok(records)
    } else {
        Err(Error::OperationFailed)
    }
}

fn installed_family(family: &str) -> bool {
    let family = wide(family);
    let mut count = 0;
    let mut length = 0;
    let error = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            null_mut(),
            &mut length,
            null_mut(),
        )
    };
    count > 0 && (error == 0 || error == ERROR_INSUFFICIENT_BUFFER as i32)
}

fn scan_shortcuts(root: PathBuf, records: &mut Vec<Record>, deadline: Instant) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let mut pending = vec![root];
    let mut remaining = SCAN_LIMIT;
    let mut available = false;
    while let Some(dir) = pending.pop() {
        if Instant::now() >= deadline || remaining == 0 {
            break;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        available = true;
        for entry in entries
            .take_while(|_| Instant::now() < deadline)
            .take(remaining)
        {
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let path = entry.path();
            if metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
                pending.push(path);
            } else if metadata.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            {
                if let Some(stem) = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.trim().is_empty())
                {
                    let (display_name, shortcut_app_id) = shell::shortcut_names(&path);
                    let name = display_name
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| stem.to_owned());
                    let aliases = [Some(stem), path.file_name().and_then(|name| name.to_str())]
                        .into_iter()
                        .flatten()
                        .map(str::to_owned)
                        .collect();
                    records.push(Record {
                        name,
                        aliases,
                        shortcut_app_id,
                        location: Location::Shortcut(path),
                    });
                }
            }
        }
    }
    available
}

enum Launch {
    Direct(String),
    Indexed(Location),
}

impl Launch {
    fn execute(&self) -> Result<()> {
        let file = match self {
            Self::Indexed(Location::Package(id)) => return shell::activate_packaged(id),
            Self::Indexed(Location::Shortcut(path)) => local_file(path)?,
            Self::Direct(target) if absolute_local_syntax(target) => local_file(Path::new(target))?,
            Self::Direct(target) => resolve_exe(target)?,
        };
        shell::execute(&file, Path::new(&file).parent())
    }
}

pub(super) fn local_drive(path: &str) -> bool {
    if !absolute_local_syntax(path) {
        return false;
    }
    let root = [u16::from(path.as_bytes()[0]), b':' as u16, b'\\' as u16, 0];
    // Removable, fixed, CD-ROM and RAM drives. Exclude mapped network drives.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6)
}

fn local_file(path: &Path) -> Result<String> {
    let supplied = path
        .to_str()
        .filter(|path| local_drive(path))
        .ok_or(Error::InvalidTarget)?;
    if !valid_target(supplied) {
        return Err(Error::InvalidTarget);
    }
    let path = fs::canonicalize(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound,
        std::io::ErrorKind::PermissionDenied => Error::AccessDenied,
        _ => Error::InvalidTarget,
    })?;
    let path = path
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\").or(Some(path)))
        .filter(|path| valid_target(path) && local_drive(path))
        .ok_or(Error::InvalidTarget)?;
    if !Path::new(path).is_file() {
        return Err(Error::NotFound);
    }
    Ok(path.to_owned())
}

fn resolve_exe(name: &str) -> Result<String> {
    let app_paths = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}");
    let subkey = wide(app_paths);
    const HKEY_CURRENT_USER: Handle = 0x8000_0001u32 as i32 as isize as Handle;
    const HKEY_LOCAL_MACHINE: Handle = 0x8000_0002u32 as i32 as isize as Handle;
    const BOTH_STRING_TYPES: u32 = 6; // RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ
    let mut buffer = vec![0u16; 32768];
    for (root, view) in [
        (HKEY_CURRENT_USER, 0),
        (HKEY_LOCAL_MACHINE, 0x10000),
        (HKEY_LOCAL_MACHINE, 0x20000),
    ] {
        let mut size = (buffer.len() * 2) as u32;
        let result = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                null(),
                BOTH_STRING_TYPES | view,
                null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if result != 0 {
            continue;
        }
        let path = narrow(&buffer[..size as usize / 2]);
        let path = path
            .strip_prefix('"')
            .and_then(|path| path.strip_suffix('"'))
            .unwrap_or(&path);
        if path.to_ascii_lowercase().ends_with(".exe") {
            if let Ok(file) = local_file(Path::new(path)) {
                if file.to_ascii_lowercase().ends_with(".exe") {
                    return Ok(file);
                }
            }
        }
    }
    let mut directory = [0u16; 260];
    let count =
        unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    let system =
        (count > 0 && count < directory.len()).then(|| PathBuf::from(narrow(&directory[..count])));
    let path = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path).chain(system) {
        if let Ok(file) = local_file(&directory.join(name)) {
            if file.to_ascii_lowercase().ends_with(".exe") {
                return Ok(file);
            }
        }
    }
    Err(Error::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_matching_ranks_exact_prefix_word_and_substring() {
        let query = fold("İŞ");
        for (name, rank) in [("ış", 0), ("İşlem", 1), ("Ara Işık", 2), ("Değişim", 3)] {
            assert_eq!(match_rank(&fold(name), &query), Some(rank));
        }
        assert_eq!(match_rank(&fold("Ekran"), &query), None);
    }

    #[test]
    fn shortcut_search_uses_the_shell_name_and_original_filename() {
        let mut launcher = Launcher::new();
        let mut icons = icons::Store::new();
        launcher.replace_index(vec![Record {
            name: "Karakter Eşlem".to_owned(),
            location: Location::Shortcut(PathBuf::from("Character Map.lnk")),
            aliases: vec!["Character Map".to_owned(), "Character Map.lnk".to_owned()],
            shortcut_app_id: None,
        }]);
        for query in ["karakter", "character map", "character map.lnk"] {
            let result = launcher.search(query, &mut icons).unwrap();
            assert_eq!(result["apps"][0]["name"], "Karakter Eşlem");
            assert_eq!(result["apps"][0]["kind"], "shortcut");
        }
    }

    #[test]
    fn packaged_matches_keep_shortcut_aliases_and_distinct_app_ids() {
        let package_id = "Test.App_0123456789abc!App";
        let mut launcher = Launcher::new();
        let mut icons = icons::Store::new();
        launcher.replace_index(vec![
            Record {
                name: "Paketli Uygulama".to_owned(),
                location: Location::Package(package_id.to_owned()),
                aliases: Vec::new(),
                shortcut_app_id: None,
            },
            Record {
                name: "Eski ad".to_owned(),
                location: Location::Shortcut(PathBuf::from("Old name.lnk")),
                aliases: vec!["Old name".to_owned()],
                shortcut_app_id: Some(package_id.to_ascii_uppercase()),
            },
            Record {
                name: "Paketli Uygulama".to_owned(),
                location: Location::Shortcut(PathBuf::from("Legacy link.lnk")),
                aliases: vec!["Legacy link".to_owned()],
                shortcut_app_id: None,
            },
            Record {
                name: "Paketli Uygulama".to_owned(),
                location: Location::Shortcut(PathBuf::from("Other app.lnk")),
                aliases: vec!["Other app".to_owned()],
                shortcut_app_id: Some("Different.App".to_owned()),
            },
        ]);
        assert_eq!(
            launcher.search("", &mut icons).unwrap()["apps"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        for query in ["eski ad", "old name", "legacy link"] {
            let result = launcher.search(query, &mut icons).unwrap();
            let apps = result["apps"].as_array().unwrap();
            assert_eq!(apps.len(), 1);
            assert_eq!(apps[0]["kind"], "packaged");
        }
        assert_eq!(
            launcher.search("other app", &mut icons).unwrap()["apps"][0]["kind"],
            "shortcut"
        );
    }
}
