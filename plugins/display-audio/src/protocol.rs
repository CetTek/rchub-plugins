use serde_json::{json, Map, Value};

pub const MAX_LINE: usize = 64 * 1024;
pub const MAX_ID_LEN: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMode {
    Internal,
    Clone,
    Extend,
    External,
}

impl DisplayMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "internal" => Some(Self::Internal),
            "clone" => Some(Self::Clone),
            "extend" => Some(Self::Extend),
            "external" => Some(Self::External),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Clone => "clone",
            Self::Extend => "extend",
            Self::External => "external",
        }
    }

    pub fn display_switch_arg(self) -> &'static str {
        match self {
            Self::Internal => "/internal",
            Self::Clone => "/clone",
            Self::Extend => "/extend",
            Self::External => "/external",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenAction {
    Off,
    Wake,
}

impl ScreenAction {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "wake" => Some(Self::Wake),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Wake => "wake",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFlow {
    Output,
    Input,
}

impl AudioFlow {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "output" | "render" | "playback" => Some(Self::Output),
            "input" | "capture" | "microphone" => Some(Self::Input),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Input => "input",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    DisplayModeSet(DisplayMode),
    DisplayModeStatus,
    ScreenPower(ScreenAction),
    BrightnessGet,
    BrightnessSet {
        level: u8,
        monitor_id: Option<String>,
    },
    AudioDevicesList,
    AudioDeviceSetDefault {
        device_id: String,
        flow: Option<AudioFlow>,
    },
    AudioVolumeGet {
        flow: AudioFlow,
        device_id: Option<String>,
    },
    AudioVolumeSet {
        flow: AudioFlow,
        device_id: Option<String>,
        level: u8,
    },
    AudioMuteSet {
        flow: AudioFlow,
        device_id: Option<String>,
        muted: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestError {
    pub code: &'static str,
    pub message: String,
}

impl RequestError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_params",
            message: message.into(),
        }
    }

    pub fn method_not_found() -> Self {
        Self {
            code: "method_not_found",
            message: "Unknown method".to_string(),
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            code: "unsupported",
            message: message.into(),
        }
    }

    pub fn platform(message: impl Into<String>) -> Self {
        Self {
            code: "platform_error",
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: "not_found",
            message: message.into(),
        }
    }

    pub fn into_json(self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

#[cfg(test)]
pub fn clamp_percent(value: i64) -> u8 {
    value.clamp(0, 100) as u8
}

pub fn scalar_to_percent(scalar: f32) -> u8 {
    if !scalar.is_finite() {
        return 0;
    }
    ((scalar * 100.0).round() as i64).clamp(0, 100) as u8
}

pub fn percent_to_scalar(percent: u8) -> f32 {
    (percent.min(100) as f32) / 100.0
}

pub fn parse_percent(value: Option<&Value>, field: &str) -> Result<u8, RequestError> {
    match value.and_then(Value::as_u64) {
        Some(level @ 0..=100) => Ok(level as u8),
        _ => Err(RequestError::invalid(format!(
            "{field} must be an integer from 0 to 100"
        ))),
    }
}

pub fn parse_id(value: Option<&Value>, field: &str) -> Result<String, RequestError> {
    let raw = value
        .and_then(Value::as_str)
        .ok_or_else(|| RequestError::invalid(format!("{field} must be a non-empty string")))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || trimmed.chars().any(char::is_control) {
        return Err(RequestError::invalid(format!(
            "{field} must be a valid non-empty string (max {MAX_ID_LEN} bytes)"
        )));
    }
    Ok(trimmed.to_string())
}

fn ensure_only_keys(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), RequestError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(RequestError::invalid(format!("Unexpected parameter: {key}")));
        }
    }
    Ok(())
}

fn parse_optional_flow(object: &Map<String, Value>) -> Result<Option<AudioFlow>, RequestError> {
    match object.get("flow") {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(AudioFlow::parse)
            .map(Some)
            .ok_or_else(|| RequestError::invalid("flow must be 'output' or 'input'")),
    }
}

fn parse_optional_id(object: &Map<String, Value>, field: &str) -> Result<Option<String>, RequestError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => parse_id(Some(value), field).map(Some),
    }
}

