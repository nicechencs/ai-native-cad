use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DesktopLaunchArgs {
    pub open_project: Option<PathBuf>,
    pub allow_non_interactive: bool,
}

/// Convert ordinary verbatim drive and UNC paths to their normal Windows forms.
/// Other namespaces, such as volume GUID paths, have no equivalent without the prefix.
pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let Some(rest) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) else {
        return path.to_path_buf();
    };
    if rest
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn has_aicad_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("aicad"))
}

fn validate_project_argument(path: &Path) -> Result<(), String> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return Err("Project path must be non-empty and contain no NUL bytes".into());
    }
    if !has_aicad_extension(path) {
        return Err("Project path must have an .aicad extension".into());
    }
    Ok(())
}

pub fn parse_launch_args<I, S>(args: I) -> Result<DesktopLaunchArgs, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut launch = DesktopLaunchArgs::default();
    let mut args = args.into_iter().skip(1).map(Into::into).peekable();
    let mut positional_only = false;
    while let Some(arg) = args.next() {
        let raw = arg.as_encoded_bytes();
        let path = match raw {
            _ if positional_only => PathBuf::from(arg),
            b"--" => {
                positional_only = true;
                continue;
            }
            b"--allow-non-interactive" => {
                launch.allow_non_interactive = true;
                continue;
            }
            b"--open" => PathBuf::from(
                args.next_if(|value| !value.as_encoded_bytes().starts_with(b"-"))
                    .ok_or("--open requires an .aicad path")?,
            ),
            _ if raw.starts_with(b"--open=") => {
                let text = arg.to_str().ok_or("Project path must be valid Unicode")?;
                PathBuf::from(&text[7..])
            }
            _ if raw.starts_with(b"-") => {
                // A bare foreign option may take a separate value. Keep that
                // value out of native open routing, even if it ends in .aicad.
                if !raw.contains(&b'=') && !raw.starts_with(b"-psn_") {
                    args.next_if(|value| !value.as_encoded_bytes().starts_with(b"-"));
                }
                continue;
            }
            _ => PathBuf::from(arg),
        };
        validate_project_argument(&path)?;
        if launch.open_project.replace(path).is_some() {
            return Err("Only one .aicad project can be opened per launch".into());
        }
    }
    Ok(launch)
}

pub(crate) fn resolve_forwarded_open_path(path: PathBuf, cwd: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path);
    }
    if !cwd.is_absolute()
        || path.has_root()
        || matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(_))
        )
    {
        return Err(
            "Cannot resolve the project against the second instance's working directory".into(),
        );
    }
    Ok(cwd.join(path))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingOpenProject {
    pub path: String,
    pub source: String,
}

#[derive(Default)]
pub struct PendingOpenProjectState {
    pending: Mutex<Option<PendingOpenProject>>,
    authorized_paths: Mutex<BTreeSet<PathBuf>>,
}

impl PendingOpenProjectState {
    pub(crate) fn take_pending(&self) -> Option<PendingOpenProject> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub(crate) fn resolve_authorized_path(
        &self,
        requested: &Path,
    ) -> Result<Option<PathBuf>, String> {
        // Look up the request without filesystem access and use the stored path.
        let path = self
            .authorized_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(requested)
            .cloned();
        let Some(path) = path else { return Ok(None) };
        let canonical = fs::canonicalize(&path)
            .map_err(|_| "The native project path is no longer available")?;
        if strip_windows_verbatim_prefix(&canonical) != path {
            return Err(
                "The native project path has changed. Open it again from the desktop host.".into(),
            );
        }
        Ok(Some(path))
    }
}

pub fn authorize_native_open_path(
    state: &PendingOpenProjectState,
    raw_path: &Path,
) -> Result<String, String> {
    authorize_native_open_project(state, raw_path, "cli").map(|open| open.path)
}

pub(crate) fn authorize_native_open_project(
    state: &PendingOpenProjectState,
    raw_path: &Path,
    source: &str,
) -> Result<PendingOpenProject, String> {
    validate_project_argument(raw_path)?;
    let canonical =
        fs::canonicalize(raw_path).map_err(|_| "Cannot access the requested .aicad project")?;
    let path = strip_windows_verbatim_prefix(&canonical);
    validate_project_argument(&path)?;
    if path != canonical && fs::canonicalize(&path).ok().as_ref() != Some(&canonical) {
        return Err(
            "Cannot represent the requested .aicad project as a normal Windows path".into(),
        );
    }
    let payload = PendingOpenProject {
        path: path
            .to_str()
            .ok_or("Project path must be valid Unicode")?
            .to_owned(),
        source: source.to_owned(),
    };
    cad_container::detect_storage_kind(&path)
        .map_err(|_| "The requested path is not a supported .aicad container")?;

    let mut pending = state.pending.lock().unwrap_or_else(|e| e.into_inner());
    state
        .authorized_paths
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path);
    // Secondary launches can arrive while the primary instance is still setting up.
    if source != "cli" || pending.is_none() {
        *pending = Some(payload.clone());
    }
    Ok(payload)
}
