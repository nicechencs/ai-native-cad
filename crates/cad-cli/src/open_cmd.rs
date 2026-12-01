use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use cad_observe::{
    DisplayEnvironmentProbe, DisplayLaunchDecision, ENV_ALLOW_NON_INTERACTIVE_GUI, codes,
};
use clap::Args;
use serde_json::{Value, json};

use crate::runtime_host::{HostError, strip_windows_verbatim, try_live_client};

const DESKTOP_BIN_ENV: &str = "CAD_DESKTOP_BIN";

#[derive(Args)]
pub(crate) struct OpenArgs {
    /// Existing .aicad project.
    path: PathBuf,
    /// Allow desktop launch even when the GUI will be invisible.
    #[arg(long)]
    allow_non_interactive: bool,
    /// Resolve the destination without opening the project.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: OpenArgs) -> ExitCode {
    match open(&args) {
        Ok(reply) => {
            if args.json {
                println!("{reply}");
            } else if args.dry_run && reply["mode"] == "desktop" {
                println!("Desktop command {} {}", reply["executable"], reply["args"]);
            } else if reply["mode"] == "live_attach" {
                println!(
                    "{} Live-Attach desktop",
                    if args.dry_run {
                        "Would notify"
                    } else {
                        "Notified"
                    }
                );
            } else {
                println!("Desktop launch requested");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let message = cad_observe::sanitize_message(&err.message);
            if args.json {
                println!(
                    "{}",
                    json!({ "status": "error", "code": err.code, "message": message })
                );
            }
            tracing::error!(code = %err.code, "{message}");
            eprintln!("[{}] {message}", err.code);
            ExitCode::FAILURE
        }
    }
}

fn open(args: &OpenArgs) -> Result<Value, HostError> {
    if !args
        .path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("aicad"))
    {
        return Err(HostError::new(
            "E400_INVALID_ARGUMENT",
            "Project path must have an .aicad extension",
        ));
    }
    let path = std::fs::canonicalize(&args.path)
        .map(|path| strip_windows_verbatim(&path))
        .map_err(|_| {
            HostError::new(
                codes::R016_IO_ERROR,
                "Cannot access the requested .aicad project",
            )
        })?;
    if let Some(live) = path
        .ancestors()
        .skip(1)
        .filter(|root| root.join(cad_runtime::RUNTIME_DISCOVERY_FILE).is_file())
        .find_map(|root| try_live_client(root, None, false))
    {
        if !args.dry_run {
            live.open_desktop_project(&path)?;
        }
        return Ok(json!({ "status": "ok", "mode": "live_attach", "dry_run": args.dry_run }));
    }

    let probe = cad_observe::probe_interactive_display();
    let allow_env = env::var(ENV_ALLOW_NON_INTERACTIVE_GUI).ok();
    let warning = launch_warning(&probe, args.allow_non_interactive, allow_env.as_deref())?;
    if let Some(warning) = &warning {
        tracing::warn!(code = codes::R017_NON_INTERACTIVE_DISPLAY, "{warning}");
        eprintln!("[{}] {warning}", codes::R017_NON_INTERACTIVE_DISPLAY);
    }

    cad_container::detect_storage_kind(&path).map_err(|_| {
        HostError::new(
            "E400_INVALID_ARGUMENT",
            "The requested path is not a supported .aicad container",
        )
    })?;
    let cli_exe = env::current_exe().ok();
    let candidates = cli_exe.as_deref().and_then(Path::parent);
    let exe = locate_desktop(
        env::var_os(DESKTOP_BIN_ENV).as_deref(),
        candidates,
        env::var_os("PATH").as_deref(),
    )?;
    let command_args = desktop_args(&path, args.allow_non_interactive);
    let mut reply = json!({ "status": "ok", "mode": "desktop", "dry_run": args.dry_run });
    if let Some(warning) = warning {
        reply["warning"] =
            json!({ "code": codes::R017_NON_INTERACTIVE_DISPLAY, "message": warning });
    }
    if args.dry_run {
        reply["executable"] = json!(exe.to_string_lossy());
        reply["args"] = json!(
            command_args
                .iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
        );
    } else {
        Command::new(exe)
            .args(command_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                HostError::new(
                    codes::R016_IO_ERROR,
                    format!("Could not start the desktop executable: {err}"),
                )
            })?;
    }
    Ok(reply)
}

fn launch_warning(
    probe: &DisplayEnvironmentProbe,
    allow_flag: bool,
    allow_env: Option<&str>,
) -> Result<Option<String>, HostError> {
    match cad_observe::evaluate_display_launch_policy(probe, allow_flag, allow_env) {
        DisplayLaunchDecision::Proceed => Ok(None),
        DisplayLaunchDecision::ProceedWithWarning { message, .. } => {
            Ok(Some(cad_observe::sanitize_message(&message)))
        }
        DisplayLaunchDecision::Block { code, message } => Err(HostError::new(code, message)),
    }
}

fn desktop_args(path: &Path, allow_non_interactive: bool) -> Vec<OsString> {
    let mut arguments = vec![OsString::from("--open"), path.as_os_str().to_owned()];
    if allow_non_interactive {
        arguments.push(OsString::from("--allow-non-interactive"));
    }
    arguments
}

fn locate_desktop<'a>(
    configured: Option<&OsStr>,
    locations: impl IntoIterator<Item = &'a Path>,
    path_env: Option<&OsStr>,
) -> Result<PathBuf, HostError> {
    let resolve = |path: PathBuf| {
        let canonical = std::fs::canonicalize(path).ok()?;
        canonical
            .is_file()
            .then(|| strip_windows_verbatim(&canonical))
    };
    if let Some(configured) = configured.filter(|path| !path.is_empty()) {
        return resolve(PathBuf::from(configured)).ok_or_else(|| {
            HostError::new(
                codes::R016_IO_ERROR,
                format!("{DESKTOP_BIN_ENV} does not point to a desktop executable"),
            )
        });
    }
    let name = format!("ai-native-cad-desktop{}", env::consts::EXE_SUFFIX);
    for location in locations {
        if let Some(exe) = resolve(location.join(&name)) {
            return Ok(exe);
        }
        for root in location.ancestors() {
            let target = root.join("apps/desktop/src-tauri/target");
            for profile in ["release", "debug"] {
                if let Some(exe) = resolve(target.join(profile).join(&name)) {
                    return Ok(exe);
                }
            }
        }
    }
    path_env
        .into_iter()
        .flat_map(env::split_paths)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| resolve(dir.join(&name)))
        .ok_or_else(|| {
            HostError::new(
                codes::R016_IO_ERROR,
                format!("Desktop executable is missing. Install it or set {DESKTOP_BIN_ENV}."),
            )
        })
}
