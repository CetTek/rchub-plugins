use crate::windows::{CloseWatch, Platform};
use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const MAX_LINE: usize = 64 * 1024;
const MAX_ID: usize = 256;
const ROW_BUDGET: usize = MAX_LINE - 3072;
const MAX_PENDING_CLOSES: usize = 16;
const MAX_ICON_KEYS: usize = 16;
const CLOSE_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidParams,
    InvalidTarget,
    NotFound,
    MethodNotFound,
    NotReady,
    WindowGone,
    FocusBlocked,
    AccessDenied,
    Protected,
    LaunchFailed,
    LaunchPending,
    OperationFailed,
    Busy,
    ResponseTooLarge,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidParams => "invalid_params",
            Self::InvalidTarget => "invalid_target",
            Self::NotFound => "not_found",
            Self::MethodNotFound => "method_not_found",
            Self::NotReady => "not_ready",
            Self::WindowGone => "window_gone",
            Self::FocusBlocked => "focus_blocked",
            Self::AccessDenied => "access_denied",
            Self::Protected => "protected",
            Self::LaunchFailed => "launch_failed",
            Self::LaunchPending => "launch_pending",
            Self::OperationFailed => "operation_failed",
            Self::Busy => "busy",
            Self::ResponseTooLarge => "response_too_large",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::InvalidParams => "The request parameters are invalid.",
            Self::InvalidTarget => "Use an exe name or an absolute local exe or shortcut path.",
            Self::NotFound => "The requested app or process was not found.",
            Self::MethodNotFound => "The requested method is unavailable.",
            Self::NotReady => "The plugin has not completed its handshake.",
            Self::WindowGone => "The window no longer belongs to that process.",
            Self::FocusBlocked => "Windows did not grant foreground activation.",
            Self::AccessDenied => "Windows denied access to the target.",
            Self::Protected => "The process is protected.",
            Self::LaunchFailed => "Windows could not launch the application.",
            Self::LaunchPending => "Windows is still handling the launch request.",
            Self::OperationFailed => "The Windows operation failed.",
            Self::Busy => "The Windows operation is still busy. Try again shortly.",
            Self::ResponseTooLarge => "The response would exceed the protocol limit.",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Focus,
    Back,
    Minimize,
    Maximize,
    Restore,
    Close,
}

pub enum ProcessTarget<'a> {
    Name(&'a str),
    Instance { pid: u32, started: u64 },
}

pub enum LaunchTarget<'a> {
    AppId(&'a str),
    Direct(&'a str),
}

pub fn fold(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            'I' | 'İ' | 'ı' | 'i' => folded.push('i'),
            _ => folded.extend(c.to_lowercase()),
        }
    }
    folded
}

pub fn absolute_local_syntax(value: &str) -> bool {
    matches!(value.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

pub fn valid_target(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 2048
        || value.trim() != value
        || value.chars().any(char::is_control)
        || value.contains(['"', '*', '?', '<', '>', '|'])
    {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if absolute_local_syntax(value) {
        !value[2..].contains(':')
            && value[3..]
                .split(['\\', '/'])
                .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
            && (lower.ends_with(".exe") || lower.ends_with(".lnk"))
    } else {
        !value.contains(['\\', '/', ':'])
            && !value.chars().any(char::is_whitespace)
            && lower.ends_with(".exe")
            && value.len() > 4
    }
}

fn fields<'a>(params: Option<&'a Value>, allowed: &[&str]) -> Result<&'a Map<String, Value>> {
    let params = params
        .and_then(Value::as_object)
        .ok_or(Error::InvalidParams)?;
    if params.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(Error::InvalidParams);
    }
    Ok(params)
}

fn string(value: &Value, max: usize) -> Result<&str> {
    let value = value.as_str().ok_or(Error::InvalidParams)?;
    if value.len() > max || value.chars().any(char::is_control) {
        return Err(Error::InvalidParams);
    }
    Ok(value)
}

fn required<'a>(params: &'a Map<String, Value>, key: &str) -> Result<&'a Value> {
    params.get(key).ok_or(Error::InvalidParams)
}

fn decimal<T: std::str::FromStr>(value: &Value) -> Result<T> {
    let value = value.as_str().ok_or(Error::InvalidParams)?;
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::InvalidParams);
    }
    value.parse().map_err(|_| Error::InvalidParams)
}

fn pid(value: &Value) -> Result<u32> {
    value
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
        .ok_or(Error::InvalidParams)
}

fn instance_start(value: &Value) -> Result<u64> {
    let started = decimal(value)?;
    if started == 0 {
        return Err(Error::InvalidParams);
    }
    Ok(started)
}

