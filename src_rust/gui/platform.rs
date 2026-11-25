//! Konfigurasi backend GPU, panic hook log, dan diagnostik device wgpu untuk GUI.
//!
//! Di Windows, `egui-wgpu` secara default menyertakan Vulkan dan driver Windows/NVIDIA sering
//! memilih Vulkan lebih dulu. Pada beban multi-viewport aktif, jalur Vulkan tersebut
//! membocorkan sync-handle per frame dan berujung `DeviceLost` -> panic `Failed to create
//! staging buffer for index data` di thread utama. Modul ini memprioritaskan DX12 lalu OpenGL
//! (kecuali `WGPU_BACKEND` diset eksplisit) dan merekam panic/`DeviceLost` ke
//! `hyperfetch_crash.log` agar kegagalan subsistem GUI Windows tidak senyap.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use eframe::egui_wgpu::{self, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::wgpu;

use crate::storage::StorageManager;

const CRASH_LOG_FILE: &str = "hyperfetch_crash.log";
const CRASH_LOG_MAX_BYTES: u64 = 512 * 1024;
static PANIC_HOOK_ONCE: Once = Once::new();

/// Backend default aman per platform saat `WGPU_BACKEND` tidak dioverride.
///
/// Memilih SATU backend (`DX12` di Windows) karena mengaktifkan `DX12 | GL` sekaligus pada
/// satu `wgpu::Instance` membuat `create_surface` menempelkan surface WGL dan DXGI pada HWND
/// yang sama sehingga membocorkan handle sync/GDI per frame pada driver NVIDIA.
pub fn windows_default_backends() -> wgpu::Backends {
    if cfg!(target_os = "windows") {
        wgpu::Backends::DX12
    } else {
        wgpu::Backends::PRIMARY | wgpu::Backends::GL
    }
}

/// Resolusi backend akhir dengan tetap menghormati override `WGPU_BACKEND`.
pub fn effective_backends(env_override: Option<wgpu::Backends>) -> wgpu::Backends {
    env_override.unwrap_or_else(windows_default_backends)
}

/// Apakah tipe adapter mewakili akselerasi GPU perangkat keras / virtual (bukan CPU WARP).
pub fn is_hardware_gpu(device_type: wgpu::DeviceType) -> bool {
    matches!(
        device_type,
        wgpu::DeviceType::IntegratedGpu
            | wgpu::DeviceType::DiscreteGpu
            | wgpu::DeviceType::VirtualGpu
    )
}

/// Pilih tepat SATU backend Windows dari daftar adapter DX12 dan GL yang tersedia.
pub fn choose_single_windows_backend(
    dx12_types: &[wgpu::DeviceType],
    gl_types: &[wgpu::DeviceType],
) -> wgpu::Backends {
    if dx12_types.iter().copied().any(is_hardware_gpu) {
        wgpu::Backends::DX12
    } else if gl_types.iter().copied().any(is_hardware_gpu) {
        wgpu::Backends::GL
    } else if !dx12_types.is_empty() {
        wgpu::Backends::DX12
    } else if !gl_types.is_empty() {
        wgpu::Backends::GL
    } else {
        wgpu::Backends::DX12
    }
}

fn enumerate_backend_device_types(backends: wgpu::Backends) -> Vec<wgpu::DeviceType> {
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
            return Vec::new();
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::empty(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapters = rt.block_on(instance.enumerate_adapters(backends));
        adapters
            .into_iter()
            .map(|adapter| adapter.get_info().device_type)
            .collect()
    })
    .join()
    .unwrap_or_default()
}

fn probe_windows_single_backend() -> wgpu::Backends {
    let dx12 = enumerate_backend_device_types(wgpu::Backends::DX12);
    if dx12.iter().copied().any(is_hardware_gpu) {
        return wgpu::Backends::DX12;
    }
    let gl = enumerate_backend_device_types(wgpu::Backends::GL);
    choose_single_windows_backend(&dx12, &gl)
}

