//! Property-based invariants and cross-distro/cross-topology counterexample regression tests for
//! Linux hybrid-GPU Vulkan ICD and Mesa device affinity shielding.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use cbx_platform_linux::{
    DrmGpuDevice, DrmRuntimeStatus, ExistingGpuEnv, GpuVendorClass, PCI_VENDOR_AMD,
    PCI_VENDOR_INTEL, PCI_VENDOR_NVIDIA, VulkanIcdEntry, VulkanImplicitLayerEntry,
    arch_hint_matches_target, classify_vulkan_artifact_vendor, infer_vulkan_arch_hint,
    is_pure_suspended_idle_gpu, plan_linux_gpu_affinity_overrides, vulkan_search_dirs_from_env,
};
use proptest::prelude::*;

fn arb_runtime_status() -> impl Strategy<Value = DrmRuntimeStatus> {
    prop_oneof![
        Just(DrmRuntimeStatus::Active),
        Just(DrmRuntimeStatus::Suspended),
        Just(DrmRuntimeStatus::Resuming),
        Just(DrmRuntimeStatus::Suspending),
        Just(DrmRuntimeStatus::Unknown),
    ]
}

fn arb_vendor_id() -> impl Strategy<Value = u16> {
    prop_oneof![
        Just(PCI_VENDOR_AMD),
        Just(PCI_VENDOR_INTEL),
        Just(PCI_VENDOR_NVIDIA),
        Just(0x1af4u16), // VirtIO GPU
        Just(0x15adu16), // VMware SVGA
        Just(0x5143u16), // Qualcomm / unfamiliar hardware
    ]
}

fn arb_gpu(idx: usize) -> impl Strategy<Value = DrmGpuDevice> {
    (
        arb_vendor_id(),
        1u16..=0xFFFEu16,
        any::<bool>(),
        arb_runtime_status(),
        any::<bool>(),
    )
        .prop_map(
            move |(vendor_id, device_id, boot_vga, runtime_status, has_connected_output)| {
                DrmGpuDevice {
                    card_name: format!("card{idx}"),
                    vendor_id,
                    device_id,
                    boot_vga,
                    runtime_status,
                    has_connected_output,
                }
            },
        )
}

