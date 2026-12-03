use std::io::{self, BufRead, Read, Write};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use std::path::Path;
use std::io::Cursor;
use std::borrow::Cow;
use serde_json::{json, Value};

const MAX_LINE: usize = 64 * 1024;
const MAX_TEXT: usize = 256 * 1024;
const MAX_CHUNK: usize = 4096;
struct Transfer { text: String, expected: usize, offset: usize, write: bool, touched: Instant }
type Transfers = HashMap<String, Transfer>;

#[link(name = "bcrypt")]
extern "system" { fn BCryptGenRandom(algorithm: *mut std::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32; }
fn token() -> Option<String> {
    let mut bytes = [0u8; 16];
    if unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 16, 2) } < 0 { return None; }
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(not(windows))]
compile_error!("This clipboard example currently supports Windows only.");

const MAX_IMAGE_FILE: u64 = 25 * 1024 * 1024;
const MAX_IMAGE_RGBA: u64 = 100 * 1024 * 1024;
type ImageError = (&'static str, &'static str);

fn image_data(params: &serde_json::Map<String, Value>, blob_dir: Option<&Path>) -> Result<(u32, u32, Vec<u8>), ImageError> {
    let invalid = || ("invalid_params", "Invalid image parameters");
    if params.len() != 3 { return Err(invalid()); }
    let path = params.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()).ok_or_else(invalid)?;
    let format = match params.get("mime").and_then(Value::as_str) {
        Some("image/png") => image::ImageFormat::Png,
        Some("image/jpeg") => image::ImageFormat::Jpeg,
        Some("image/webp") => image::ImageFormat::WebP,
        _ => return Err(invalid()),
    };
    let size = params.get("size").and_then(Value::as_u64).filter(|n| *n <= MAX_IMAGE_FILE).ok_or_else(invalid)?;
    let root = blob_dir.ok_or(("blob_dir_unavailable", "Blob directory unavailable"))?.canonicalize().map_err(|_| ("blob_dir_unavailable", "Blob directory unavailable"))?;
    let path = Path::new(path).canonicalize().map_err(|_| invalid())?;
    if path == root || !path.starts_with(&root) { return Err(invalid()); }
    let mut file = std::fs::File::open(path).map_err(|_| invalid())?;
    if !file.metadata().map_err(|_| invalid())?.is_file() { return Err(invalid()); }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file).take(MAX_IMAGE_FILE + 1).read_to_end(&mut bytes).map_err(|_| invalid())?;
    if bytes.len() as u64 != size { return Err(invalid()); }
    let valid = match format {
        image::ImageFormat::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        image::ImageFormat::Jpeg => bytes.starts_with(b"\xff\xd8\xff"),
        image::ImageFormat::WebP => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    };
    if !valid { return Err(("invalid_image", "Invalid image")); }
    let (width, height) = image::ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions().map_err(|_| ("invalid_image", "Invalid image"))?;
    if u64::from(width) * u64::from(height) > MAX_IMAGE_RGBA / 4 { return Err(("image_too_large", "Image dimensions exceed limit")); }
    let decoded = image::load_from_memory_with_format(&bytes, format).map_err(|_| ("invalid_image", "Invalid image"))?.into_rgba8();
    Ok((width, height, decoded.into_raw()))
}

fn response(id: &str, method: Option<&str>, params: Option<&Value>, transfers: &mut Transfers) -> Value {
    let dir = std::env::var_os("RCHUB_BLOB_DIR");
    response_with_writer(id, method, params, transfers, dir.as_deref().map(Path::new), &mut |width, height, bytes| {
        arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_image(arboard::ImageData { width: width as usize, height: height as usize, bytes: Cow::Owned(bytes) })).map_err(|_| ())
    })
}

