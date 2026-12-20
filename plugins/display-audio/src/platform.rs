#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::Once;

    use serde_json::{json, Value};
    use windows::core::{Error as WindowsError, Interface, IUnknown, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Devices::Display::{
        DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, SetDisplayConfig, SetMonitorBrightness,
        PHYSICAL_MONITOR, SDC_APPLY, SDC_TOPOLOGY_CLONE, SDC_TOPOLOGY_EXTEND,
        SDC_TOPOLOGY_EXTERNAL, SDC_TOPOLOGY_INTERNAL,
    };
    use windows::Win32::Foundation::{BOOL, LPARAM, RECT, WIN32_ERROR, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice,
        IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };
    use windows::Win32::System::Power::{
        SetThreadExecutionState, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
    use windows::Win32::UI::WindowsAndMessaging::{
        PostMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND,
    };

    use crate::protocol::{
        map_ddc_brightness_to_percent, map_percent_to_ddc_brightness, percent_to_scalar,
        scalar_to_percent, Action, AudioFlow, DisplayMode, RequestError, ScreenAction,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const MONITORINFOF_PRIMARY: u32 = 1;

    // PKEY_Device_FriendlyName = {a45c254e-df1c-4efd-8020-67d146a850e0}, 14
    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c_254e_df1c_4efd_8020_67d1_46a8_50e0),
        pid: 14,
    };

    // Undocumented COM class/interface used by Windows Sound Settings, EarTrumpet, and SoundSwitch.
    const CLSID_POLICY_CONFIG_CLIENT: GUID =
        GUID::from_u128(0x870a_f99c_171d_4f9e_af0d_e63d_f40c_2bc9);
    const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf867_9f50_850a_41cf_9c72_430f_2902_90c8);

    #[repr(C)]
    struct IPolicyConfigVtbl {
        // IUnknown (0..=2)
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // IPolicyConfig (3..=12) — unused slots kept to preserve exact vtable offsets
        _get_mix_format: *const c_void,
        _get_device_format: *const c_void,
        _reset_device_format: *const c_void,
        _set_device_format: *const c_void,
        _get_processing_period: *const c_void,
        _set_processing_period: *const c_void,
        _get_share_mode: *const c_void,
        _set_share_mode: *const c_void,
        _get_property_value: *const c_void,
        _set_property_value: *const c_void,
        // Slot 13: SetDefaultEndpoint(LPCWSTR wszDeviceId, ERole role)
        set_default_endpoint:
            unsafe extern "system" fn(*mut c_void, *const u16, ERole) -> HRESULT,
        // Slot 14: SetEndpointVisibility
        _set_endpoint_visibility: *const c_void,
    }

    #[repr(C)]
    struct RawPolicyConfig {
        vtbl: *const IPolicyConfigVtbl,
    }

    struct PolicyConfigGuard(*mut RawPolicyConfig);

    impl Drop for PolicyConfigGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let release = (*(*self.0).vtbl).release;
                    let _ = release(self.0.cast());
                }
            }
        }
    }

    fn init_com() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        });
    }

    fn win_err(context: &str, error: WindowsError) -> RequestError {
        RequestError::platform(format!("{context}: {error}"))
    }

    fn wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn utf16_slice_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn system32_exe(name: &str) -> Result<std::path::PathBuf, RequestError> {
        let root = std::env::var_os("SystemRoot")
            .ok_or_else(|| RequestError::platform("SystemRoot environment variable unavailable"))?;
        Ok(std::path::PathBuf::from(root).join("System32").join(name))
    }

    fn run_display_switch(mode: DisplayMode) -> Result<(), RequestError> {
        let exe = system32_exe("DisplaySwitch.exe")?;
        let status = Command::new(exe)
            .arg(mode.display_switch_arg())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|err| RequestError::platform(format!("Could not run DisplaySwitch.exe: {err}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(RequestError::platform(format!(
                "DisplaySwitch.exe exited with {status}"
            )))
        }
    }

    fn set_display_mode(mode: DisplayMode) -> Result<Value, RequestError> {
        let topology = match mode {
            DisplayMode::Internal => SDC_TOPOLOGY_INTERNAL,
            DisplayMode::Clone => SDC_TOPOLOGY_CLONE,
            DisplayMode::Extend => SDC_TOPOLOGY_EXTEND,
            DisplayMode::External => SDC_TOPOLOGY_EXTERNAL,
        };
        let code = unsafe { SetDisplayConfig(None, None, SDC_APPLY | topology) };
        if code == 0 {
            return Ok(json!({
                "mode": mode.as_str(),
                "backend": "SetDisplayConfig",
            }));
        }
        let sdc_err = WIN32_ERROR(code as u32);
        // Fall back to DisplaySwitch.exe for drivers/topologies where SetDisplayConfig returns an error.
        match run_display_switch(mode) {
            Ok(()) => Ok(json!({
                "mode": mode.as_str(),
                "backend": "DisplaySwitch.exe",
            })),
            Err(fallback_err) => Err(RequestError::platform(format!(
                "SetDisplayConfig failed ({sdc_err:?}); fallback failed: {}",
                fallback_err.message
            ))),
        }
    }

    unsafe extern "system" fn collect_hmonitors(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<HMONITOR>);
        list.push(hmonitor);
        BOOL(1)
    }

    fn enumerate_hmonitors() -> Vec<HMONITOR> {
        let mut monitors: Vec<HMONITOR> = Vec::new();
        unsafe {
            let ptr = &mut monitors as *mut Vec<HMONITOR> as isize;
            let _ = EnumDisplayMonitors(HDC::default(), None, Some(collect_hmonitors), LPARAM(ptr));
        }
        monitors
    }

    fn monitor_info(hmonitor: HMONITOR) -> Option<MONITORINFOEXW> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _) };
        if ok.as_bool() {
            Some(info)
        } else {
            None
        }
    }

    fn display_mode_status() -> Result<Value, RequestError> {
        let mut monitors = Vec::new();
        for (index, hmon) in enumerate_hmonitors().into_iter().enumerate() {
            if let Some(info) = monitor_info(hmon) {
                let r = info.monitorInfo.rcMonitor;
                let device = utf16_slice_to_string(&info.szDevice);
                monitors.push(json!({
                    "id": format!("display-{index}"),
                    "device": device,
                    "primary": (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                    "width": r.right.saturating_sub(r.left),
                    "height": r.bottom.saturating_sub(r.top),
                    "x": r.left,
                    "y": r.top,
                }));
            }
        }
        Ok(json!({
            "count": monitors.len(),
            "monitors": monitors,
        }))
    }

    fn screen_power(action: ScreenAction) -> Result<Value, RequestError> {
        match action {
            ScreenAction::Off => {
                unsafe {
                    PostMessageW(
                        HWND_BROADCAST,
                        WM_SYSCOMMAND,
                        WPARAM(SC_MONITORPOWER as usize),
                        LPARAM(2),
                    )
                    .map_err(|e| win_err("PostMessageW(SC_MONITORPOWER off)", e))?;
                }
                Ok(json!({ "action": action.as_str(), "sent": true }))
            }
            ScreenAction::Wake => {
                unsafe {
                    let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
                    PostMessageW(
                        HWND_BROADCAST,
                        WM_SYSCOMMAND,
                        WPARAM(SC_MONITORPOWER as usize),
                        LPARAM(-1),
                    )
                    .map_err(|e| win_err("PostMessageW(SC_MONITORPOWER wake)", e))?;

                    // Windows ignores zero-delta (0, 0) mouse moves for waking monitors.
                    // Send a real +1px then -1px relative nudge so the cursor stays put.
                    let nudge = |dx: i32| INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx,
                                dy: 0,
                                mouseData: 0,
                                dwFlags: MOUSEEVENTF_MOVE,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    };
                    let _ = SendInput(&[nudge(1)], size_of::<INPUT>() as i32);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    let _ = SendInput(&[nudge(-1)], size_of::<INPUT>() as i32);
                }
                Ok(json!({ "action": action.as_str(), "sent": true }))
            }
        }
    }

    fn run_powershell(script: &str) -> Result<String, RequestError> {
        let exe = system32_exe("WindowsPowerShell\\v1.0\\powershell.exe")?;
        let output = Command::new(exe)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| RequestError::platform(format!("Could not invoke PowerShell: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(RequestError::platform(if stderr.is_empty() {
                format!("PowerShell exited with {}", output.status)
            } else {
                stderr
            }));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn query_internal_brightness() -> Vec<Value> {
        let script = r#"
$items = @(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | ForEach-Object {
  [pscustomobject]@{ instance = $_.InstanceName; current = [int]$_.CurrentBrightness }
})
if ($items.Count -gt 0) { $items | ConvertTo-Json -Compress }
"#;
        let Ok(raw) = run_powershell(script) else {
            return Vec::new();
        };
        if raw.is_empty() {
            return Vec::new();
        }
        let parsed: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        let list = match parsed {
            Value::Array(arr) => arr,
            obj @ Value::Object(_) => vec![obj],
            _ => return Vec::new(),
        };
        list.into_iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let current = item.get("current")?.as_u64()?.min(100) as u8;
                let instance = item
                    .get("instance")
                    .and_then(Value::as_str)
                    .unwrap_or("Internal Display");
                Some(json!({
                    "id": format!("internal-{idx}"),
                    "name": format!("Internal Display {}", idx + 1),
                    "instance": instance,
                    "kind": "internal",
                    "brightness": current,
                    "min": 0,
                    "max": 100,
                }))
            })
            .collect()
    }

    fn set_internal_brightness(level: u8) -> Result<bool, RequestError> {
        let level = level.min(100);
        let script = format!(
            r#"
$methods = @(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods -ErrorAction SilentlyContinue)
if ($methods.Count -eq 0) {{ 'NONE'; exit 0 }}
foreach ($m in $methods) {{
  Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{ Timeout = 1; Brightness = {level} }} | Out-Null
}}
'OK'
"#
        );
        let out = run_powershell(&script)?;
        Ok(out.lines().any(|line| line.trim() == "OK"))
    }

    fn query_ddc_brightness() -> Vec<Value> {
        let mut results = Vec::new();
        for (mon_idx, hmon) in enumerate_hmonitors().into_iter().enumerate() {
            let mut count = 0u32;
            if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) }.is_err()
                || count == 0
            {
                continue;
            }
            let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
            if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut physical) }.is_err() {
                continue;
            }
            for (phys_idx, pm) in physical.iter().enumerate() {
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                let ok = unsafe {
                    GetMonitorBrightness(pm.hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b)
                };
                if ok != 0 && max_b > min_b {
                    let desc_buf = pm.szPhysicalMonitorDescription;
                    let desc = utf16_slice_to_string(&desc_buf);
                    let name = if desc.trim().is_empty() {
                        format!("External Monitor {}-{}", mon_idx + 1, phys_idx + 1)
                    } else {
                        desc.trim().to_string()
                    };
                    results.push(json!({
                        "id": format!("ddc-{mon_idx}-{phys_idx}"),
                        "name": name,
                        "kind": "external",
                        "brightness": map_ddc_brightness_to_percent(cur_b, min_b, max_b),
                        "min": min_b,
                        "max": max_b,
                    }));
                }
            }
            let _ = unsafe { DestroyPhysicalMonitors(&physical) };
        }
        results
    }

    fn set_ddc_brightness(level: u8, target_id: Option<&str>) -> (Vec<String>, Vec<String>) {
        let mut updated = Vec::new();
        let mut skipped = Vec::new();
        for (mon_idx, hmon) in enumerate_hmonitors().into_iter().enumerate() {
            let mut count = 0u32;
            if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) }.is_err()
                || count == 0
            {
                continue;
            }
            let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
            if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut physical) }.is_err() {
                continue;
            }
            for (phys_idx, pm) in physical.iter().enumerate() {
                let id = format!("ddc-{mon_idx}-{phys_idx}");
                if let Some(target) = target_id {
                    if target != "all" && target != id {
                        continue;
                    }
                }
                let mut min_b = 0u32;
                let mut cur_b = 0u32;
                let mut max_b = 0u32;
                let ok = unsafe {
                    GetMonitorBrightness(pm.hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b)
                };
                if ok == 0 || max_b <= min_b {
                    skipped.push(id);
                    continue;
                }
                let new_val = map_percent_to_ddc_brightness(level, min_b, max_b);
                let set_ok = unsafe { SetMonitorBrightness(pm.hPhysicalMonitor, new_val) };
                if set_ok != 0 {
                    updated.push(id);
                } else {
                    skipped.push(id);
                }
            }
            let _ = unsafe { DestroyPhysicalMonitors(&physical) };
        }
        (updated, skipped)
    }

    fn brightness_get() -> Result<Value, RequestError> {
        let mut monitors = query_internal_brightness();
        monitors.extend(query_ddc_brightness());
        Ok(json!({
            "supported": !monitors.is_empty(),
            "monitors": monitors,
        }))
    }

    fn brightness_set(level: u8, monitor_id: Option<&str>) -> Result<Value, RequestError> {
        let level = level.min(100);
        let mut updated = Vec::new();
        let mut skipped = Vec::new();

        let wants_internal = match monitor_id {
            None | Some("all") => true,
            Some(id) => id.starts_with("internal-"),
        };
        let wants_ddc = match monitor_id {
            None | Some("all") => true,
            Some(id) => id.starts_with("ddc-"),
        };

        if !wants_internal && !wants_ddc {
            return Err(RequestError::not_found(
                "No controllable monitor matches the given monitorId",
            ));
        }

        if wants_internal {
            match set_internal_brightness(level) {
                Ok(true) => updated.push("internal-0".to_string()),
                Ok(false) => {
                    if monitor_id.is_some() && !wants_ddc {
                        return Err(RequestError::unsupported(
                            "No WMI-controllable internal display was found",
                        ));
                    }
                }
                Err(err) => {
                    if monitor_id.is_some() && !wants_ddc {
                        return Err(err);
                    }
                    skipped.push("internal-0".to_string());
                }
            }
        }

        if wants_ddc {
            let (ddc_updated, ddc_skipped) = set_ddc_brightness(level, monitor_id);
            updated.extend(ddc_updated);
            skipped.extend(ddc_skipped);
        }

        if updated.is_empty() {
            return Err(RequestError::unsupported(
                "No controllable monitor accepted the brightness change (DDC/CI or WMI unavailable)",
            ));
        }

        Ok(json!({
            "level": level,
            "updated": updated,
            "skipped": skipped,
        }))
    }

    fn audio_enumerator() -> Result<IMMDeviceEnumerator, RequestError> {
        init_com();
        unsafe {
            CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)
                .map_err(|e| win_err("CoCreateInstance(MMDeviceEnumerator)", e))
        }
    }

    fn flow_to_win(flow: AudioFlow) -> EDataFlow {
        match flow {
            AudioFlow::Output => eRender,
            AudioFlow::Input => eCapture,
        }
    }

    fn device_id_string(device: &IMMDevice) -> Result<String, RequestError> {
        unsafe {
            let raw: PWSTR = device
                .GetId()
                .map_err(|e| win_err("IMMDevice::GetId", e))?;
            let id = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0.cast()));
            Ok(id)
        }
    }

    fn device_friendly_name(device: &IMMDevice) -> String {
        unsafe {
            let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
                return "Unknown audio device".to_string();
            };
            let Ok(mut prop) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) else {
                return "Unknown audio device".to_string();
            };
            let name = match PropVariantToStringAlloc(&prop) {
                Ok(pwstr) => {
                    let text = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.0.cast()));
                    text
                }
                Err(_) => String::new(),
            };
            let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut prop);
            if name.trim().is_empty() {
                "Unknown audio device".to_string()
            } else {
                name
            }
        }
    }

    fn default_device_id(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
        unsafe {
            enumerator
                .GetDefaultAudioEndpoint(flow, eMultimedia)
                .ok()
                .and_then(|dev| device_id_string(&dev).ok())
        }
    }

    fn endpoint_volume_state(device: &IMMDevice) -> (Option<u8>, Option<bool>) {
        unsafe {
            let Ok(ep) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
                return (None, None);
            };
            let level = ep.GetMasterVolumeLevelScalar().ok().map(scalar_to_percent);
            let muted = ep.GetMute().ok().map(|b| b.0 != 0);
            (level, muted)
        }
    }

    fn list_flow_devices(
        enumerator: &IMMDeviceEnumerator,
        flow: AudioFlow,
    ) -> Result<(Vec<Value>, Option<String>), RequestError> {
        let win_flow = flow_to_win(flow);
        let default_id = default_device_id(enumerator, win_flow);
        let collection = unsafe {
            enumerator
                .EnumAudioEndpoints(win_flow, DEVICE_STATE_ACTIVE)
                .map_err(|e| win_err("EnumAudioEndpoints", e))?
        };
        let count = unsafe {
            collection
                .GetCount()
                .map_err(|e| win_err("IMMDeviceCollection::GetCount", e))?
        };
        let mut devices = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(device) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Ok(id) = device_id_string(&device) else {
                continue;
            };
            let name = device_friendly_name(&device);
            let is_default = default_id.as_deref() == Some(id.as_str());
            let (level, muted) = endpoint_volume_state(&device);
            devices.push(json!({
                "id": id,
                "name": name,
                "flow": flow.as_str(),
                "isDefault": is_default,
                "level": level,
                "muted": muted,
            }));
        }
        Ok((devices, default_id))
    }

    fn audio_devices_list() -> Result<Value, RequestError> {
        let enumerator = audio_enumerator()?;
        let (outputs, default_output_id) = list_flow_devices(&enumerator, AudioFlow::Output)?;
        let (inputs, default_input_id) = list_flow_devices(&enumerator, AudioFlow::Input)?;
        Ok(json!({
            "outputs": outputs,
            "inputs": inputs,
            "defaultOutputId": default_output_id,
            "defaultInputId": default_input_id,
        }))
    }

    fn resolve_device(
        enumerator: &IMMDeviceEnumerator,
        flow: AudioFlow,
        device_id: Option<&str>,
    ) -> Result<(IMMDevice, String), RequestError> {
        match device_id {
            Some(id) => {
                let wide = wide_null(id);
                let device = unsafe {
                    enumerator
                        .GetDevice(PCWSTR(wide.as_ptr()))
                        .map_err(|_| RequestError::not_found("Audio device not found"))?
                };
                Ok((device, id.to_string()))
            }
            None => {
                let device = unsafe {
                    enumerator
                        .GetDefaultAudioEndpoint(flow_to_win(flow), eMultimedia)
                        .map_err(|e| win_err("GetDefaultAudioEndpoint", e))?
                };
                let id = device_id_string(&device)?;
                Ok((device, id))
            }
        }
    }

    fn set_default_endpoint(device_id: &str) -> Result<(), RequestError> {
        init_com();
        unsafe {
            let unknown: IUnknown =
                CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None::<&IUnknown>, CLSCTX_ALL)
                    .map_err(|e| win_err("CoCreateInstance(PolicyConfigClient)", e))?;
            let mut iface_ptr: *mut c_void = std::ptr::null_mut();
            let hr = unknown.query(&IID_IPOLICY_CONFIG, &mut iface_ptr);
            if hr.is_err() || iface_ptr.is_null() {
                return Err(RequestError::unsupported(format!(
                    "IPolicyConfig is unavailable on this Windows version ({hr:?})"
                )));
            }
            let guard = PolicyConfigGuard(iface_ptr.cast());
            let set_fn = (*(*guard.0).vtbl).set_default_endpoint;
            let wide = wide_null(device_id);
            for role in [eConsole, eMultimedia, eCommunications] {
                let role_hr = set_fn(guard.0.cast(), wide.as_ptr(), role);
                if role_hr.is_err() {
                    return Err(RequestError::platform(format!(
                        "SetDefaultEndpoint failed for role {:?}: {role_hr:?}",
                        role
                    )));
                }
            }
        }
        Ok(())
    }

    fn audio_device_set_default(
        device_id: &str,
        flow: Option<AudioFlow>,
    ) -> Result<Value, RequestError> {
        let enumerator = audio_enumerator()?;
        let wide = wide_null(device_id);
        let device = unsafe {
            enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .map_err(|_| RequestError::not_found("Audio device not found"))?
        };
        let state = unsafe {
            device
                .GetState()
                .map_err(|e| win_err("IMMDevice::GetState", e))?
        };
        if state != DEVICE_STATE_ACTIVE {
            return Err(RequestError::invalid("Audio device is not currently active"));
        }
        let name = device_friendly_name(&device);
        set_default_endpoint(device_id)?;
        Ok(json!({
            "deviceId": device_id,
            "name": name,
            "flow": flow.map(AudioFlow::as_str),
            "default": true,
        }))
    }

    fn endpoint_response(
        device: &IMMDevice,
        device_id: &str,
        flow: AudioFlow,
        ep: &IAudioEndpointVolume,
    ) -> Result<Value, RequestError> {
        unsafe {
            let level = scalar_to_percent(
                ep.GetMasterVolumeLevelScalar()
                    .map_err(|e| win_err("GetMasterVolumeLevelScalar", e))?,
            );
            let muted = ep
                .GetMute()
                .map_err(|e| win_err("GetMute", e))?
                .0
                != 0;
            Ok(json!({
                "deviceId": device_id,
                "name": device_friendly_name(device),
                "flow": flow.as_str(),
                "level": level,
                "muted": muted,
            }))
        }
    }

    fn audio_volume_get(flow: AudioFlow, device_id: Option<&str>) -> Result<Value, RequestError> {
        let enumerator = audio_enumerator()?;
        let (device, id) = resolve_device(&enumerator, flow, device_id)?;
        let ep: IAudioEndpointVolume = unsafe {
            device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| win_err("Activate(IAudioEndpointVolume)", e))?
        };
        endpoint_response(&device, &id, flow, &ep)
    }

    fn audio_volume_set(
        flow: AudioFlow,
        device_id: Option<&str>,
        level: u8,
    ) -> Result<Value, RequestError> {
        let enumerator = audio_enumerator()?;
        let (device, id) = resolve_device(&enumerator, flow, device_id)?;
        let ep: IAudioEndpointVolume = unsafe {
            device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| win_err("Activate(IAudioEndpointVolume)", e))?
        };
        unsafe {
            ep.SetMasterVolumeLevelScalar(percent_to_scalar(level), &GUID::zeroed())
                .map_err(|e| win_err("SetMasterVolumeLevelScalar", e))?;
        }
        endpoint_response(&device, &id, flow, &ep)
    }

    fn audio_mute_set(
        flow: AudioFlow,
        device_id: Option<&str>,
        muted: Option<bool>,
    ) -> Result<Value, RequestError> {
        let enumerator = audio_enumerator()?;
        let (device, id) = resolve_device(&enumerator, flow, device_id)?;
        let ep: IAudioEndpointVolume = unsafe {
            device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| win_err("Activate(IAudioEndpointVolume)", e))?
        };
        unsafe {
            let target = match muted {
                Some(value) => value,
                None => ep.GetMute().map_err(|e| win_err("GetMute", e))?.0 == 0,
            };
            ep.SetMute(BOOL(if target { 1 } else { 0 }), &GUID::zeroed())
                .map_err(|e| win_err("SetMute", e))?;
        }
        endpoint_response(&device, &id, flow, &ep)
    }

    pub fn run(action: Action) -> Result<Value, RequestError> {
        match action {
            Action::DisplayModeSet(mode) => set_display_mode(mode),
            Action::DisplayModeStatus => display_mode_status(),
            Action::ScreenPower(action) => screen_power(action),
            Action::BrightnessGet => brightness_get(),
            Action::BrightnessSet { level, monitor_id } => {
                brightness_set(level, monitor_id.as_deref())
            }
            Action::AudioDevicesList => audio_devices_list(),
            Action::AudioDeviceSetDefault { device_id, flow } => {
                audio_device_set_default(&device_id, flow)
            }
            Action::AudioVolumeGet { flow, device_id } => {
                audio_volume_get(flow, device_id.as_deref())
            }
            Action::AudioVolumeSet {
                flow,
                device_id,
                level,
            } => audio_volume_set(flow, device_id.as_deref(), level),
            Action::AudioMuteSet {
                flow,
                device_id,
                muted,
            } => audio_mute_set(flow, device_id.as_deref(), muted),
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use serde_json::Value;

    use crate::protocol::{Action, RequestError};

    pub fn run(_action: Action) -> Result<Value, RequestError> {
        Err(RequestError::platform(
            "Display & Audio controls are only implemented for Windows",
        ))
    }
}

pub use imp::run;