fn process_target(params: &Map<String, Value>) -> Result<ProcessTarget<'_>> {
    match (params.get("name"), params.get("pid"), params.get("started")) {
        (Some(name), None, None) => {
            let name = string(name, 780)?;
            if name.trim().is_empty()
                || name.encode_utf16().count() > 260
                || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            {
                return Err(Error::InvalidParams);
            }
            Ok(ProcessTarget::Name(name))
        }
        (None, Some(id), Some(started)) => Ok(ProcessTarget::Instance {
            pid: pid(id)?,
            started: instance_start(started)?,
        }),
        _ => Err(Error::InvalidParams),
    }
}

fn launch_target(params: &Map<String, Value>) -> Result<LaunchTarget<'_>> {
    match (params.get("appId"), params.get("target")) {
        (Some(id), None) => {
            let id = string(id, 32)?;
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::InvalidParams);
            }
            Ok(LaunchTarget::AppId(id))
        }
        (None, Some(target)) => {
            let target = target.as_str().ok_or(Error::InvalidParams)?;
            if !valid_target(target) {
                return Err(Error::InvalidTarget);
            }
            Ok(LaunchTarget::Direct(target))
        }
        _ => Err(Error::InvalidParams),
    }
}

fn icon_keys(value: &Value) -> Result<Vec<&str>> {
    let items = value
        .as_array()
        .filter(|items| items.len() <= MAX_ICON_KEYS)
        .ok_or(Error::InvalidParams)?;
    let mut keys = Vec::with_capacity(items.len());
    for item in items {
        let key = item
            .as_str()
            .filter(|key| {
                key.len() == 32
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or(Error::InvalidParams)?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

enum Reply {
    Immediate(Value),
    Close(CloseWatch),
}

fn dispatch(
    platform: &mut Platform,
    method: &str,
    params: Option<&Value>,
    can_close: bool,
) -> Result<Reply> {
    match method {
        "apps.windows" => {
            fields(params, &[])?;
            platform.windows()
        }
        "window.action" => {
            let p = fields(params, &["id", "pid", "action"])?;
            let hwnd: usize = decimal(required(p, "id")?)?;
            if hwnd == 0 {
                return Err(Error::InvalidParams);
            }
            let pid = pid(required(p, "pid")?)?;
            let action = match required(p, "action")?.as_str() {
                Some("focus") => Action::Focus,
                Some("back") => Action::Back,
                Some("minimize") => Action::Minimize,
                Some("maximize") => Action::Maximize,
                Some("restore") => Action::Restore,
                Some("close") => Action::Close,
                _ => return Err(Error::InvalidParams),
            };
            if action == Action::Close && !can_close {
                return Err(Error::Busy);
            }
            if let Some(watch) = platform.window_action(hwnd, pid, action)? {
                return Ok(Reply::Close(watch));
            }
            Ok(json!({"accepted":true}))
        }
        "processes.list" => {
            let p = fields(params, &["query", "showSystem", "offset"])?;
            let query = p
                .get("query")
                .map(|v| string(v, 1024))
                .transpose()?
                .unwrap_or("");
            let show_system = match p.get("showSystem") {
                Some(value) => value.as_bool().ok_or(Error::InvalidParams)?,
                None => false,
            };
            let offset = match p.get("offset") {
                Some(value) => value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(Error::InvalidParams)? as usize,
                None => 0,
            };
            platform.processes(query, show_system, offset)
        }
        "process.close" => {
            let p = fields(params, &["name", "pid", "started", "force"])?;
            let force = required(p, "force")?
                .as_bool()
                .ok_or(Error::InvalidParams)?;
            let target = process_target(p)?;
            if !can_close {
                return Err(Error::Busy);
            }
            return platform.process_close(target, force).map(Reply::Close);
        }
        "apps.search" => {
            let p = fields(params, &["query"])?;
            platform.search(string(required(p, "query")?, 1024)?)
        }
        "apps.icons" => {
            let p = fields(params, &["keys"])?;
            Ok(platform.icons(icon_keys(required(p, "keys")?)?))
        }
        "apps.launch" => {
            let p = fields(params, &["appId", "target"])?;
            platform.launch(launch_target(p)?)
        }
        _ => Err(Error::MethodNotFound),
    }
    .map(Reply::Immediate)
}

pub fn bounded_rows(rows: impl IntoIterator<Item = Value>, cap: usize) -> Vec<Value> {
    let mut remaining = ROW_BUDGET;
    let mut result = Vec::new();
    for row in rows.into_iter().take(cap) {
        let Ok(bytes) = serde_json::to_vec(&row) else {
            break;
        };
        let Some(rest) = remaining.checked_sub(bytes.len() + 1) else {
            break;
        };
        remaining = rest;
        result.push(row);
    }
    result
}

pub fn icon_result<'a>(
    ready: impl IntoIterator<Item = (&'a str, &'a str)>,
    mut pending: Vec<&'a str>,
) -> Value {
    let mut images = Map::new();
    let mut remaining = ROW_BUDGET;
    for (key, image) in ready {
        // Keys and base64 URLs contain no JSON escapes. Reserve space for the
        // response envelope, the longest escaped ID, and the pending keys.
        let bytes = key.len() + image.len() + 6;
        if bytes <= remaining {
            remaining -= bytes;
            images.insert(key.into(), Value::String(image.into()));
        } else if bytes <= ROW_BUDGET {
            pending.push(key);
        }
    }
    json!({"images":images,"pending":pending})
}

fn response(id: &str, result: Result<Value>) -> Value {
    match result {
        Ok(result) => json!({"v":2, "type":"response", "id":id, "ok":true, "result":result}),
        Err(error) => json!({"v":2, "type":"response", "id":id, "ok":false,
            "error":{"code":error.code(), "message":error.message()}}),
    }
}

fn encode_response(id: &str, result: Result<Value>) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&response(id, result))?;
    if bytes.len() >= MAX_LINE {
        bytes = serde_json::to_vec(&response(id, Err(Error::ResponseTooLarge)))?;
    }
    bytes.push(b'\n');
    Ok(bytes)
}

// Drain an oversized line without retaining it, then resume at the next message.
fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    let mut oversized = false;
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Ok(oversized || !line.is_empty());
        }
        let end = available.iter().position(|b| *b == b'\n');
        let len = end.map_or(available.len(), |index| index + 1);
        if !oversized && line.len() + len <= MAX_LINE {
            line.extend_from_slice(&available[..len]);
        } else {
            oversized = true;
            line.clear();
        }
        input.consume(len);
        if end.is_some() {
            return Ok(true);
        }
    }
}

