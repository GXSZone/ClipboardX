//! Zero-wakeup Linux DRM sysfs inspection and cross-distro Vulkan ICD / implicit-layer affinity
//! planning for ephemeral UI worker subprocesses.
//!
//! Reads only kernel sysfs metadata under `/sys/class/drm` without opening any `/dev/dri/*` device
//! nodes so runtime-suspended discrete GPUs are never woken. When a multi-GPU machine has at least
//! one active GPU alongside one or more runtime-suspended idle GPUs (no connected outputs and not
//! `boot_vga`), produces environment overrides scoped strictly to the UI child process:
//! - Heterogeneous hybrid GPUs (e.g., AMD/Intel iGPU + suspended NVIDIA dGPU): excludes suspended
//!   vendor ICDs via `VK_DRIVER_FILES` / `VK_ICD_FILENAMES` and disables only suspended-vendor
//!   implicit layers using their declared `disable_environment` entries and `VK_LOADER_LAYERS_DISABLE`.
//! - Homogeneous dual GPUs (e.g., AMD iGPU + suspended AMD dGPU): selects the active device via
//!   Mesa `MESA_VK_DEVICE_SELECT=<vendor>:<device>!` and `DRI_PRIME=0`.
//! - Single-GPU, desktop dGPU, active external display on dGPU, VM, and headless CI setups:
//!   returns zero overrides.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// PCI vendor ID for AMD / ATI graphics adapters.
pub const PCI_VENDOR_AMD: u16 = 0x1002;
/// PCI vendor ID for Intel graphics adapters.
pub const PCI_VENDOR_INTEL: u16 = 0x8086;
/// PCI vendor ID for NVIDIA graphics adapters.
pub const PCI_VENDOR_NVIDIA: u16 = 0x10de;

/// Linux runtime power management state read from `/sys/class/drm/cardN/device/power/runtime_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrmRuntimeStatus {
    Active,
    Suspended,
    Resuming,
    Suspending,
    Unknown,
}

/// Snapshot of a single DRM GPU adapter collected purely from `/sys/class/drm` sysfs text files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmGpuDevice {
    pub card_name: String,
    pub vendor_id: u16,
    pub device_id: u16,
    pub boot_vga: bool,
    pub runtime_status: DrmRuntimeStatus,
    pub has_connected_output: bool,
}

/// Vendor classification used to match Vulkan ICDs and implicit layers against DRM PCI vendors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GpuVendorClass {
    Amd,
    Intel,
    Nvidia,
    Software,
}

impl GpuVendorClass {
    /// Maps a PCI vendor ID to a known Vulkan driver family when applicable.
    pub const fn from_pci_vendor(vendor_id: u16) -> Option<Self> {
        match vendor_id {
            PCI_VENDOR_AMD => Some(Self::Amd),
            PCI_VENDOR_INTEL => Some(Self::Intel),
            PCI_VENDOR_NVIDIA => Some(Self::Nvidia),
            _ => None,
        }
    }
}

/// Parsed metadata for a Vulkan ICD manifest JSON file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VulkanIcdEntry {
    pub path: PathBuf,
    pub library_path: String,
    pub vendor_class: Option<GpuVendorClass>,
    pub arch_hint: Option<&'static str>,
}

/// Parsed metadata for a Vulkan implicit layer manifest JSON file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VulkanImplicitLayerEntry {
    pub path: PathBuf,
    pub name: String,
    pub library_path: String,
    pub vendor_class: Option<GpuVendorClass>,
    pub disable_env: Vec<(String, String)>,
}

/// Relevant pre-existing user environment variables respected before emitting overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExistingGpuEnv {
    pub disable_affinity: bool,
    pub has_vk_driver_override: bool,
    pub has_vk_layers_disable: bool,
    pub has_mesa_device_select: bool,
    pub has_dri_prime: bool,
    pub defined_keys: BTreeSet<String>,
}

impl ExistingGpuEnv {
    /// Captures user-specified GPU override variables from the current process environment.
    #[cfg(target_os = "linux")]
    pub fn from_std_env() -> Self {
        let get = |k: &str| std::env::var(k).ok();
        Self::from_lookup(get)
    }

    /// Builds [`ExistingGpuEnv`] from an arbitrary lookup closure (used in deterministic tests).
    pub fn from_lookup<F>(mut lookup: F) -> Self
    where
        F: FnMut(&str) -> Option<String>,
    {
        let non_empty = |v: Option<String>| v.is_some_and(|s| !s.trim().is_empty());
        let disable_affinity = lookup("CLIPBOARDX_DISABLE_ICD_AFFINITY").is_some_and(|v| {
            let t = v.trim();
            t == "1" || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes")
        });
        let has_vk_driver_override =
            non_empty(lookup("VK_DRIVER_FILES")) || non_empty(lookup("VK_ICD_FILENAMES"));
        let has_vk_layers_disable = non_empty(lookup("VK_LOADER_LAYERS_DISABLE"));
        let has_mesa_device_select = non_empty(lookup("MESA_VK_DEVICE_SELECT"));
        let has_dri_prime = non_empty(lookup("DRI_PRIME"));

        Self {
            disable_affinity,
            has_vk_driver_override,
            has_vk_layers_disable,
            has_mesa_device_select,
            has_dri_prime,
            defined_keys: BTreeSet::new(),
        }
    }
}