pub fn parse_action(method: &str, params: &Value) -> Result<Action, RequestError> {
    let object = params
        .as_object()
        .ok_or_else(|| RequestError::invalid("params must be an object"))?;

    match method {
        "display.mode.set" => {
            ensure_only_keys(object, &["mode"])?;
            let mode = object
                .get("mode")
                .and_then(Value::as_str)
                .and_then(DisplayMode::parse)
                .ok_or_else(|| {
                    RequestError::invalid("mode must be internal, clone, extend or external")
                })?;
            Ok(Action::DisplayModeSet(mode))
        }
        "display.mode.status" => {
            ensure_only_keys(object, &[])?;
            Ok(Action::DisplayModeStatus)
        }
        "screen.power" => {
            ensure_only_keys(object, &["action"])?;
            let action = object
                .get("action")
                .and_then(Value::as_str)
                .and_then(ScreenAction::parse)
                .ok_or_else(|| RequestError::invalid("action must be 'off' or 'wake'"))?;
            Ok(Action::ScreenPower(action))
        }
        "brightness.get" => {
            ensure_only_keys(object, &[])?;
            Ok(Action::BrightnessGet)
        }
        "brightness.set" => {
            ensure_only_keys(object, &["level", "monitorId"])?;
            let level = parse_percent(object.get("level"), "level")?;
            let monitor_id = parse_optional_id(object, "monitorId")?;
            Ok(Action::BrightnessSet { level, monitor_id })
        }
        "audio.devices.list" => {
            ensure_only_keys(object, &[])?;
            Ok(Action::AudioDevicesList)
        }
        "audio.device.set_default" => {
            ensure_only_keys(object, &["deviceId", "flow"])?;
            let device_id = parse_id(object.get("deviceId"), "deviceId")?;
            let flow = parse_optional_flow(object)?;
            Ok(Action::AudioDeviceSetDefault { device_id, flow })
        }
        "audio.volume.get" => {
            ensure_only_keys(object, &["flow", "deviceId"])?;
            let flow = parse_optional_flow(object)?.unwrap_or(AudioFlow::Output);
            let device_id = parse_optional_id(object, "deviceId")?;
            Ok(Action::AudioVolumeGet { flow, device_id })
        }
        "audio.volume.set" => {
            ensure_only_keys(object, &["level", "flow", "deviceId"])?;
            let level = parse_percent(object.get("level"), "level")?;
            let flow = parse_optional_flow(object)?.unwrap_or(AudioFlow::Output);
            let device_id = parse_optional_id(object, "deviceId")?;
            Ok(Action::AudioVolumeSet {
                flow,
                device_id,
                level,
            })
        }
        "audio.mute.set" => {
            ensure_only_keys(object, &["muted", "flow", "deviceId"])?;
            let flow = parse_optional_flow(object)?.unwrap_or(AudioFlow::Output);
            let device_id = parse_optional_id(object, "deviceId")?;
            let muted = match object.get("muted") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_bool()
                        .ok_or_else(|| RequestError::invalid("muted must be a boolean"))?,
                ),
            };
            Ok(Action::AudioMuteSet {
                flow,
                device_id,
                muted,
            })
        }
        _ => Err(RequestError::method_not_found()),
    }
}

pub fn make_response(id: &str, result: Result<Value, RequestError>) -> Value {
    match result {
        Ok(value) => json!({
            "v": 2,
            "type": "response",
            "id": id,
            "ok": true,
            "result": value,
        }),
        Err(error) => json!({
            "v": 2,
            "type": "response",
            "id": id,
            "ok": false,
            "error": error.into_json(),
        }),
    }
}

pub fn map_ddc_brightness_to_percent(current: u32, min: u32, max: u32) -> u8 {
    if max <= min {
        return 0;
    }
    let clamped = current.clamp(min, max);
    let ratio = (clamped - min) as f64 / (max - min) as f64;
    (ratio * 100.0).round().clamp(0.0, 100.0) as u8
}