fn read_messages(
    mut input: impl BufRead,
    messages: &mpsc::SyncSender<io::Result<Value>>,
) -> io::Result<()> {
    let mut line = Vec::new();
    while read_line(&mut input, &mut line)? {
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if message.get("v").and_then(Value::as_u64) != Some(2) {
            continue;
        }
        let stop = message.get("type").and_then(Value::as_str) == Some("stop");
        if messages.send(Ok(message)).is_err() || stop {
            break;
        }
    }
    Ok(())
}

fn write_response(output: &mut impl Write, id: &str, result: Result<Value>) -> io::Result<()> {
    output.write_all(&encode_response(id, result)?)?;
    output.flush()
}

pub fn run(input: impl BufRead + Send + 'static, mut output: impl Write) -> io::Result<()> {
    let (sender, messages) = mpsc::sync_channel(16);
    thread::Builder::new()
        .name("protocol-input".into())
        .spawn(move || {
            if let Err(error) = read_messages(input, &sender) {
                let _ = sender.send(Err(error));
            }
        })?;

    let mut platform = None;
    let mut pending = Vec::<(String, CloseWatch)>::new();
    loop {
        let mut index = 0;
        while index < pending.len() {
            if let Some(result) = pending[index].1.poll() {
                let (id, _) = pending.swap_remove(index);
                write_response(&mut output, &id, Ok(result))?;
            } else {
                index += 1;
            }
        }
        let next = if pending.is_empty() {
            messages.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            messages.recv_timeout(CLOSE_POLL_INTERVAL)
        };
        let message = match next {
            Ok(message) => message?,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) if !pending.is_empty() => {
                thread::sleep(CLOSE_POLL_INTERVAL);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match message.get("type").and_then(Value::as_str) {
            Some("hello") if platform.is_none() => {
                output.write_all(b"{\"v\":2,\"type\":\"ready\"}\n")?;
                output.flush()?;
                platform = Some(Platform::new());
            }
            Some("stop") => break,
            Some("request") => {
                let Some(id) = message
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty() && id.len() <= MAX_ID)
                else {
                    continue;
                };
                let result = match (&mut platform, message.get("method").and_then(Value::as_str)) {
                    (Some(platform), Some(method)) => dispatch(
                        platform,
                        method,
                        message.get("params"),
                        pending.len() < MAX_PENDING_CLOSES,
                    ),
                    (Some(_), None) => Err(Error::InvalidParams),
                    (None, _) => Err(Error::NotReady),
                };
                match result {
                    Ok(Reply::Close(watch)) => pending.push((id.to_owned(), watch)),
                    Ok(Reply::Immediate(result)) => write_response(&mut output, id, Ok(result))?,
                    Err(error) => write_response(&mut output, id, Err(error))?,
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn icon_requests_accept_only_bounded_opaque_keys() {
        let key = "0123456789abcdef0123456789abcdef";
        assert_eq!(icon_keys(&json!([key, key])).unwrap(), [key]);
        assert!(icon_keys(&json!([])).unwrap().is_empty());
        for invalid in [
            json!(key),
            json!([42]),
            json!([r"C:\Windows\explorer.exe"]),
            json!([key.to_uppercase()]),
            json!(vec![key; MAX_ICON_KEYS + 1]),
        ] {
            assert_eq!(icon_keys(&invalid), Err(Error::InvalidParams));
        }
    }

    #[test]
    fn icon_responses_fit_and_defer_only_returnable_images() {
        let keys: Vec<_> = (0..MAX_ICON_KEYS).map(|i| format!("{i:032x}")).collect();
        let big = format!("data:image/png;base64,{}", "A".repeat(8192 - 22));
        let oversized = "A".repeat(MAX_LINE);
        let ready = keys[..15].iter().enumerate().map(|(i, key)| {
            (
                key.as_str(),
                if i == 0 {
                    oversized.as_str()
                } else {
                    big.as_str()
                },
            )
        });
        let id = "\0".repeat(MAX_ID);
        let line = encode_response(&id, Ok(icon_result(ready, vec![&keys[15]]))).unwrap();
        assert!(line.len() <= MAX_LINE);
        let reply: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(reply["ok"], true);
        let images = reply["result"]["images"].as_object().unwrap();
        let pending = reply["result"]["pending"].as_array().unwrap();
        assert_eq!(images.len(), 7);
        assert_eq!(pending.len(), 8);
        assert!(pending.contains(&json!(keys[15])));
        assert!(!pending.contains(&json!(keys[0])));
        assert!(!images.contains_key(&keys[0]));
    }

    #[test]
    fn turkish_i_matches() {
        assert_eq!(fold("Iİıi"), "iiii");
        assert_eq!(fold("İŞLEM"), fold("işlem"));
    }

    #[test]
    fn launch_syntax() {
        for target in [
            "charmap.exe",
            r"C:\O'Brien Apps\app.exe",
            r"C:\Apps\app.lnk",
        ] {
            assert!(valid_target(target), "{target}");
        }
        for target in [
            "",
            "cmd.exe /c calc.exe",
            r"..\app.exe",
            r"\\server\share\a.exe",
            r"\\?\C:\a.exe",
            "https://example.com/a.exe",
            "shell:AppsFolder",
            r"C:\x.txt",
            r"C:app.exe",
            r"C:\x.exe:stream.exe",
            "calc.exe\n",
            r"C:\x.exe /c calc.exe",
            r"C:\Windows\..\a.exe",
            "*.exe",
            "calc.lnk",
        ] {
            assert!(!valid_target(target), "{target}");
        }
        assert!(!valid_target(&format!("{}.exe", "a".repeat(2048))));
    }

    #[test]
    fn selectors_reject_ambiguous_or_lossy_values() {
        for bad in [
            json!({"name":"app.exe","pid":8,"started":"123"}),
            json!({"pid":8,"started":123}),
            json!({"pid":0,"started":"123"}),
            json!({"pid":8,"started":"0"}),
            json!({"pid":8,"started":"18446744073709551617"}),
            json!({"name":r"C:\app.exe"}),
        ] {
            assert!(process_target(bad.as_object().unwrap()).is_err(), "{bad}");
        }
        let good = json!({"pid":8,"started":"134278429380563203"});
        assert!(matches!(
            process_target(good.as_object().unwrap()),
            Ok(ProcessTarget::Instance {
                pid: 8,
                started: 134278429380563203
            })
        ));
        let bad = json!({"appId":r"C:\app.exe"});
        assert!(launch_target(bad.as_object().unwrap()).is_err());
    }

    #[test]
    fn escaped_unicode_rows_and_identifier_fit_the_line() {
        let title = "\u{0001}😀\\\"İ".repeat(100);
        let rows = bounded_rows((0..500).map(|pid| json!({"pid":pid, "title":title})), 500);
        assert!(!rows.is_empty() && rows.len() < 500);
        let id = "\u{0001}".repeat(MAX_ID);
        let bytes = encode_response(&id, Ok(json!({"windows":rows,"truncated":true}))).unwrap();
        assert!(bytes.len() <= MAX_LINE);
        let message: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(message["id"], id);
        assert_eq!(message["ok"], true);
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        let bytes = encode_response("1", Ok(json!("x".repeat(MAX_LINE)))).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["error"]["code"],
            "response_too_large"
        );
    }

    #[test]
    fn oversized_input_is_drained_before_processing_another_message() {
        let mut data = vec![b'x'; MAX_LINE + 1];
        data.extend_from_slice(b"\n{\"v\":2,\"type\":\"request\",\"id\":\"1\",\"method\":\"apps.windows\",\"params\":{}}\n");
        let mut output = Vec::new();
        run(Cursor::new(data), &mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap()["error"]["code"],
            "not_ready"
        );
    }
}