fn response_with_writer(id: &str, method: Option<&str>, params: Option<&Value>, transfers: &mut Transfers, blob_dir: Option<&Path>, writer: &mut dyn FnMut(u32, u32, Vec<u8>) -> Result<(), ()>) -> Value {
    let error = |code: &str, message: &str| json!({"v":2,"type":"response","id":id,"ok":false,"error":{"code":code,"message":message}});
    let Some(params) = params.and_then(Value::as_object) else {
        return error("invalid_params", "params must be an object");
    };
    transfers.retain(|_, t| t.touched.elapsed() < Duration::from_secs(60));
    let result = match method {
        Some("clipboard.write.image") => {
            let (width, height, pixels) = match image_data(params, blob_dir) { Ok(data) => data, Err((code, message)) => return error(code, message) };
            if writer(width, height, pixels).is_err() { return error("clipboard_unavailable", "Unable to write image to the clipboard"); }
            json!({})
        }
        Some("clipboard.read.begin") | Some("clipboard.write.begin") => {
            let write = method == Some("clipboard.write.begin");
            if transfers.len() >= 4 { return error("transfer_limit", "Too many active transfers"); }
            let (text, expected) = if write {
                let Some(length) = params.get("length").and_then(Value::as_u64).filter(|_| params.len() == 1).and_then(|n| usize::try_from(n).ok()).filter(|n| *n <= MAX_TEXT) else { return error("invalid_params", "Invalid transfer length"); };
                (String::with_capacity(length), length)
            } else {
                if !params.is_empty() { return error("invalid_params", "Invalid parameters"); }
                let text = match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
                    Ok(text) => text, Err(_) => return error("clipboard_unavailable", "Unable to read text from the clipboard"),
                };
                if text.len() > MAX_TEXT { return error("too_large", "Clipboard text exceeds 262144 UTF-8 bytes"); }
                if text.contains('\0') { return error("invalid_params", "Text cannot contain NUL"); }
                let len = text.len(); (text, len)
            };
            let Some(token) = token().filter(|token| !transfers.contains_key(token)) else { return error("transfer_unavailable", "Unable to create transfer"); };
            transfers.insert(token.clone(), Transfer { text, expected, offset: 0, write, touched: Instant::now() });
            json!({"transfer":token, "length":expected})
        }
        Some("clipboard.read.chunk") | Some("clipboard.write.chunk") | Some("clipboard.write.commit") | Some("clipboard.cancel") => {
            let Some(token) = params.get("transfer").and_then(Value::as_str) else { return error("invalid_params", "Invalid transfer"); };
            let Some(transfer) = transfers.get_mut(token) else { return error("invalid_params", "Unknown transfer"); };
            transfer.touched = Instant::now();
            match method.unwrap() {
                "clipboard.cancel" if params.len() == 1 => { transfers.remove(token); json!({}) }
                "clipboard.read.chunk" if !transfer.write && params.len() == 2 && params.get("offset").and_then(Value::as_u64) == Some(transfer.offset as u64) => {
                    let mut end = (transfer.offset + MAX_CHUNK).min(transfer.text.len());
                    while !transfer.text.is_char_boundary(end) { end -= 1; }
                    let part = &transfer.text[transfer.offset..end];
                    transfer.offset = end;
                    json!({"text":part, "done":end == transfer.expected})
                }
                "clipboard.write.chunk" if transfer.write && params.len() == 3 && params.get("offset").and_then(Value::as_u64) == Some(transfer.offset as u64) => {
                    let Some(part) = params.get("text").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= MAX_CHUNK && !s.contains('\0')) else { transfers.remove(token); return error("invalid_params", "Invalid chunk"); };
                    if transfer.offset + part.len() > transfer.expected { transfers.remove(token); return error("invalid_params", "Transfer exceeds declared length"); }
                    transfer.text.push_str(part); transfer.offset += part.len(); json!({})
                }
                "clipboard.write.commit" if transfer.write && params.len() == 1 && transfer.offset == transfer.expected => {
                    let transfer = transfers.remove(token).unwrap();
                    match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(transfer.text)) {
                        Ok(()) => json!({}), Err(_) => return error("clipboard_unavailable", "Unable to write text to the clipboard"),
                    }
                }
                _ => { transfers.remove(token); return error("invalid_params", "Invalid transfer sequence"); }
            }
        }
        _ => return error("method_not_found", "Unknown method"),
    };
    json!({"v":2,"type":"response","id":id,"ok":true,"result":result})
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut line = Vec::new();
    let mut ready = false;
    let mut transfers = Transfers::new();
    loop {
        line.clear();
        let bytes = input.by_ref().take((MAX_LINE + 1) as u64).read_until(b'\n', &mut line)?;
        if bytes == 0 { return Err("host closed stdin".into()); }
        if line.len() > MAX_LINE || !line.ends_with(b"\n") { return Err("invalid or oversized protocol line".into()); }
        let message: Value = serde_json::from_slice(&line)?;
        if message.get("v").and_then(Value::as_u64) != Some(2) { return Err("unsupported protocol version".into()); }
        match (ready, message.get("type").and_then(Value::as_str)) {
            (false, Some("hello")) => { output.write_all(b"{\"v\":2,\"type\":\"ready\"}\n")?; output.flush()?; ready = true; }
            (true, Some("stop")) => return Ok(()),
            (true, Some("request")) => {
                let id = message.get("id").and_then(Value::as_str).filter(|id| !id.is_empty() && id.len() <= 128).ok_or("invalid request id")?;
                let reply = response(id, message.get("method").and_then(Value::as_str), message.get("params"), &mut transfers);
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
            _ => return Err("unexpected protocol message".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_requests_validate_and_decode_without_clipboard() {
        use image::{DynamicImage, ImageFormat, RgbaImage};
        let root = std::env::current_dir().unwrap().join("target").join(format!("image-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("inside")).unwrap();
        let inside = root.join("inside");
        let path = inside.join("image");
        let mut state = Transfers::new();
        let mut writer = |w, h, pixels: Vec<u8>| { assert_eq!((w, h, pixels.len()), (2, 2, 16)); Ok(()) };
        for (format, mime) in [(ImageFormat::Png, "image/png"), (ImageFormat::Jpeg, "image/jpeg"), (ImageFormat::WebP, "image/webp")] {
            let mut output = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 2, image::Rgba([20, 30, 40, 255]))).write_to(&mut output, format).unwrap();
            let bytes = output.into_inner();
            std::fs::write(&path, &bytes).unwrap();
            let params = json!({"path": path, "mime": mime, "size": bytes.len()});
            let call = |params: &Value, dir: Option<&Path>, state: &mut Transfers, writer: &mut dyn FnMut(u32,u32,Vec<u8>)->Result<(),()>| response_with_writer("t", Some("clipboard.write.image"), Some(params), state, dir, writer);
            assert_eq!(call(&params, Some(&inside), &mut state, &mut writer)["result"], json!({}));
            assert_eq!(call(&params, None, &mut state, &mut writer)["error"]["code"], "blob_dir_unavailable");
            let mut bad = params.clone(); bad["extra"] = json!(true);
            assert_eq!(call(&bad, Some(&inside), &mut state, &mut writer)["error"]["code"], "invalid_params");
            let mut bad = params.clone(); bad["size"] = json!(bytes.len() + 1);
            assert_eq!(call(&bad, Some(&inside), &mut state, &mut writer)["error"]["code"], "invalid_params");
            bad["size"] = json!(MAX_IMAGE_FILE + 1);
            assert_eq!(call(&bad, Some(&inside), &mut state, &mut writer)["error"]["code"], "invalid_params");
            let mut bad = params.clone(); bad["mime"] = json!(if mime == "image/png" { "image/jpeg" } else { "image/png" });
            assert_eq!(call(&bad, Some(&inside), &mut state, &mut writer)["error"]["code"], "invalid_image");
            assert_eq!(call(&params, Some(&inside), &mut state, &mut |_,_,_| Err(()))["error"]["code"], "clipboard_unavailable");
        }
        let outside = root.join("outside"); std::fs::write(&outside, b"outside").unwrap();
        for p in [outside.clone(), inside.join("..").join("outside")] {
            let params = json!({"path":p,"mime":"image/png","size":7});
            assert_eq!(image_data(params.as_object().unwrap(), Some(&inside)).unwrap_err().0, "invalid_params");
        }
        let link = inside.join("link");
        match std::os::windows::fs::symlink_file(&outside, &link) {
            Ok(()) => {
                let params = json!({"path":link,"mime":"image/png","size":7});
                assert_eq!(image_data(params.as_object().unwrap(), Some(&inside)).unwrap_err().0, "invalid_params");
            }
            Err(error) if error.raw_os_error() == Some(1314) => eprintln!("Symlink test skipped: Windows symlink privilege unavailable"),
            Err(error) => panic!("Could not create symlink: {error}"),
        }
        let corrupt = b"\x89PNG\r\n\x1a\nnot an image"; std::fs::write(&path, corrupt).unwrap();
        let params = json!({"path":path,"mime":"image/png","size":corrupt.len()});
        assert_eq!(image_data(params.as_object().unwrap(), Some(&inside)).unwrap_err().0, "invalid_image");
    }
    #[test]
    fn huge_png_header_is_rejected_before_decode() {
        let root = std::env::current_dir().unwrap().join("target").join(format!("image-bomb-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("bomb.png");
        let mut output = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(1, 1)).write_to(&mut output, image::ImageFormat::Png).unwrap();
        let mut bytes = output.into_inner();
        bytes[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        let mut crc = !0u32;
        for &byte in &bytes[12..29] {
            crc ^= u32::from(byte);
            for _ in 0..8 { crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1)); }
        }
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let params = json!({"path":path,"mime":"image/png","size":bytes.len()});
        assert_eq!(image_data(params.as_object().unwrap(), Some(&root)).unwrap_err().0, "image_too_large");
    }
    #[test]
    fn escaped_snapshot_chunks_remain_bounded_and_ordered() {
        let mut state = Transfers::new();
        let text = "\u{1}".repeat(MAX_TEXT);
        state.insert("secret".into(), Transfer { expected: text.len(), text, offset: 0, write: false, touched: Instant::now() });
        let mut offset = 0;
        while offset < MAX_TEXT {
            let reply = request(&mut state, "clipboard.read.chunk", json!({"transfer":"secret","offset":offset}));
            assert!(serde_json::to_vec(&reply).unwrap().len() < 32768);
            let part = reply["result"]["text"].as_str().unwrap();
            assert_eq!(part.len(), MAX_CHUNK);
            offset += part.len();
            assert_eq!(reply["result"]["done"], offset == MAX_TEXT);
        }
        assert_eq!(request(&mut state, "clipboard.cancel", json!({"transfer":"secret"}))["ok"], true);
    }
    fn request(state: &mut Transfers, method: &str, params: Value) -> Value { response("test", Some(method), Some(&params), state) }
    #[test]
    fn bounded_ordered_unicode_writes() {
        let mut state = Transfers::new();
        let begin = request(&mut state, "clipboard.write.begin", json!({"length":262144}));
        let token = begin["result"]["transfer"].as_str().unwrap().to_owned();
        assert_eq!(request(&mut state, "clipboard.write.chunk", json!({"transfer":token,"offset":0,"text":"😀"}))["ok"], true);
        assert_eq!(request(&mut state, "clipboard.write.chunk", json!({"transfer":token,"offset":0,"text":"x"}))["ok"], false);
        assert!(state.is_empty());
        assert_eq!(request(&mut state, "clipboard.write.begin", json!({"length":262145}))["ok"], false);
    }
    #[test]
    fn incomplete_nul_and_expired_transfers_are_discarded() {
        let mut state = Transfers::new();
        let begin = request(&mut state, "clipboard.write.begin", json!({"length":4}));
        let token = begin["result"]["transfer"].as_str().unwrap().to_owned();
        assert_eq!(request(&mut state, "clipboard.write.commit", json!({"transfer":token}))["ok"], false);
        let begin = request(&mut state, "clipboard.write.begin", json!({"length":4}));
        let token = begin["result"]["transfer"].as_str().unwrap().to_owned();
        assert_eq!(request(&mut state, "clipboard.write.chunk", json!({"transfer":token,"offset":0,"text":"\0"}))["ok"], false);
        let begin = request(&mut state, "clipboard.write.begin", json!({"length":0}));
        let token = begin["result"]["transfer"].as_str().unwrap().to_owned();
        state.get_mut(&token).unwrap().touched = Instant::now() - Duration::from_secs(61);
        assert_eq!(request(&mut state, "clipboard.cancel", json!({"transfer":token}))["ok"], false);
        assert!(state.is_empty());
    }
}

fn main() {
    if let Err(error) = run() { eprintln!("clipboard plugin: {error}"); std::process::exit(1); }
}
