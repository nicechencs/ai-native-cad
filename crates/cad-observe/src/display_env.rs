//! Local display detection and GUI launch policy for process entry points.

use crate::codes::R017_NON_INTERACTIVE_DISPLAY;

/// Opt in to GUI launch from a non-interactive session.
pub const ENV_ALLOW_NON_INTERACTIVE_GUI: &str = "AICAD_ALLOW_NON_INTERACTIVE_GUI";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayEnvironmentProbe {
    pub interactive: bool,
    pub session_label: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayLaunchDecision {
    Proceed,
    ProceedWithWarning { code: &'static str, message: String },
    Block { code: &'static str, message: String },
}

fn interactive_probe(session_label: &str) -> DisplayEnvironmentProbe {
    DisplayEnvironmentProbe {
        interactive: true,
        session_label: session_label.to_owned(),
        warning: None,
    }
}

fn non_interactive_probe(session_label: &str, reason: &str) -> DisplayEnvironmentProbe {
    DisplayEnvironmentProbe {
        interactive: false,
        session_label: session_label.to_owned(),
        warning: Some(format!(
            "{reason} Launch from an interactive desktop session."
        )),
    }
}

/// A Windows GUI is interactive only on the visible `WinSta0` window station.
pub fn classify_windows_window_station(
    station_name: &str,
    wsf_visible: bool,
) -> DisplayEnvironmentProbe {
    if wsf_visible && station_name.eq_ignore_ascii_case("WinSta0") {
        return interactive_probe(station_name);
    }

    // Keep ordinary station identifiers while excluding paths and control
    // characters and bounding the diagnostic label length.
    let session_label = if !station_name.is_empty()
        && station_name.len() <= 64
        && station_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'$'))
    {
        station_name
    } else {
        "unknown"
    };
    let reason = if station_name.is_empty() {
        "Windows could not identify the process window station."
    } else {
        "Windows requires a visible WinSta0 window station for GUI launch."
    };
    non_interactive_probe(session_label, reason)
}

/// A non-empty Wayland or X11 display variable indicates an interactive session.
pub fn classify_unix_display(
    display: Option<&str>,
    wayland_display: Option<&str>,
) -> DisplayEnvironmentProbe {
    if wayland_display.is_some_and(|value| !value.is_empty()) {
        interactive_probe("wayland")
    } else if display.is_some_and(|value| !value.is_empty()) {
        interactive_probe("x11")
    } else {
        non_interactive_probe(
            "headless",
            "DISPLAY and WAYLAND_DISPLAY are both unset or empty.",
        )
    }
}

/// Evaluate GUI launch using a probe and explicit flag or environment overrides.
pub fn evaluate_display_launch_policy(
    probe: &DisplayEnvironmentProbe,
    allow_non_interactive_flag: bool,
    allow_non_interactive_env: Option<&str>,
) -> DisplayLaunchDecision {
    if probe.interactive {
        return DisplayLaunchDecision::Proceed;
    }

    let allow_non_interactive = allow_non_interactive_flag
        || allow_non_interactive_env.is_some_and(|value| {
            ["1", "true", "yes", "on"]
                .iter()
                .any(|truthy| value.eq_ignore_ascii_case(truthy))
        });
    let impact = "The GUI window would be invisible in this isolated or headless session.";
    let message = match &probe.warning {
        Some(warning) => format!("{impact} {warning}"),
        None => impact.to_owned(),
    };

    if allow_non_interactive {
        DisplayLaunchDecision::ProceedWithWarning {
            code: R017_NON_INTERACTIVE_DISPLAY,
            message: format!("GUI launch was explicitly allowed. {message}"),
        }
    } else {
        DisplayLaunchDecision::Block {
            code: R017_NON_INTERACTIVE_DISPLAY,
            message: format!(
                "{message} Use cad-cli or Live-Attach. To proceed anyway, pass \
                 --allow-non-interactive or set {ENV_ALLOW_NON_INTERACTIVE_GUI}=1."
            ),
        }
    }
}

/// Inspect the current process's Windows window station.
#[cfg(windows)]
pub fn probe_interactive_display() -> DisplayEnvironmentProbe {
    use std::ptr::{from_mut, null_mut};
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, UOI_NAME, USEROBJECTFLAGS,
    };

    const WSF_VISIBLE: u32 = 0x0001;

    let mut bytes_needed = 0;
    let mut flags = USEROBJECTFLAGS::default();
    // SAFETY: The station handle belongs to the process and is used only after
    // a null check. The size query uses a null buffer with zero length. The
    // reads pass aligned, writable buffers of at least the specified byte size
    // and a separate writable length output.
    let (wide_name, flags_read) = unsafe {
        let station = GetProcessWindowStation();
        if station.is_null() {
            return classify_windows_window_station("", false);
        }

        GetUserObjectInformationW(station, UOI_NAME, null_mut(), 0, &mut bytes_needed);
        let mut wide_name = vec![0u16; (bytes_needed as usize).div_ceil(size_of::<u16>())];
        if wide_name.is_empty()
            || GetUserObjectInformationW(
                station,
                UOI_NAME,
                wide_name.as_mut_ptr().cast(),
                bytes_needed,
                &mut bytes_needed,
            ) == 0
        {
            return classify_windows_window_station("", false);
        }

        let flags_read = GetUserObjectInformationW(
            station,
            UOI_FLAGS,
            from_mut(&mut flags).cast(),
            size_of::<USEROBJECTFLAGS>() as u32,
            &mut bytes_needed,
        );
        (wide_name, flags_read != 0)
    };

    let name_units = wide_name
        .split(|&unit| unit == 0)
        .next()
        .unwrap_or_default();
    let station_name = String::from_utf16_lossy(name_units);
    classify_windows_window_station(
        &station_name,
        flags_read && flags.dwFlags & WSF_VISIBLE != 0,
    )
}

/// Inspect display variables for the current Unix process.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn probe_interactive_display() -> DisplayEnvironmentProbe {
    use std::ffi::OsStr;

    let display = std::env::var_os("DISPLAY");
    let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
    classify_unix_display(
        display.as_deref().map(OsStr::to_string_lossy).as_deref(),
        wayland_display
            .as_deref()
            .map(OsStr::to_string_lossy)
            .as_deref(),
    )
}

/// Assume an Aqua session unless SSH is present without any GUI context hints.
#[cfg(target_os = "macos")]
pub fn probe_interactive_display() -> DisplayEnvironmentProbe {
    let has_env = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let has_gui_hint = [
        "TERM_PROGRAM",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "__CFBundleIdentifier",
    ]
    .into_iter()
    .any(has_env);
    if has_env("SSH_CONNECTION") && !has_gui_hint {
        non_interactive_probe("ssh", "The macOS SSH session has no GUI context.")
    } else {
        interactive_probe("macos")
    }
}

/// Allow launch by default on platforms without display detection.
#[cfg(not(any(windows, unix)))]
pub fn probe_interactive_display() -> DisplayEnvironmentProbe {
    interactive_probe("unknown")
}