/// Skor prioritas pemilihan adapter GPU Windows (lebih tinggi = lebih diutamakan).
pub fn adapter_priority_score(backend: wgpu::Backend, device_type: wgpu::DeviceType) -> u8 {
    match (backend, device_type) {
        (wgpu::Backend::Dx12, wgpu::DeviceType::IntegratedGpu) => 100,
        (wgpu::Backend::Dx12, wgpu::DeviceType::DiscreteGpu) => 95,
        (wgpu::Backend::Dx12, wgpu::DeviceType::VirtualGpu) => 85,
        (
            wgpu::Backend::Gl,
            wgpu::DeviceType::IntegratedGpu
            | wgpu::DeviceType::DiscreteGpu
            | wgpu::DeviceType::VirtualGpu
            | wgpu::DeviceType::Other,
        ) => 75,
        (wgpu::Backend::Dx12, wgpu::DeviceType::Cpu) => 60,
        (wgpu::Backend::Dx12, wgpu::DeviceType::Other) => 55,
        (wgpu::Backend::Gl, wgpu::DeviceType::Cpu) => 50,
        (wgpu::Backend::Vulkan, wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::DiscreteGpu) => {
            20
        }
        _ => 10,
    }
}

/// Pilih indeks adapter terbaik dari daftar `(backend, device_type, surface_supported)`.
pub fn select_preferred_adapter_index(
    candidates: &[(wgpu::Backend, wgpu::DeviceType, bool)],
) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, (_, _, supported))| *supported)
        .max_by_key(|(idx, (backend, device_type, _))| {
            (
                adapter_priority_score(*backend, *device_type),
                std::cmp::Reverse(*idx),
            )
        })
        .map(|(idx, _)| idx)
}

/// Konfigurasi `wgpu` untuk `eframe::NativeOptions`: tepat satu backend aman di Windows
/// (`DX12` terlebih dahulu, fallback `GL` hanya jika DX12 hardware tidak tersedia; tanpa
/// Vulkan dan tanpa menginisialisasi dua surface backend bersamaan), sambil tetap
/// menghormati `WGPU_BACKEND` bila diset.
pub fn safe_wgpu_configuration() -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    let env_backends = wgpu::Backends::from_env();
    setup.instance_descriptor.backends = match env_backends {
        Some(backends) => backends,
        None if cfg!(target_os = "windows") => probe_windows_single_backend(),
        None => effective_backends(None),
    };
    setup.power_preference =
        wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);

    if cfg!(target_os = "windows") && env_backends.is_none() {
        setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
            let candidates: Vec<(wgpu::Backend, wgpu::DeviceType, bool)> = adapters
                .iter()
                .map(|adapter| {
                    let info = adapter.get_info();
                    let supported = surface.map_or(true, |s| adapter.is_surface_supported(s));
                    (info.backend, info.device_type, supported)
                })
                .collect();
            let idx = select_preferred_adapter_index(&candidates).ok_or_else(|| {
                format!(
                    "Tidak ada adapter GPU yang mendukung surface (total kandidat: {})",
                    adapters.len()
                )
            })?;
            Ok(adapters[idx].clone())
        }));
    }

    WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

/// Lokasi berkas log crash di sebelah executable aktif.
pub fn crash_log_path() -> PathBuf {
    StorageManager::base_app_dir().join(CRASH_LOG_FILE)
}

/// Tulis satu entri diagnostik berstempel waktu ke path log dengan batas ukuran aman.
pub fn append_crash_log_at(path: &Path, tag: &str, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let truncate = fs::metadata(path)
        .map(|m| m.len() >= CRASH_LOG_MAX_BYTES)
        .unwrap_or(false);
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    if let Ok(mut file) = opts.open(path) {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(file, "[{ts}] [{tag}] {message}");
        let _ = file.flush();
    }
}

/// Pasang panic hook sekali per proses agar panic pada binary GUI Windows tercatat di
/// `hyperfetch_crash.log` selain dicetak ke stderr.
pub fn install_crash_hook(app_name: &'static str) {
    PANIC_HOOK_ONCE.call_once(|| {
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let tname = thread.name().unwrap_or("<unnamed>");
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "<unknown>".to_string());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Box<dyn Any>".to_string()
            };
            let summary = format!("{app_name} thread '{tname}' panicked at {location}: {payload}");
            eprintln!("{summary}");
            let path = crash_log_path();
            append_crash_log_at(&path, "panic", &summary);
            let bt = std::backtrace::Backtrace::force_capture();
            if bt.status() == std::backtrace::BacktraceStatus::Captured {
                append_crash_log_at(&path, "backtrace", &format!("\n{bt}"));
            }
        }));
    });
}