/// Parses a hexadecimal PCI vendor or device ID from sysfs (e.g., `"0x1002\n"`).
pub fn parse_drm_hex_id(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() || hex.len() > 4 {
        return None;
    }
    u16::from_str_radix(hex, 16).ok()
}

/// Parses a Linux runtime PM status string from `device/power/runtime_status`.
pub fn parse_drm_runtime_status(raw: &str) -> DrmRuntimeStatus {
    match raw.trim() {
        "active" => DrmRuntimeStatus::Active,
        "suspended" => DrmRuntimeStatus::Suspended,
        "resuming" => DrmRuntimeStatus::Resuming,
        "suspending" => DrmRuntimeStatus::Suspending,
        _ => DrmRuntimeStatus::Unknown,
    }
}

/// Returns `true` only when a DRM GPU is definitively runtime-suspended, drives no connected
/// display outputs, and is not the system's boot VGA adapter.
pub const fn is_pure_suspended_idle_gpu(gpu: &DrmGpuDevice) -> bool {
    matches!(gpu.runtime_status, DrmRuntimeStatus::Suspended)
        && !gpu.has_connected_output
        && !gpu.boot_vga
}

/// Returns `true` when `name` is a top-level DRM card directory (`card0`, `card1`, ...) and not
/// a connector directory (`card0-DP-1`) or render node (`renderD128`).
pub fn is_drm_card_dir_name(name: &str) -> bool {
    let Some(suffix) = name.strip_prefix("card") else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

/// Reads all DRM GPU descriptors purely from sysfs text files under `sysfs_drm_dir`.
/// Never opens `/dev/dri/*` device files.
pub fn scan_drm_gpus_in(sysfs_drm_dir: &Path) -> Vec<DrmGpuDevice> {
    let Ok(entries) = fs::read_dir(sysfs_drm_dir) else {
        return Vec::new();
    };

    let mut card_names = Vec::new();
    let mut connected_cards = BTreeSet::new();

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if is_drm_card_dir_name(&name) {
            card_names.push(name.into_owned());
        } else if let Some((prefix, _connector)) = name.split_once('-')
            && is_drm_card_dir_name(prefix)
            && let Ok(status) = fs::read_to_string(entry.path().join("status"))
            && status.trim().eq_ignore_ascii_case("connected")
        {
            connected_cards.insert(prefix.to_owned());
        }
    }

    card_names.sort();
    let mut gpus = Vec::with_capacity(card_names.len());
    for card_name in card_names {
        let dev_dir = sysfs_drm_dir.join(&card_name).join("device");
        let Some(vendor_id) = fs::read_to_string(dev_dir.join("vendor"))
            .ok()
            .and_then(|s| parse_drm_hex_id(&s))
        else {
            continue;
        };
        let device_id = fs::read_to_string(dev_dir.join("device"))
            .ok()
            .and_then(|s| parse_drm_hex_id(&s))
            .unwrap_or(0);
        let boot_vga = fs::read_to_string(dev_dir.join("boot_vga"))
            .ok()
            .is_some_and(|s| s.trim() == "1");
        let runtime_status = fs::read_to_string(dev_dir.join("power").join("runtime_status"))
            .ok()
            .map(|s| parse_drm_runtime_status(&s))
            .unwrap_or(DrmRuntimeStatus::Unknown);
        let has_connected_output = connected_cards.contains(&card_name);

        gpus.push(DrmGpuDevice {
            card_name,
            vendor_id,
            device_id,
            boot_vga,
            runtime_status,
            has_connected_output,
        });
    }
    gpus
}

/// Classifies a Vulkan ICD or implicit layer manifest into a vendor family based on its filename,
/// library path, and optional layer name. Unknown hardware vendors yield `None` so exclusion-based
/// filtering never drops unfamiliar or future GPU drivers.
pub fn classify_vulkan_artifact_vendor(
    filename: &str,
    library_path: &str,
    layer_name: &str,
) -> Option<GpuVendorClass> {
    let combined = format!(
        "{}\n{}\n{}",
        filename.to_ascii_lowercase(),
        library_path.to_ascii_lowercase(),
        layer_name.to_ascii_lowercase()
    );

    if combined.contains("lvp_icd")
        || combined.contains("lavapipe")
        || combined.contains("libvulkan_lvp")
        || combined.contains("swiftshader")
        || combined.contains("llvmpipe")
    {
        return Some(GpuVendorClass::Software);
    }
    if combined.contains("nvidia")
        || combined.contains("libglx_nvidia")
        || combined.contains("nouveau")
        || combined.contains("libvulkan_nouveau")
        || combined.contains("vk_layer_nv_")
    {
        return Some(GpuVendorClass::Nvidia);
    }
    if combined.contains("radeon")
        || combined.contains("libvulkan_radeon")
        || combined.contains("amd_icd")
        || combined.contains("amdvlk")
        || combined.contains("amd_pro")
        || combined.contains("libamdvlk")
    {
        return Some(GpuVendorClass::Amd);
    }
    if combined.contains("intel_icd")
        || combined.contains("intel_hasvk")
        || combined.contains("libvulkan_intel")
        || combined.contains("libvulkan_intel_hasvk")
    {
        return Some(GpuVendorClass::Intel);
    }
    None
}