fn arb_gpus() -> impl Strategy<Value = Vec<DrmGpuDevice>> {
    (0usize..=4).prop_flat_map(|n| (0..n).map(arb_gpu).collect::<Vec<_>>())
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

fn sample_distro_icds() -> Vec<VulkanIcdEntry> {
    vec![
        mk_icd(
            "/usr/share/vulkan/icd.d/radeon_icd.json",
            "/usr/lib/libvulkan_radeon.so",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/radeon_icd.i686.json",
            "/usr/lib32/libvulkan_radeon.so",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/intel_icd.x86_64.json",
            "/usr/lib/x86_64-linux-gnu/libvulkan_intel.so",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/nvidia_icd.json",
            "libGLX_nvidia.so.0",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            "/usr/lib/x86_64-linux-gnu/libvulkan_lvp.so",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/freedreno_icd.aarch64.json",
            "/usr/lib/aarch64-linux-gnu/libvulkan_freedreno.so",
        ),
    ]
}

fn sample_layers() -> Vec<VulkanImplicitLayerEntry> {
    vec![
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
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn property_planner_never_excludes_active_connected_or_boot_gpu_and_respects_user_overrides(
        gpus in arb_gpus(),
        disable_affinity in any::<bool>(),
        has_vk_driver_override in any::<bool>(),
        has_vk_layers_disable in any::<bool>(),
        has_mesa_device_select in any::<bool>(),
        has_dri_prime in any::<bool>(),
        target_arch in prop_oneof![Just("x86_64"), Just("aarch64")],
    ) {
        let icds = sample_distro_icds();
        let layers = sample_layers();
        let env = ExistingGpuEnv {
            disable_affinity,
            has_vk_driver_override,
            has_vk_layers_disable,
            has_mesa_device_select,
            has_dri_prime,
            defined_keys: BTreeSet::new(),
        };

        let result: BTreeMap<String, String> =
            plan_linux_gpu_affinity_overrides(&gpus, &icds, &layers, &env, target_arch)
                .into_iter()
                .collect();

        // Invariant 1: explicit opt-out or single/zero GPU always produces empty overrides.
        if disable_affinity || gpus.len() < 2 {
            prop_assert!(result.is_empty());
            return Ok(());
        }

        // Invariant 2: user-defined variables are never clobbered.
        if has_vk_driver_override {
            prop_assert!(!result.contains_key("VK_DRIVER_FILES"));
            prop_assert!(!result.contains_key("VK_ICD_FILENAMES"));
        }
        if has_vk_layers_disable {
            prop_assert!(!result.contains_key("VK_LOADER_LAYERS_DISABLE"));
        }
        if has_mesa_device_select {
            prop_assert!(!result.contains_key("MESA_VK_DEVICE_SELECT"));
        }
        if has_dri_prime {
            prop_assert!(!result.contains_key("DRI_PRIME"));
        }

        let active_vendor_classes: BTreeSet<GpuVendorClass> = gpus
            .iter()
            .filter(|g| !is_pure_suspended_idle_gpu(g))
            .filter_map(|g| GpuVendorClass::from_pci_vendor(g.vendor_id))
            .collect();

        // Invariant 3: when `VK_DRIVER_FILES` is emitted, it equals `VK_ICD_FILENAMES`,
        // contains only target-arch-compatible paths, keeps >= 1 non-software hardware ICD,
        // and never drops an ICD belonging to an active/connected/boot_vga vendor.
        if let Some(vk_files) = result.get("VK_DRIVER_FILES") {
            prop_assert_eq!(result.get("VK_ICD_FILENAMES"), Some(vk_files));
            let emitted: BTreeSet<&str> = vk_files.split(':').collect();
            let mut hw_count = 0usize;
            for p in &emitted {
                let entry = icds.iter().find(|e| e.path.to_string_lossy() == *p);
                prop_assert!(entry.is_some());
                if let Some(e) = entry {
                    prop_assert!(arch_hint_matches_target(e.arch_hint, target_arch));
                    if e.vendor_class != Some(GpuVendorClass::Software) {
                        hw_count += 1;
                    }
                }
            }
            prop_assert!(hw_count >= 1);

            for icd in &icds {
                if arch_hint_matches_target(icd.arch_hint, target_arch)
                    && icd
                        .vendor_class
                        .is_some_and(|vc| active_vendor_classes.contains(&vc))
                {
                    let p_str = icd.path.to_string_lossy();
                    prop_assert!(
                        emitted.contains(p_str.as_ref()),
                        "active vendor ICD {p_str} was wrongly excluded"
                    );
                }
            }
        }

        // Invariant 4: neutral Mesa device-select layer is never disabled.
        prop_assert!(!result.contains_key("NODEVICE_SELECT"));
        if let Some(disabled_layers) = result.get("VK_LOADER_LAYERS_DISABLE") {
            prop_assert!(!disabled_layers.contains("VK_LAYER_MESA_device_select"));
        }

        // Invariant 5: if `MESA_VK_DEVICE_SELECT` is emitted, it must point to an active GPU.
        if let Some(sel) = result.get("MESA_VK_DEVICE_SELECT") {
            prop_assert!(sel.ends_with('!'));
            let active_pairs: BTreeSet<String> = gpus
                .iter()
                .filter(|g| !is_pure_suspended_idle_gpu(g))
                .map(|g| format!("{:04x}:{:04x}!", g.vendor_id, g.device_id))
                .collect();
            prop_assert!(active_pairs.contains(sel));
        }
    }
}

#[test]
fn counterexample_all_linux_distro_roots_including_nixos_flatpak_and_xdg_are_discovered() {
    let dirs = vulkan_search_dirs_from_env(
        Some("/run/current-system/sw/share:/usr/share"),
        Some("/home/alice"),
        "icd.d",
        "x86_64",
    );
    assert!(dirs.contains(&PathBuf::from("/etc/vulkan/icd.d")));
    assert!(dirs.contains(&PathBuf::from("/run/current-system/sw/share/vulkan/icd.d")));
    assert!(dirs.contains(&PathBuf::from("/usr/share/vulkan/icd.d")));
    assert!(dirs.contains(&PathBuf::from("/home/alice/.local/share/vulkan/icd.d")));
    assert!(dirs.contains(&PathBuf::from("/run/opengl-driver/share/vulkan/icd.d")));
    assert!(dirs.contains(&PathBuf::from("/usr/lib/x86_64-linux-gnu/GL/vulkan/icd.d")));

    let arm_dirs = vulkan_search_dirs_from_env(None, None, "icd.d", "aarch64");
    assert!(arm_dirs.contains(&PathBuf::from("/usr/lib/aarch64-linux-gnu/GL/vulkan/icd.d")));
}

#[test]
fn counterexample_software_only_remaining_icd_never_emits_driver_override() {
    // If excluding suspended NVIDIA would leave only Lavapipe software rendering, refuse to emit
    // `VK_DRIVER_FILES` so we never silently downgrade hardware Vulkan to CPU rendering.
    let gpus = vec![
        DrmGpuDevice {
            card_name: "card0".to_owned(),
            vendor_id: PCI_VENDOR_AMD,
            device_id: 0x1900,
            boot_vga: true,
            runtime_status: DrmRuntimeStatus::Active,
            has_connected_output: true,
        },
        DrmGpuDevice {
            card_name: "card1".to_owned(),
            vendor_id: PCI_VENDOR_NVIDIA,
            device_id: 0x28e0,
            boot_vga: false,
            runtime_status: DrmRuntimeStatus::Suspended,
            has_connected_output: false,
        },
    ];
    let icds = vec![
        mk_icd(
            "/usr/share/vulkan/icd.d/nvidia_icd.json",
            "libGLX_nvidia.so.0",
        ),
        mk_icd(
            "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            "/usr/lib/libvulkan_lvp.so",
        ),
    ];
    let out =
        plan_linux_gpu_affinity_overrides(&gpus, &icds, &[], &ExistingGpuEnv::default(), "x86_64");
    assert!(out.is_empty());
}

#[test]
fn counterexample_nvidia_direct_mux_with_suspended_amd_igpu_keeps_nvidia_and_excludes_radeon() {
    // Reversed hybrid topology (MUX switched to NVIDIA dGPU, AMD iGPU runtime-suspended):
    // must keep `nvidia_icd.json` and exclude `radeon_icd.json` without assuming iGPU is primary.
    let gpus = vec![
        DrmGpuDevice {
            card_name: "card0".to_owned(),
            vendor_id: PCI_VENDOR_NVIDIA,
            device_id: 0x28e0,
            boot_vga: true,
            runtime_status: DrmRuntimeStatus::Active,
            has_connected_output: true,
        },
        DrmGpuDevice {
            card_name: "card1".to_owned(),
            vendor_id: PCI_VENDOR_AMD,
            device_id: 0x1900,
            boot_vga: false,
            runtime_status: DrmRuntimeStatus::Suspended,
            has_connected_output: false,
        },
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
    let out: BTreeMap<String, String> =
        plan_linux_gpu_affinity_overrides(&gpus, &icds, &[], &ExistingGpuEnv::default(), "x86_64")
            .into_iter()
            .collect();
    assert_eq!(
        out.get("VK_DRIVER_FILES").map(String::as_str),
        Some("/usr/share/vulkan/icd.d/nvidia_icd.json")
    );
}