pub fn map_percent_to_ddc_brightness(percent: u8, min: u32, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let clamped = percent.min(100) as f64;
    let raw = min as f64 + (clamped / 100.0) * (max - min) as f64;
    (raw.round() as u32).clamp(min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_mode_mapping_and_args() {
        for (raw, mode, arg) in [
            ("internal", DisplayMode::Internal, "/internal"),
            ("clone", DisplayMode::Clone, "/clone"),
            ("extend", DisplayMode::Extend, "/extend"),
            ("external", DisplayMode::External, "/external"),
        ] {
            let parsed = DisplayMode::parse(raw).unwrap();
            assert_eq!(parsed, mode);
            assert_eq!(parsed.as_str(), raw);
            assert_eq!(parsed.display_switch_arg(), arg);
        }
        assert!(DisplayMode::parse("mirror").is_none());
        assert!(DisplayMode::parse("").is_none());
    }

    #[test]
    fn parses_display_and_screen_methods() {
        assert_eq!(
            parse_action("display.mode.set", &json!({"mode": "extend"})),
            Ok(Action::DisplayModeSet(DisplayMode::Extend))
        );
        assert_eq!(
            parse_action("display.mode.status", &json!({})),
            Ok(Action::DisplayModeStatus)
        );
        assert_eq!(
            parse_action("screen.power", &json!({"action": "off"})),
            Ok(Action::ScreenPower(ScreenAction::Off))
        );
        assert_eq!(
            parse_action("screen.power", &json!({"action": "wake"})),
            Ok(Action::ScreenPower(ScreenAction::Wake))
        );
        assert_eq!(
            parse_action("display.mode.set", &json!({"mode": "invalid"}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("screen.power", &json!({"action": "sleep"}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("display.mode.status", &json!({"extra": true}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
    }

    #[test]
    fn parses_brightness_and_clamping() {
        assert_eq!(
            parse_action("brightness.get", &json!({})),
            Ok(Action::BrightnessGet)
        );
        assert_eq!(
            parse_action("brightness.set", &json!({"level": 0})),
            Ok(Action::BrightnessSet {
                level: 0,
                monitor_id: None
            })
        );
        assert_eq!(
            parse_action(
                "brightness.set",
                &json!({"level": 80, "monitorId": "internal-0"})
            ),
            Ok(Action::BrightnessSet {
                level: 80,
                monitor_id: Some("internal-0".to_string())
            })
        );
        assert_eq!(
            parse_action("brightness.set", &json!({"level": 101}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("brightness.set", &json!({"level": -1}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("brightness.set", &json!({"level": 42.5}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(clamp_percent(-15), 0);
        assert_eq!(clamp_percent(50), 50);
        assert_eq!(clamp_percent(150), 100);
        assert_eq!(map_ddc_brightness_to_percent(50, 0, 100), 50);
        assert_eq!(map_ddc_brightness_to_percent(75, 50, 150), 25);
        assert_eq!(map_percent_to_ddc_brightness(50, 20, 120), 70);
        assert_eq!(map_percent_to_ddc_brightness(100, 10, 90), 90);
        assert_eq!(map_ddc_brightness_to_percent(5, 10, 10), 0);
        assert_eq!(map_percent_to_ddc_brightness(80, 10, 10), 10);
    }

    #[test]
    fn parses_audio_methods_and_defaults() {
        assert_eq!(
            parse_action("audio.devices.list", &json!({})),
            Ok(Action::AudioDevicesList)
        );
        assert_eq!(
            parse_action(
                "audio.device.set_default",
                &json!({"deviceId": "{0.0.0.00000000}.{abc}", "flow": "input"})
            ),
            Ok(Action::AudioDeviceSetDefault {
                device_id: "{0.0.0.00000000}.{abc}".to_string(),
                flow: Some(AudioFlow::Input)
            })
        );
        assert_eq!(
            parse_action("audio.volume.get", &json!({})),
            Ok(Action::AudioVolumeGet {
                flow: AudioFlow::Output,
                device_id: None
            })
        );
        assert_eq!(
            parse_action(
                "audio.volume.set",
                &json!({"level": 65, "flow": "capture"})
            ),
            Ok(Action::AudioVolumeSet {
                flow: AudioFlow::Input,
                device_id: None,
                level: 65
            })
        );
        assert_eq!(
            parse_action("audio.mute.set", &json!({})),
            Ok(Action::AudioMuteSet {
                flow: AudioFlow::Output,
                device_id: None,
                muted: None
            })
        );
        assert_eq!(
            parse_action("audio.mute.set", &json!({"muted": true, "flow": "input"})),
            Ok(Action::AudioMuteSet {
                flow: AudioFlow::Input,
                device_id: None,
                muted: Some(true)
            })
        );
    }

    #[test]
    fn rejects_invalid_ids_and_unknown_methods() {
        assert_eq!(
            parse_action("audio.device.set_default", &json!({"deviceId": "   "}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("audio.device.set_default", &json!({"deviceId": "abc\ndef"}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("audio.volume.set", &json!({"level": 50, "bad": 1}))
                .unwrap_err()
                .code,
            "invalid_params"
        );
        assert_eq!(
            parse_action("audio.unknown", &json!({})).unwrap_err().code,
            "method_not_found"
        );
        assert_eq!(
            parse_action("audio.devices.list", &Value::Null)
                .unwrap_err()
                .code,
            "invalid_params"
        );
    }

    #[test]
    fn scalar_percent_round_trip_and_non_finite() {
        assert_eq!(scalar_to_percent(0.0), 0);
        assert_eq!(scalar_to_percent(0.556), 56);
        assert_eq!(scalar_to_percent(1.2), 100);
        assert_eq!(scalar_to_percent(-0.3), 0);
        assert_eq!(scalar_to_percent(f32::NAN), 0);
        assert_eq!(scalar_to_percent(f32::INFINITY), 0);
        assert!((percent_to_scalar(50) - 0.5).abs() < 1e-6);
        assert!((percent_to_scalar(200) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn protocol_response_envelope_shape() {
        let ok = make_response("req-1", Ok(json!({"ok": true})));
        assert_eq!(ok["v"], 2);
        assert_eq!(ok["type"], "response");
        assert_eq!(ok["id"], "req-1");
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["result"]["ok"], true);

        let err = make_response("req-2", Err(RequestError::unsupported("no monitor")));
        assert_eq!(err["v"], 2);
        assert_eq!(err["type"], "response");
        assert_eq!(err["id"], "req-2");
        assert_eq!(err["ok"], false);
        assert_eq!(err["error"]["code"], "unsupported");
        assert_eq!(err["error"]["message"], "no monitor");
    }
}