/// Infers an explicit architecture tag from a Vulkan manifest filename or `library_path`,
/// returning `None` for architecture-neutral filenames such as Arch Linux's `radeon_icd.json`.
pub fn infer_vulkan_arch_hint(filename: &str, library_path: &str) -> Option<&'static str> {
    let lower_file = filename.to_ascii_lowercase();
    let lower_lib = library_path.to_ascii_lowercase();

    for hay in [lower_file.as_str(), lower_lib.as_str()] {
        if hay.contains("x86_64") || hay.contains("amd64") || hay.contains("x86-64") {
            return Some("x86_64");
        }
        if hay.contains("aarch64") || hay.contains("arm64") {
            return Some("aarch64");
        }
        if hay.contains("riscv64") {
            return Some("riscv64");
        }
        if hay.contains("loongarch64") {
            return Some("loongarch64");
        }
        if hay.contains("i686")
            || hay.contains("i386")
            || hay.contains("/lib32/")
            || hay.contains("amd_icd32")
            || hay.contains("nvidia_icd32")
            || hay.contains("_32.json")
        {
            return Some("x86");
        }
        if hay.contains("armv7") || hay.contains("armhf") {
            return Some("arm");
        }
    }
    None
}

/// Returns `true` when an optional manifest architecture hint is compatible with `target_arch`.
pub fn arch_hint_matches_target(arch_hint: Option<&str>, target_arch: &str) -> bool {
    match arch_hint {
        None => true,
        Some(hint) => hint == target_arch,
    }
}

/// Builds deduplicated Vulkan manifest search directories (`icd.d` or `implicit_layer.d`) across
/// standard FHS, XDG, NixOS, and Flatpak Linux layouts in Khronos Loader precedence order.
pub fn vulkan_search_dirs_from_env(
    xdg_data_dirs: Option<&str>,
    home_dir: Option<&str>,
    subdir: &str,
    target_arch: &str,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_unique = |p: PathBuf| {
        if seen.insert(p.clone()) {
            dirs.push(p);
        }
    };

    push_unique(PathBuf::from(format!("/etc/vulkan/{subdir}")));

    let xdg_raw = xdg_data_dirs
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    for base in xdg_raw.split(':').filter(|s| !s.trim().is_empty()) {
        push_unique(PathBuf::from(base.trim()).join("vulkan").join(subdir));
    }

    // Ensure standard FHS paths are checked even if a custom XDG_DATA_DIRS omitted them.
    push_unique(PathBuf::from(format!("/usr/local/share/vulkan/{subdir}")));
    push_unique(PathBuf::from(format!("/usr/share/vulkan/{subdir}")));

    if let Some(home) = home_dir.map(str::trim).filter(|s| !s.is_empty()) {
        push_unique(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("vulkan")
                .join(subdir),
        );
    }

    // NixOS and Flatpak runtime Vulkan manifest roots.
    push_unique(PathBuf::from(format!(
        "/run/opengl-driver/share/vulkan/{subdir}"
    )));
    let gnu_triple = match target_arch {
        "x86_64" => Some("x86_64-linux-gnu"),
        "aarch64" => Some("aarch64-linux-gnu"),
        "riscv64" => Some("riscv64-linux-gnu"),
        "loongarch64" => Some("loongarch64-linux-gnu"),
        _ => None,
    };
    if let Some(triple) = gnu_triple {
        push_unique(PathBuf::from(format!(
            "/usr/lib/{triple}/GL/vulkan/{subdir}"
        )));
    }

    dirs
}

/// Scans all `.json` Vulkan ICD manifests across `dirs` without invoking `dlopen`.
pub fn scan_vulkan_icds_in(dirs: &[PathBuf]) -> Vec<VulkanIcdEntry> {
    let mut out = Vec::new();
    let mut seen_paths = BTreeSet::new();

    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut json_paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
            .collect();
        json_paths.sort();

        for path in json_paths {
            if !seen_paths.insert(path.clone()) {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            let Some(library_path) = extract_json_string_field(&content, "library_path") else {
                continue;
            };
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let vendor_class = classify_vulkan_artifact_vendor(&filename, &library_path, "");
            let arch_hint = infer_vulkan_arch_hint(&filename, &library_path);
            out.push(VulkanIcdEntry {
                path,
                library_path,
                vendor_class,
                arch_hint,
            });
        }
    }
    out
}

/// Scans all `.json` Vulkan implicit layer manifests across `dirs`, parsing layer names and
/// declared `disable_environment` pairs.
pub fn scan_vulkan_implicit_layers_in(dirs: &[PathBuf]) -> Vec<VulkanImplicitLayerEntry> {
    let mut out = Vec::new();
    let mut seen_paths = BTreeSet::new();

    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut json_paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
            .collect();
        json_paths.sort();

        for path in json_paths {
            if !seen_paths.insert(path.clone()) {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for block in extract_layer_object_slices(&content) {
                let Some(name) = extract_json_string_field(block, "name") else {
                    continue;
                };
                let library_path =
                    extract_json_string_field(block, "library_path").unwrap_or_default();
                let disable_env = extract_json_string_map_under_key(block, "disable_environment");
                let vendor_class = classify_vulkan_artifact_vendor(&filename, &library_path, &name);
                out.push(VulkanImplicitLayerEntry {
                    path: path.clone(),
                    name,
                    library_path,
                    vendor_class,
                    disable_env,
                });
            }
        }
    }
    out
}

