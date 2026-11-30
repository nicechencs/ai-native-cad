//! Serializes cold DX12, DXC, and Vulkan adapter, device, and pipeline
//! initialization across GPU crates in one process to prevent Windows driver
//! deadlocks. Keep steady-state GPU work outside this gate.

static GPU_DRIVER_INIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `f` under the process-wide GPU driver initialization lock.
pub fn with_gpu_driver_init_lock<R>(f: impl FnOnce() -> R) -> R {
    let _guard = GPU_DRIVER_INIT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    f()
}
