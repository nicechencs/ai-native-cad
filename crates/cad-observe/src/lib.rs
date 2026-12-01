//! Runtime observability contract shared by all CAD processes.
//!
//! Business crates only depend on `tracing` through this crate. Writing events
//! to disk is the job of the optional `sink` feature, enabled by process entry
//! points only. See `schemas/runtime-event.schema.json`.

pub mod codes;
pub mod display_env;
pub mod env;
pub mod gpu_gate;
pub mod i18n_catalog;
pub mod ids;
pub mod log_dir;
pub mod sanitize;
pub mod schema_constants;
#[cfg(feature = "sink")]
pub mod sink;

pub use display_env::{
    DisplayEnvironmentProbe, DisplayLaunchDecision, ENV_ALLOW_NON_INTERACTIVE_GUI,
    evaluate_display_launch_policy, probe_interactive_display,
};
pub use gpu_gate::with_gpu_driver_init_lock;
pub use ids::{
    current_trace_id, new_span_id, new_trace_id, resolve_trace_id, set_process_trace_id,
};
pub use sanitize::{sanitize_message, sanitize_path, truncate_message};
pub use tracing;