/// Pure topology planner computing subprocess GPU affinity overrides from DRM sysfs state,
/// discovered Vulkan ICDs/implicit layers, existing user environment, and target CPU architecture.
pub fn plan_linux_gpu_affinity_overrides(
    gpus: &[DrmGpuDevice],
    icds: &[VulkanIcdEntry],
    layers: &[VulkanImplicitLayerEntry],
    existing_env: &ExistingGpuEnv,
    target_arch: &str,
) -> Vec<(String, String)> {
    if existing_env.disable_affinity || gpus.len() < 2 {
        return Vec::new();
    }

    let active_gpus: Vec<&DrmGpuDevice> = gpus
        .iter()
        .filter(|g| !is_pure_suspended_idle_gpu(g))
        .collect();
    let suspended_gpus: Vec<&DrmGpuDevice> = gpus
        .iter()
        .filter(|g| is_pure_suspended_idle_gpu(g))
        .collect();

    if active_gpus.is_empty() || suspended_gpus.is_empty() {
        return Vec::new();
    }

    let active_vendors: BTreeSet<u16> = active_gpus.iter().map(|g| g.vendor_id).collect();
    let pure_suspended_vendor_classes: BTreeSet<GpuVendorClass> = suspended_gpus
        .iter()
        .filter(|g| !active_vendors.contains(&g.vendor_id))
        .filter_map(|g| GpuVendorClass::from_pci_vendor(g.vendor_id))
        .collect();

    let mut overrides: BTreeMap<String, String> = BTreeMap::new();

    // 1. Heterogeneous hybrid GPU shielding: exclude ICDs and implicit layers belonging strictly
    //    to runtime-suspended idle vendor(s), keeping all active hardware (and unfamiliar) ICDs.
    if !pure_suspended_vendor_classes.is_empty() && !existing_env.has_vk_driver_override {
        let mut kept_paths = Vec::new();
        let mut kept_hardware_count = 0usize;
        let mut excluded_count = 0usize;

        for icd in icds {
            if !arch_hint_matches_target(icd.arch_hint, target_arch) {
                continue;
            }
            if icd
                .vendor_class
                .is_some_and(|vc| pure_suspended_vendor_classes.contains(&vc))
            {
                excluded_count += 1;
                continue;
            }
            if icd.vendor_class != Some(GpuVendorClass::Software) {
                kept_hardware_count += 1;
            }
            kept_paths.push(icd.path.to_string_lossy().into_owned());
        }

        if excluded_count > 0 && kept_hardware_count > 0 {
            let joined = kept_paths.join(":");
            // Populate both modern (`VK_DRIVER_FILES`, Vulkan 1.3.204+) and legacy
            // (`VK_ICD_FILENAMES`) loader variables so older distros benefit identically.
            overrides.insert("VK_DRIVER_FILES".to_owned(), joined.clone());
            overrides.insert("VK_ICD_FILENAMES".to_owned(), joined);

            // Disable only implicit layers belonging to the excluded suspended vendor(s),
            // preserving unrelated layers such as `VkLayer_MESA_device_select`.
            let mut disabled_layer_names = BTreeSet::new();
            for layer in layers {
                if !layer
                    .vendor_class
                    .is_some_and(|vc| pure_suspended_vendor_classes.contains(&vc))
                {
                    continue;
                }
                if !layer.name.is_empty() {
                    disabled_layer_names.insert(layer.name.clone());
                }
                for (env_k, env_v) in &layer.disable_env {
                    if !env_k.is_empty() && !existing_env.defined_keys.contains(env_k) {
                        overrides.insert(env_k.clone(), env_v.clone());
                    }
                }
            }
            if !existing_env.has_vk_layers_disable && !disabled_layer_names.is_empty() {
                let names: Vec<String> = disabled_layer_names.into_iter().collect();
                overrides.insert("VK_LOADER_LAYERS_DISABLE".to_owned(), names.join(","));
            }
        }
    }

    // 2. Homogeneous multi-GPU shielding (e.g., AMD iGPU + suspended AMD dGPU, or Intel iGPU +
    //    suspended Intel Arc dGPU): same ICD file serves both devices, so steer Mesa directly to
    //    the active GPU via `MESA_VK_DEVICE_SELECT=<vendor>:<device>!` and `DRI_PRIME=0`.
    let shared_suspended_vendors: BTreeSet<u16> = suspended_gpus
        .iter()
        .map(|g| g.vendor_id)
        .filter(|vid| active_vendors.contains(vid))
        .collect();
    if !shared_suspended_vendors.is_empty() && !existing_env.has_mesa_device_select {
        let best_active = active_gpus
            .iter()
            .copied()
            .filter(|g| {
                shared_suspended_vendors.contains(&g.vendor_id)
                    && matches!(g.vendor_id, PCI_VENDOR_AMD | PCI_VENDOR_INTEL)
                    && g.device_id != 0
            })
            .max_by_key(|g| {
                (
                    g.has_connected_output,
                    g.boot_vga,
                    matches!(g.runtime_status, DrmRuntimeStatus::Active),
                )
            });
        if let Some(primary) = best_active {
            overrides.insert(
                "MESA_VK_DEVICE_SELECT".to_owned(),
                format!("{:04x}:{:04x}!", primary.vendor_id, primary.device_id),
            );
            if !existing_env.has_dri_prime {
                overrides.insert("DRI_PRIME".to_owned(), "0".to_owned());
            }
        }
    }

    overrides.into_iter().collect()
}

