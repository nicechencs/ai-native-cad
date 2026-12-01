//! Runtime error codes (R codes). Distinct from compile diagnostics (E/W codes).

pub use crate::schema_constants::runtime_codes::{
    ALL, R010_GPU_FALLBACK, R011_IPC_FAILED, R012_KERNEL_NATIVE, R013_EMPTY_ISOSURFACE,
    R014_VLM_DEGRADED, R015_DAEMON_RECONNECT, R016_IO_ERROR, R017_NON_INTERACTIVE_DISPLAY,
};
