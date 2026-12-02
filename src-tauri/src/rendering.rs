use std::sync::OnceLock;

use serde::Serialize;

pub const AUTO_GPU_DEVICE: &str = "auto";

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GpuDevice {
    pub id: String,
    pub vendor: String,
    pub kind: String,
    pub driver: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RenderingState {
    pub hardware_acceleration_enabled: bool,
    pub gpu_device: String,
}

static BOOT_STATE: OnceLock<RenderingState> = OnceLock::new();

pub fn boot_state() -> RenderingState {
    BOOT_STATE.get().cloned().unwrap_or_else(|| RenderingState {
        hardware_acceleration_enabled: true,
        gpu_device: AUTO_GPU_DEVICE.to_string(),
    })
}

/// Read the graphics stack the process started with and apply it to the environment.
pub fn apply_startup_env(settings: &serde_json::Value) {
    let acceleration = settings
        .get("hardwareAccelerationEnabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    let gpu_device = settings
        .get("gpuDevice")
        .and_then(|value| value.as_str())
        .unwrap_or(AUTO_GPU_DEVICE)
        .to_string();

    for (key, value) in startup_env(settings) {
        std::env::set_var(key, value);
    }

    let _ = BOOT_STATE.set(RenderingState {
        hardware_acceleration_enabled: acceleration,
        gpu_device,
    });
}

/// The environment the graphics stack needs to honor the saved settings.
pub fn startup_env(settings: &serde_json::Value) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = Vec::new();

    let acceleration = settings
        .get("hardwareAccelerationEnabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    if !acceleration {
        vars.extend(software_rendering_env());
    }

    let device = settings
        .get("gpuDevice")
        .and_then(|value| value.as_str())
        .unwrap_or(AUTO_GPU_DEVICE);
    if device != AUTO_GPU_DEVICE {
        vars.extend(gpu_selection_env(device));
    }

    vars
}

fn software_rendering_env() -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    {
        vec![
            (
                "WEBKIT_DISABLE_COMPOSITING_MODE".to_string(),
                "1".to_string(),
            ),
            (
                "WEBKIT_DISABLE_DMABUF_RENDERER".to_string(),
                "1".to_string(),
            ),
            ("LIBGL_ALWAYS_SOFTWARE".to_string(), "1".to_string()),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut args = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        if !args.split_whitespace().any(|arg| arg == "--disable-gpu") {
            if !args.is_empty() {
                args.push(' ');
            }
            args.push_str("--disable-gpu");
        }
        vec![("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".to_string(), args)]
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Vec::new()
    }
}

fn gpu_selection_env(device: &str) -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    {
        let Some(gpu) = detect_gpus().into_iter().find(|gpu| gpu.id == device) else {
            return Vec::new();
        };
        if gpu.driver == "nvidia" {
            vec![
                ("__NV_PRIME_RENDER_OFFLOAD".to_string(), "1".to_string()),
                (
                    "__GLX_VENDOR_LIBRARY_NAME".to_string(),
                    "nvidia".to_string(),
                ),
            ]
        } else {
            vec![("DRI_PRIME".to_string(), gpu.id)]
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        Vec::new()
    }
}

pub fn detect_gpus() -> Vec<GpuDevice> {
    #[cfg(target_os = "linux")]
    {
        detect_gpus_linux()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
fn detect_gpus_linux() -> Vec<GpuDevice> {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut cards: Vec<(u32, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(index) = name
            .strip_prefix("card")
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        cards.push((index, entry.path()));
    }
    cards.sort_by_key(|(index, _)| *index);
    cards
        .into_iter()
        .filter_map(|(_, path)| read_card(&path))
        .collect()
}

#[cfg(target_os = "linux")]
fn read_card(path: &std::path::Path) -> Option<GpuDevice> {
    let vendor_id = read_trimmed(&path.join("device/vendor"))?;
    let uevent = std::fs::read_to_string(path.join("device/uevent")).unwrap_or_default();
    let mut driver = String::new();
    let mut slot = String::new();
    for line in uevent.lines() {
        if let Some(value) = line.strip_prefix("DRIVER=") {
            driver = value.trim().to_string();
        }
        if let Some(value) = line.strip_prefix("PCI_SLOT_NAME=") {
            slot = value.trim().to_string();
        }
    }

    let id = if slot.is_empty() {
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        format!("pci-{}", slot.replace([':', '.'], "_"))
    };

    Some(GpuDevice {
        id,
        vendor: vendor_name(&vendor_id),
        kind: card_kind(path).to_string(),
        driver,
    })
}

#[cfg(target_os = "linux")]
fn card_kind(path: &std::path::Path) -> &'static str {
    let internal = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().contains("-eDP-"))
        })
        .unwrap_or(false);
    if internal {
        "integrated"
    } else {
        "discrete"
    }
}

#[cfg(target_os = "linux")]
fn read_trimmed(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn vendor_name(vendor_id: &str) -> String {
    match vendor_id.trim().to_ascii_lowercase().as_str() {
        "0x8086" => "Intel".to_string(),
        "0x1002" => "AMD".to_string(),
        "0x10de" => "NVIDIA".to_string(),
        other => other.to_string(),
    }
}