/// Runs end-to-end filesystem discovery and GPU affinity planning against custom roots
/// (used by both production Linux runtime and cross-platform filesystem tests).
pub fn detect_gpu_env_overrides_at(
    sysfs_drm_dir: &Path,
    icd_dirs: &[PathBuf],
    layer_dirs: &[PathBuf],
    existing_env: &ExistingGpuEnv,
    target_arch: &str,
) -> Vec<(String, String)> {
    let gpus = scan_drm_gpus_in(sysfs_drm_dir);
    if gpus.len() < 2 {
        return Vec::new();
    }
    let icds = scan_vulkan_icds_in(icd_dirs);
    let layers = scan_vulkan_implicit_layers_in(layer_dirs);
    plan_linux_gpu_affinity_overrides(&gpus, &icds, &layers, existing_env, target_arch)
}

/// Returns `true` only when `GPUI_LINUX_RENDERER` explicitly opts into the hardware `wgpu`
/// backend (`wgpu`, `vulkan`, `gpu`, or `gl`). When unset or `shm`, the native 2D shared-memory
/// renderer is used and no Vulkan loader or DRM sysfs scan is needed.
pub fn is_wgpu_renderer_explicitly_requested(raw: Option<&str>) -> bool {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    trimmed.eq_ignore_ascii_case("wgpu")
        || trimmed.eq_ignore_ascii_case("vulkan")
        || trimmed.eq_ignore_ascii_case("gpu")
        || trimmed.eq_ignore_ascii_case("gl")
}

/// Live Linux probe called right before spawning `clipboardx --ui-worker`.
#[cfg(target_os = "linux")]
pub fn detect_linux_ui_worker_gpu_env_overrides() -> Vec<(String, String)> {
    if !is_wgpu_renderer_explicitly_requested(std::env::var("GPUI_LINUX_RENDERER").ok().as_deref())
    {
        return Vec::new();
    }
    let mut existing = ExistingGpuEnv::from_std_env();
    for (k, v) in std::env::vars_os() {
        if !v.to_string_lossy().trim().is_empty() {
            existing
                .defined_keys
                .insert(k.to_string_lossy().into_owned());
        }
    }
    let xdg = std::env::var("XDG_DATA_DIRS").ok();
    let home = std::env::var("HOME").ok();
    let arch = std::env::consts::ARCH;
    let icd_dirs = vulkan_search_dirs_from_env(xdg.as_deref(), home.as_deref(), "icd.d", arch);
    let layer_dirs =
        vulkan_search_dirs_from_env(xdg.as_deref(), home.as_deref(), "implicit_layer.d", arch);
    detect_gpu_env_overrides_at(
        Path::new("/sys/class/drm"),
        &icd_dirs,
        &layer_dirs,
        &existing,
        arch,
    )
}

// ---------------------------------------------------------------------------
// Minimal dependency-free JSON manifest scanner (strings & flat string maps)
// ---------------------------------------------------------------------------

fn parse_json_string_at(bytes: &[u8], open_quote_idx: usize) -> Option<(String, usize)> {
    if bytes.get(open_quote_idx) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = open_quote_idx + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    other => out.push(other as char),
                }
                i += 1;
            }
            ch => {
                // Copy UTF-8 slices safely from the original string boundary when non-ASCII appears.
                if ch < 0x80 {
                    out.push(ch as char);
                    i += 1;
                } else {
                    let rest = std::str::from_utf8(&bytes[i..]).ok()?;
                    let c = rest.chars().next()?;
                    out.push(c);
                    i += c.len_utf8();
                }
            }
        }
    }
    None
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Extracts the first string value associated with `target_key` inside a JSON slice.
pub fn extract_json_string_field(json: &str, target_key: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let (key, next_i) = parse_json_string_at(bytes, i)?;
        let after_key = skip_ws(bytes, next_i);
        if bytes.get(after_key) == Some(&b':') {
            let val_start = skip_ws(bytes, after_key + 1);
            if key == target_key && bytes.get(val_start) == Some(&b'"') {
                return parse_json_string_at(bytes, val_start).map(|(v, _)| v);
            }
            i = val_start;
        } else {
            i = next_i;
        }
    }
    None
}

/// Extracts flat `"KEY": "VALUE"` string pairs inside the JSON object under `parent_key`
/// (such as `"disable_environment": { "DISABLE_LAYER_NV_OPTIMUS_1": "" }`).
pub fn extract_json_string_map_under_key(json: &str, parent_key: &str) -> Vec<(String, String)> {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let Some((key, next_i)) = parse_json_string_at(bytes, i) else {
            break;
        };
        let after_key = skip_ws(bytes, next_i);
        if key == parent_key && bytes.get(after_key) == Some(&b':') {
            let obj_start = skip_ws(bytes, after_key + 1);
            if bytes.get(obj_start) == Some(&b'{') {
                return parse_flat_json_string_object(bytes, obj_start);
            }
        }
        i = next_i;
    }
    Vec::new()
}

