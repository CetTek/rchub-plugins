mod platform;
mod protocol;

use std::io::{self, BufRead, Read, Write};

use serde_json::Value;

use protocol::{make_response, parse_action, MAX_LINE};

fn handle_request(method: &str, params: &Value) -> Result<Value, protocol::RequestError> {
    let action = parse_action(method, params)?;
    platform::run(action)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut line = Vec::new();
    let mut ready = false;

    loop {
        line.clear();
        let bytes = input
            .by_ref()
            .take((MAX_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if bytes == 0 {
            return Err("host closed stdin".into());
        }
        if line.len() > MAX_LINE || !line.ends_with(b"\n") {
            return Err("invalid or oversized protocol line".into());
        }
        let message: Value = serde_json::from_slice(&line)?;
        if message.get("v").and_then(Value::as_u64) != Some(2) {
            return Err("unsupported protocol version".into());
        }
        match (ready, message.get("type").and_then(Value::as_str)) {
            (false, Some("hello")) => {
                output.write_all(b"{\"v\":2,\"type\":\"ready\"}\n")?;
                output.flush()?;
                ready = true;
            }
            (true, Some("stop")) => return Ok(()),
            (true, Some("request")) => {
                let id = message
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or("request requires a nonempty string id")?;
                let result = handle_request(
                    message.get("method").and_then(Value::as_str).unwrap_or(""),
                    message.get("params").unwrap_or(&Value::Null),
                );
                let response = make_response(id, result);
                serde_json::to_writer(&mut output, &response)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
            _ => return Err("unexpected protocol message".into()),
        }
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("display-audio plugin: {error}");
        std::process::exit(1);
    }
}