/// Pasang callback `DeviceLost` wgpu agar hilangnya perangkat GPU tercatat sebelum render gagal.
pub fn attach_wgpu_diagnostics(render_state: Option<&egui_wgpu::RenderState>) {
    let Some(rs) = render_state else {
        return;
    };
    let path = crash_log_path();
    rs.device.set_device_lost_callback(move |reason, msg| {
        let entry = format!("wgpu device lost ({reason:?}): {msg}");
        eprintln!("HyperFetch: {entry}");
        append_crash_log_at(&path, "wgpu-device-lost", &entry);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_hardware_dx12_then_gl_then_warp_and_avoids_vulkan_first() {
        let candidates = [
            (wgpu::Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, true),
            (wgpu::Backend::Dx12, wgpu::DeviceType::Cpu, true),
            (wgpu::Backend::Gl, wgpu::DeviceType::DiscreteGpu, true),
            (wgpu::Backend::Dx12, wgpu::DeviceType::DiscreteGpu, true),
        ];
        assert_eq!(select_preferred_adapter_index(&candidates), Some(3));

        let no_hw_dx12 = [
            (wgpu::Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, true),
            (wgpu::Backend::Dx12, wgpu::DeviceType::Cpu, true),
            (wgpu::Backend::Gl, wgpu::DeviceType::IntegratedGpu, true),
        ];
        assert_eq!(select_preferred_adapter_index(&no_hw_dx12), Some(2));

        let warp_over_unsupported = [
            (wgpu::Backend::Dx12, wgpu::DeviceType::DiscreteGpu, false),
            (wgpu::Backend::Dx12, wgpu::DeviceType::Cpu, true),
        ];
        assert_eq!(
            select_preferred_adapter_index(&warp_over_unsupported),
            Some(1)
        );
    }

    #[test]
    fn windows_default_selects_single_backend_without_vulkan_unless_overridden() {
        let default = effective_backends(None);
        if cfg!(target_os = "windows") {
            assert_eq!(default, wgpu::Backends::DX12);
            assert!(!default.contains(wgpu::Backends::VULKAN));
            assert!(!default.contains(wgpu::Backends::GL));
        }
        assert_eq!(
            effective_backends(Some(wgpu::Backends::VULKAN)),
            wgpu::Backends::VULKAN
        );
    }

    #[test]
    fn single_backend_probe_prefers_hw_dx12_then_hw_gl_then_warp() {
        assert_eq!(
            choose_single_windows_backend(
                &[wgpu::DeviceType::DiscreteGpu, wgpu::DeviceType::Cpu],
                &[wgpu::DeviceType::DiscreteGpu],
            ),
            wgpu::Backends::DX12
        );
        assert_eq!(
            choose_single_windows_backend(
                &[wgpu::DeviceType::Cpu],
                &[wgpu::DeviceType::IntegratedGpu],
            ),
            wgpu::Backends::GL
        );
        assert_eq!(
            choose_single_windows_backend(&[wgpu::DeviceType::Cpu], &[]),
            wgpu::Backends::DX12
        );
        assert_eq!(
            choose_single_windows_backend(&[], &[wgpu::DeviceType::Cpu]),
            wgpu::Backends::GL
        );
        assert_eq!(
            choose_single_windows_backend(&[], &[]),
            wgpu::Backends::DX12
        );
    }

    #[test]
    fn append_crash_log_caps_growth_when_oversized() {
        let dir = std::env::temp_dir().join(format!(
            "hyperfetch_crash_log_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hyperfetch_crash.log");

        let big = vec![b'x'; (CRASH_LOG_MAX_BYTES as usize) + 128];
        fs::write(&path, &big).unwrap();
        append_crash_log_at(&path, "panic", "fresh error");

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("[panic] fresh error"));
        assert!(content.len() < 1024, "log oversized harus di-reset dulu");
        let _ = fs::remove_dir_all(&dir);
    }
}