fn parse_flat_json_string_object(bytes: &[u8], open_brace_idx: usize) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut i = open_brace_idx + 1;
    let mut depth = 1usize;

    while i < bytes.len() && depth > 0 {
        i = skip_ws(bytes, i);
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'}' => {
                depth -= 1;
                i += 1;
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'"' if depth == 1 => {
                let Some((k, next_i)) = parse_json_string_at(bytes, i) else {
                    break;
                };
                let colon = skip_ws(bytes, next_i);
                if bytes.get(colon) == Some(&b':') {
                    let val_start = skip_ws(bytes, colon + 1);
                    if bytes.get(val_start) == Some(&b'"')
                        && let Some((v, after_v)) = parse_json_string_at(bytes, val_start)
                    {
                        // Vulkan `disable_environment` uses `""` to mean "any non-empty value",
                        // so normalize empty sentinel values to `"1"`.
                        let normalized = if v.is_empty() { "1".to_owned() } else { v };
                        pairs.push((k, normalized));
                        i = after_v;
                        continue;
                    }
                    i = val_start;
                } else {
                    i = next_i;
                }
            }
            b'"' => {
                if let Some((_, next_i)) = parse_json_string_at(bytes, i) {
                    i = next_i;
                } else {
                    break;
                }
            }
            _ => i += 1,
        }
    }
    pairs
}

/// Splits multi-layer manifests (`"layers": [ {...}, {...} ]`) into individual layer object
/// slices while falling back to the full JSON slice for single-layer `"layer": { ... }` files.
fn extract_layer_object_slices(json: &str) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let Some((key, next_i)) = parse_json_string_at(bytes, i) else {
            break;
        };
        let after_key = skip_ws(bytes, next_i);
        if key == "layers" && bytes.get(after_key) == Some(&b':') {
            let arr_start = skip_ws(bytes, after_key + 1);
            if bytes.get(arr_start) == Some(&b'[') {
                let objects = split_top_level_objects_in_array(json, arr_start);
                if !objects.is_empty() {
                    return objects;
                }
            }
        }
        i = next_i;
    }
    vec![json]
}

fn split_top_level_objects_in_array(json: &str, open_bracket_idx: usize) -> Vec<&str> {
    let bytes = json.as_bytes();
    let mut out = Vec::new();
    let mut i = open_bracket_idx + 1;
    let mut brace_depth = 0usize;
    let mut obj_start: Option<usize> = None;

    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                if let Some((_, next_i)) = parse_json_string_at(bytes, i) {
                    i = next_i;
                } else {
                    break;
                }
            }
            b'{' => {
                if brace_depth == 0 {
                    obj_start = Some(i);
                }
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                if brace_depth > 0 {
                    brace_depth -= 1;
                    if brace_depth == 0
                        && let Some(start) = obj_start.take()
                    {
                        out.push(&json[start..=i]);
                    }
                }
                i += 1;
            }
            b']' if brace_depth == 0 => break,
            _ => i += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_gpu(
        card: &str,
        vendor: u16,
        device: u16,
        boot_vga: bool,
        status: DrmRuntimeStatus,
        connected: bool,
    ) -> DrmGpuDevice {
        DrmGpuDevice {
            card_name: card.to_owned(),
            vendor_id: vendor,
            device_id: device,
            boot_vga,
            runtime_status: status,
            has_connected_output: connected,
        }
    }

    fn mk_icd(path: &str, lib: &str) -> VulkanIcdEntry {
        let p = PathBuf::from(path);
        let fname = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        VulkanIcdEntry {
            path: p,
            library_path: lib.to_owned(),
            vendor_class: classify_vulkan_artifact_vendor(&fname, lib, ""),
            arch_hint: infer_vulkan_arch_hint(&fname, lib),
        }
    }

    #[test]
    fn counterexample_arch_amd_780m_plus_suspended_nvidia_excludes_nvidia_and_keeps_mesa_select() {
        // Real topology reported on Arch/CachyOS + Niri: `radeon_icd.json` (no `.x86_64` suffix)
        // + `nvidia_icd.json` + `nvidia_layers.json` + `VkLayer_MESA_device_select.json`.
        let gpus = vec![
            mk_gpu(
                "card0",
                PCI_VENDOR_NVIDIA,
                0x28e0,
                false,
                DrmRuntimeStatus::Suspended,
                false,
            ),
            mk_gpu(
                "card1",
                PCI_VENDOR_AMD,
                0x1900,
                true,
                DrmRuntimeStatus::Active,
                true,
            ),
        ];
        let icds = vec![
            mk_icd(
                "/usr/share/vulkan/icd.d/nvidia_icd.json",
                "libGLX_nvidia.so.0",
            ),
            mk_icd(
                "/usr/share/vulkan/icd.d/radeon_icd.json",
                "/usr/lib/libvulkan_radeon.so",
            ),
        ];
        let layers = vec![
            VulkanImplicitLayerEntry {
                path: PathBuf::from("/usr/share/vulkan/implicit_layer.d/nvidia_layers.json"),
                name: "VK_LAYER_NV_optimus".to_owned(),
                library_path: "libGLX_nvidia.so.0".to_owned(),
                vendor_class: Some(GpuVendorClass::Nvidia),
                disable_env: vec![("DISABLE_LAYER_NV_OPTIMUS_1".to_owned(), "1".to_owned())],
            },
            VulkanImplicitLayerEntry {
                path: PathBuf::from(
                    "/usr/share/vulkan/implicit_layer.d/VkLayer_MESA_device_select.json",
                ),
                name: "VK_LAYER_MESA_device_select".to_owned(),
                library_path: "libVkLayer_MESA_device_select.so".to_owned(),
                vendor_class: None,
                disable_env: vec![("NODEVICE_SELECT".to_owned(), "1".to_owned())],
            },
        ];

        let overrides: BTreeMap<String, String> = plan_linux_gpu_affinity_overrides(
            &gpus,
            &icds,
            &layers,
            &ExistingGpuEnv::default(),
            "x86_64",
        )
        .into_iter()
        .collect();

        assert_eq!(
            overrides.get("VK_DRIVER_FILES").map(String::as_str),
            Some("/usr/share/vulkan/icd.d/radeon_icd.json")
        );
        assert_eq!(
            overrides.get("VK_ICD_FILENAMES").map(String::as_str),
            Some("/usr/share/vulkan/icd.d/radeon_icd.json")
        );
        assert_eq!(
            overrides
                .get("DISABLE_LAYER_NV_OPTIMUS_1")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            overrides
                .get("VK_LOADER_LAYERS_DISABLE")
                .map(String::as_str),
            Some("VK_LAYER_NV_optimus")
        );
        // Mesa device select layer must NOT be disabled.
        assert!(!overrides.contains_key("NODEVICE_SELECT"));
    }

    #[test]
    fn ubuntu_multilib_intel_plus_nvidia_filters_32bit_and_preserves_64bit_intel() {
        let gpus = vec![
            mk_gpu(
                "card0",
                PCI_VENDOR_INTEL,
                0xa7a0,
                true,
                DrmRuntimeStatus::Active,
                true,
            ),
            mk_gpu(
                "card1",
                PCI_VENDOR_NVIDIA,
                0x25a0,
                false,
                DrmRuntimeStatus::Suspended,
                false,
            ),
        ];
        let icds = vec![
            mk_icd(
                "/usr/share/vulkan/icd.d/intel_icd.i686.json",
                "/usr/lib/i386-linux-gnu/libvulkan_intel.so",
            ),
            mk_icd(
                "/usr/share/vulkan/icd.d/intel_icd.x86_64.json",
                "/usr/lib/x86_64-linux-gnu/libvulkan_intel.so",
            ),
            mk_icd(
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
                "/usr/lib/x86_64-linux-gnu/libvulkan_lvp.so",
            ),
            mk_icd(
                "/usr/share/vulkan/icd.d/nvidia_icd.json",
                "libGLX_nvidia.so.0",
            ),
        ];

        let overrides: BTreeMap<String, String> = plan_linux_gpu_affinity_overrides(
            &gpus,
            &icds,
            &[],
            &ExistingGpuEnv::default(),
            "x86_64",
        )
        .into_iter()
        .collect();

        assert_eq!(
            overrides.get("VK_DRIVER_FILES").map(String::as_str),
            Some(
                "/usr/share/vulkan/icd.d/intel_icd.x86_64.json:/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"
            )
        );
    }

    #[test]
    fn external_monitor_on_nvidia_or_single_gpu_emits_zero_overrides() {
        let external_nv_connected = vec![
            mk_gpu(
                "card0",
                PCI_VENDOR_AMD,
                0x1900,
                true,
                DrmRuntimeStatus::Active,
                true,
            ),
            mk_gpu(
                "card1",
                PCI_VENDOR_NVIDIA,
                0x28e0,
                false,
                DrmRuntimeStatus::Suspended,
                true, // external display connected to dGPU
            ),
        ];
        let icds = vec![
            mk_icd(
                "/usr/share/vulkan/icd.d/nvidia_icd.json",
                "libGLX_nvidia.so.0",
            ),
            mk_icd(
                "/usr/share/vulkan/icd.d/radeon_icd.json",
                "libvulkan_radeon.so",
            ),
        ];
        assert!(
            plan_linux_gpu_affinity_overrides(
                &external_nv_connected,
                &icds,
                &[],
                &ExistingGpuEnv::default(),
                "x86_64"
            )
            .is_empty()
        );

        let single_nv = vec![mk_gpu(
            "card0",
            PCI_VENDOR_NVIDIA,
            0x28e0,
            true,
            DrmRuntimeStatus::Active,
            true,
        )];
        assert!(
            plan_linux_gpu_affinity_overrides(
                &single_nv,
                &icds,
                &[],
                &ExistingGpuEnv::default(),
                "x86_64"
            )
            .is_empty()
        );
    }

    #[test]
    fn homogeneous_amd_igpu_plus_suspended_amd_dgpu_selects_active_device_via_mesa() {
        let gpus = vec![
            mk_gpu(
                "card0",
                PCI_VENDOR_AMD,
                0x7480,
                false,
                DrmRuntimeStatus::Suspended,
                false,
            ),
            mk_gpu(
                "card1",
                PCI_VENDOR_AMD,
                0x1900,
                true,
                DrmRuntimeStatus::Active,
                true,
            ),
        ];
        let icds = vec![mk_icd(
            "/usr/share/vulkan/icd.d/radeon_icd.json",
            "/usr/lib/libvulkan_radeon.so",
        )];
        let overrides: BTreeMap<String, String> = plan_linux_gpu_affinity_overrides(
            &gpus,
            &icds,
            &[],
            &ExistingGpuEnv::default(),
            "x86_64",
        )
        .into_iter()
        .collect();

        assert_eq!(
            overrides.get("MESA_VK_DEVICE_SELECT").map(String::as_str),
            Some("1002:1900!")
        );
        assert_eq!(overrides.get("DRI_PRIME").map(String::as_str), Some("0"));
        assert!(!overrides.contains_key("VK_DRIVER_FILES"));
    }

    #[test]
    fn virtual_sysfs_and_manifest_end_to_end_discovery_parses_multi_layer_json() {
        let root = std::env::temp_dir().join(format!(
            "cbx_gpu_affinity_e2e_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let drm = root.join("drm");
        let icd_dir = root.join("icd.d");
        let layer_dir = root.join("implicit_layer.d");

        assert!(fs::create_dir_all(drm.join("card0/device/power")).is_ok());
        assert!(fs::create_dir_all(drm.join("card0-eDP-1")).is_ok());
        assert!(fs::create_dir_all(drm.join("card1/device/power")).is_ok());
        assert!(fs::create_dir_all(drm.join("card1-HDMI-A-1")).is_ok());
        assert!(fs::create_dir_all(&icd_dir).is_ok());
        assert!(fs::create_dir_all(&layer_dir).is_ok());

        let _ = fs::write(drm.join("card0/device/vendor"), "0x1002\n");
        let _ = fs::write(drm.join("card0/device/device"), "0x1900\n");
        let _ = fs::write(drm.join("card0/device/boot_vga"), "1\n");
        let _ = fs::write(drm.join("card0/device/power/runtime_status"), "active\n");
        let _ = fs::write(drm.join("card0-eDP-1/status"), "connected\n");

        let _ = fs::write(drm.join("card1/device/vendor"), "0x10de\n");
        let _ = fs::write(drm.join("card1/device/device"), "0x28e0\n");
        let _ = fs::write(drm.join("card1/device/boot_vga"), "0\n");
        let _ = fs::write(drm.join("card1/device/power/runtime_status"), "suspended\n");
        let _ = fs::write(drm.join("card1-HDMI-A-1/status"), "disconnected\n");

        let _ = fs::write(
            icd_dir.join("radeon_icd.json"),
            r#"{"file_format_version":"1.0.0","ICD":{"library_path":"/usr/lib/libvulkan_radeon.so","api_version":"1.4.0"}}"#,
        );
        let _ = fs::write(
            icd_dir.join("nvidia_icd.json"),
            r#"{"file_format_version":"1.0.0","ICD":{"library_path":"libGLX_nvidia.so.0","api_version":"1.4.0"}}"#,
        );
        let _ = fs::write(
            layer_dir.join("nvidia_layers.json"),
            r#"{
                "file_format_version": "1.0.0",
                "layers": [
                    {
                        "name": "VK_LAYER_NV_optimus",
                        "library_path": "libGLX_nvidia.so.0",
                        "disable_environment": { "DISABLE_LAYER_NV_OPTIMUS_1": "" }
                    },
                    {
                        "name": "VK_LAYER_NV_present",
                        "library_path": "libGLX_nvidia.so.0",
                        "disable_environment": { "DISABLE_LAYER_NV_PRESENT_1": "" }
                    }
                ]
            }"#,
        );

        let overrides: BTreeMap<String, String> = detect_gpu_env_overrides_at(
            &drm,
            std::slice::from_ref(&icd_dir),
            std::slice::from_ref(&layer_dir),
            &ExistingGpuEnv::default(),
            "x86_64",
        )
        .into_iter()
        .collect();

        let expected_icd = icd_dir
            .join("radeon_icd.json")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            overrides.get("VK_DRIVER_FILES").map(String::as_str),
            Some(expected_icd.as_str())
        );
        assert_eq!(
            overrides
                .get("DISABLE_LAYER_NV_OPTIMUS_1")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            overrides
                .get("DISABLE_LAYER_NV_PRESENT_1")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            overrides
                .get("VK_LOADER_LAYERS_DISABLE")
                .map(String::as_str),
            Some("VK_LAYER_NV_optimus,VK_LAYER_NV_present")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn vulkan_affinity_probe_is_gated_strictly_on_explicit_wgpu_renderer_opt_in() {
        assert!(!is_wgpu_renderer_explicitly_requested(None));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("")));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("  ")));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("shm")));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("SHM")));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("cpu")));
        assert!(!is_wgpu_renderer_explicitly_requested(Some("2d")));
        assert!(is_wgpu_renderer_explicitly_requested(Some("wgpu")));
        assert!(is_wgpu_renderer_explicitly_requested(Some("WGPU")));
        assert!(is_wgpu_renderer_explicitly_requested(Some("vulkan")));
        assert!(is_wgpu_renderer_explicitly_requested(Some("gpu")));
        assert!(is_wgpu_renderer_explicitly_requested(Some("gl")));
    }
}
