use std::collections::{BTreeSet, HashMap, VecDeque};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Strip Windows verbatim (`\\?\` or `\\?\UNC\`) path prefixes so paths work cleanly
/// with CMake, Cargo linker directives, and downstream command arguments.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub fn resolve_workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir);
    strip_verbatim_prefix(root)
}

/// Derive Cargo's active profile directory (`target/<profile>`, `target/<triple>/<profile>`,
/// or `target/occt-ffi/<profile>`) from `OUT_DIR` (`<profile_dir>/build/<pkg>-<hash>/out`).
pub fn profile_dir_from_out_dir(out_dir: &Path) -> Option<PathBuf> {
    let clean = strip_verbatim_prefix(out_dir);
    let Some(raw) = clean.to_str() else {
        for ancestor in clean.ancestors() {
            if ancestor.file_name().and_then(|n| n.to_str()) == Some("build") {
                return ancestor.parent().map(Path::to_path_buf);
            }
        }
        return None;
    };

    let mut components: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in raw.char_indices() {
        if ch == '/' || ch == '\\' {
            if let Some(s) = start.take() {
                components.push((s, idx));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start {
        components.push((s, raw.len()));
    }

    for &(comp_start, comp_end) in components.iter().rev() {
        if comp_start == 0 || &raw[comp_start..comp_end] != "build" {
            continue;
        }
        let prefix = &raw[..comp_start];
        let trimmed = prefix.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            if prefix.starts_with('/') {
                return Some(PathBuf::from("/"));
            }
            if prefix.starts_with('\\') {
                return Some(PathBuf::from("\\"));
            }
            continue;
        }
        if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
            return Some(PathBuf::from(&prefix[..3]));
        }
        return Some(PathBuf::from(trimmed));
    }

    None
}

fn bridge_files_present(dir: &Path, target_os: &str) -> bool {
    match target_os {
        "windows" => {
            (dir.join("occt_bridge.lib").is_file() || dir.join("libocct_bridge.dll.a").is_file())
                && dir.join("occt_bridge.dll").is_file()
        }
        "macos" => dir.join("libocct_bridge.dylib").is_file(),
        _ => dir.join("libocct_bridge.so").is_file(),
    }
}

pub fn discover_bridge_dir_in(
    repo_root: &Path,
    target_os: &str,
    profile: &str,
    explicit_env: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(explicit) = explicit_env {
        let clean = strip_verbatim_prefix(explicit);
        if bridge_files_present(&clean, target_os) {
            return Some(clean);
        }
    }

    let candidates: &[&str] = if profile.eq_ignore_ascii_case("release") {
        &[
            "build/occt-bridge/Release",
            "build/occt-bridge/RelWithDebInfo",
            "build/occt-bridge",
            "build/occt-bridge/Debug",
            "cpp/occt-bridge/build/Release",
            "cpp/occt-bridge/build",
            "cpp/occt-bridge/build/Debug",
        ]
    } else {
        &[
            "build/occt-bridge/Release",
            "build/occt-bridge/Debug",
            "build/occt-bridge/RelWithDebInfo",
            "build/occt-bridge",
            "cpp/occt-bridge/build/Release",
            "cpp/occt-bridge/build/Debug",
            "cpp/occt-bridge/build",
        ]
    };

    for rel in candidates {
        let candidate = strip_verbatim_prefix(&repo_root.join(rel));
        if bridge_files_present(&candidate, target_os) {
            return Some(candidate);
        }
    }
    None
}

pub fn find_opencascade_cmake_dir(occt_root: &Path) -> Option<PathBuf> {
    let candidates = [
        occt_root.join("Library").join("lib").join("cmake").join("opencascade"),
        occt_root.join("Library").join("cmake"),
        occt_root.join("lib").join("cmake").join("opencascade"),
        occt_root.join("cmake"),
    ];
    for candidate in candidates {
        if candidate.join("OpenCASCADEConfig.cmake").is_file() {
            return Some(strip_verbatim_prefix(&candidate));
        }
    }
    None
}

fn find_cmake_executable(target_os: &str) -> PathBuf {
    if let Some(explicit) = env::var_os("CMAKE") {
        let p = strip_verbatim_prefix(Path::new(&explicit));
        if p.is_file() {
            return p;
        }
    }
    if Command::new("cmake")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        return PathBuf::from("cmake");
    }
    if target_os == "windows" {
        for fixed in [
            r"C:\Program Files\CMake\bin\cmake.exe",
            r"C:\Program Files (x86)\CMake\bin\cmake.exe",
        ] {
            let p = PathBuf::from(fixed);
            if p.is_file() {
                return p;
            }
        }
        let vs_root = Path::new(r"C:\Program Files\Microsoft Visual Studio");
        if let Ok(years) = fs::read_dir(vs_root) {
            let mut year_dirs: Vec<PathBuf> = years.flatten().map(|e| e.path()).collect();
            year_dirs.sort();
            year_dirs.reverse();
            for year_dir in year_dirs {
                let Ok(editions) = fs::read_dir(&year_dir) else {
                    continue;
                };
                for edition in editions.flatten() {
                    let candidate = edition
                        .path()
                        .join("Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe");
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
    }
    PathBuf::from("cmake")
}

fn try_auto_build_bridge(repo_root: &Path, target_os: &str, profile: &str) -> Result<PathBuf, String> {
    let source_dir = strip_verbatim_prefix(&repo_root.join("cpp").join("occt-bridge"));
    if !source_dir.join("CMakeLists.txt").is_file() {
        return Err(format!("missing {}", source_dir.join("CMakeLists.txt").display()));
    }
    let occt_root = env::var_os("OCCT_ROOT")
        .map(PathBuf::from)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|| strip_verbatim_prefix(&repo_root.join("cpp").join("occt-prebuilt")));
    let cmake_dir = find_opencascade_cmake_dir(&occt_root).ok_or_else(|| {
        format!(
            "OpenCASCADEConfig.cmake not found under {} (run scripts/fetch-occt-prebuilt.* or set OCCT_ROOT)",
            occt_root.display()
        )
    })?;

    let cmake_bin = find_cmake_executable(target_os);
    let build_dir = strip_verbatim_prefix(&repo_root.join("build").join("occt-bridge"));
    let mut cfg = Command::new(&cmake_bin);
    cfg.arg("-S")
        .arg(&source_dir)
        .arg("-B")
        .arg(&build_dir)
        .arg(format!("-DOpenCASCADE_DIR={}", cmake_dir.display()));
    if target_os != "windows" {
        let build_type = if profile.eq_ignore_ascii_case("release") {
            "Release"
        } else {
            "RelWithDebInfo"
        };
        cfg.arg(format!("-DCMAKE_BUILD_TYPE={build_type}"));
    }
    let cfg_status = cfg
        .status()
        .map_err(|err| format!("failed to invoke cmake configure: {err}"))?;
    if !cfg_status.success() {
        return Err(format!("cmake configure exited with {cfg_status}"));
    }

    let config = "Release";
    let build_status = Command::new(&cmake_bin)
        .arg("--build")
        .arg(&build_dir)
        .arg("--config")
        .arg(config)
        .arg("--target")
        .arg("occt_bridge")
        .status()
        .map_err(|err| format!("failed to invoke cmake build: {err}"))?;
    if !build_status.success() {
        return Err(format!("cmake build exited with {build_status}"));
    }

    discover_bridge_dir_in(repo_root, target_os, profile, None)
        .ok_or_else(|| format!("occt_bridge built in {} but output library not found", build_dir.display()))
}

fn le_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

/// Parse imported DLL names from a PE / PE32+ binary's Import Directory Table.
pub fn read_pe_imports(bytes: &[u8]) -> Vec<String> {
    if bytes.get(0..2) != Some(b"MZ") {
        return Vec::new();
    }
    let Some(pe_off_u32) = le_u32(bytes, 0x3c) else {
        return Vec::new();
    };
    let pe_off = pe_off_u32 as usize;
    if bytes.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Vec::new();
    }
    let Some(num_sections) = le_u16(bytes, pe_off + 6) else {
        return Vec::new();
    };
    let Some(opt_header_size) = le_u16(bytes, pe_off + 20) else {
        return Vec::new();
    };
    let opt_off = pe_off + 24;
    let Some(magic) = le_u16(bytes, opt_off) else {
        return Vec::new();
    };
    let dd_off = match magic {
        0x20b => opt_off + 112, // PE32+
        0x10b => opt_off + 96,  // PE32
        _ => return Vec::new(),
    };
    // Import directory is DataDirectory[1], 8 bytes after DataDirectory[0].
    let Some(import_rva) = le_u32(bytes, dd_off + 8) else {
        return Vec::new();
    };
    if import_rva == 0 {
        return Vec::new();
    }

    let sec_table_off = opt_off + opt_header_size as usize;
    let mut sections: Vec<(u32, u32, u32)> = Vec::with_capacity(num_sections as usize);
    for idx in 0..num_sections as usize {
        let entry_off = sec_table_off + idx * 40;
        let (Some(vsize), Some(vaddr), Some(rsize), Some(rptr)) = (
            le_u32(bytes, entry_off + 8),
            le_u32(bytes, entry_off + 12),
            le_u32(bytes, entry_off + 16),
            le_u32(bytes, entry_off + 20),
        ) else {
            break;
        };
        sections.push((vaddr, vsize.max(rsize), rptr));
    }

    let rva_to_offset = |rva: u32| -> Option<usize> {
        for &(va, span, raw_ptr) in &sections {
            if rva >= va && rva < va.saturating_add(span) {
                return Some(raw_ptr.saturating_add(rva - va) as usize);
            }
        }
        None
    };

    let Some(mut desc_off) = rva_to_offset(import_rva) else {
        return Vec::new();
    };

    let mut names = Vec::new();
    while let (Some(orig_first), Some(name_rva), Some(first_thunk)) = (
        le_u32(bytes, desc_off),
        le_u32(bytes, desc_off + 12),
        le_u32(bytes, desc_off + 16),
    ) {
        if orig_first == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        if name_rva != 0 {
            if let Some(name_off) = rva_to_offset(name_rva) {
                if let Some(tail) = bytes.get(name_off..) {
                    if let Some(nul) = tail.iter().position(|&b| b == 0) {
                        if let Ok(dll_name) = std::str::from_utf8(&tail[..nul]) {
                            if !dll_name.is_empty() {
                                names.push(dll_name.to_owned());
                            }
                        }
                    }
                }
            }
        }
        desc_off = desc_off.saturating_add(20);
    }
    names
}

fn is_windows_api_set(dll_name_lower: &str) -> bool {
    dll_name_lower.starts_with("api-ms-win-") || dll_name_lower.starts_with("ext-ms-win-")
}

/// Starting from `entry_dll` (e.g. `occt_bridge.dll`), walk the PE import closure
/// across `runtime_dirs` so only required local/OCCT/CRT DLLs are staged.
pub fn collect_windows_pe_closure_from_dirs(
    entry_dll: &Path,
    runtime_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let mut available: HashMap<String, PathBuf> = HashMap::new();
    for dir in runtime_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".dll") {
                available.entry(lower).or_insert(path);
            }
        }
    }

    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut resolved: Vec<PathBuf> = Vec::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();

    if let Some(entry_name) = entry_dll.file_name().and_then(|n| n.to_str()) {
        visited.insert(entry_name.to_ascii_lowercase());
    }
    resolved.push(strip_verbatim_prefix(entry_dll));
    queue.push_back(entry_dll.to_path_buf());

    while let Some(cur) = queue.pop_front() {
        let Ok(bytes) = fs::read(&cur) else {
            continue;
        };
        for imp in read_pe_imports(&bytes) {
            let lower = imp.to_ascii_lowercase();
            if is_windows_api_set(&lower) || visited.contains(&lower) {
                continue;
            }
            if let Some(found) = available.get(&lower) {
                visited.insert(lower);
                let clean = strip_verbatim_prefix(found);
                resolved.push(clean.clone());
                queue.push_back(clean);
            }
        }
    }

    resolved
}

fn collect_posix_runtime_libs(
    bridge_dir: &Path,
    runtime_dirs: &[PathBuf],
    target_os: &str,
) -> Vec<PathBuf> {
    let mut libs: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    let is_shared_lib = |name: &str| -> bool {
        if target_os == "macos" {
            name.ends_with(".dylib")
        } else {
            name.ends_with(".so") || name.contains(".so.")
        }
    };

    for dir in std::iter::once(bridge_dir).chain(runtime_dirs.iter().map(|p| p.as_path())) {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_shared_lib(name) {
                continue;
            }
            if seen.insert(name.to_owned()) {
                libs.push(strip_verbatim_prefix(&path));
            }
        }
    }
    libs
}

pub fn candidate_runtime_dirs(repo_root: &Path, bridge_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![strip_verbatim_prefix(bridge_dir)];
    if let Some(explicit_bin) = env::var_os("OCCT_RUNTIME_BIN_DIR") {
        let clean = strip_verbatim_prefix(Path::new(&explicit_bin));
        if clean.is_dir() {
            dirs.push(clean);
        }
    }
    if let Some(occt_root) = env::var_os("OCCT_ROOT") {
        let root = strip_verbatim_prefix(Path::new(&occt_root));
        for sub in ["Library/bin", "bin", "lib", "."] {
            let d = root.join(sub);
            if d.is_dir() {
                dirs.push(d);
            }
        }
    }
    for rel in [
        "cpp/occt-prebuilt/Library/bin",
        "cpp/occt-prebuilt",
        "cpp/occt-prebuilt/lib",
    ] {
        let d = strip_verbatim_prefix(&repo_root.join(rel));
        if d.is_dir() {
            dirs.push(d);
        }
    }
    dirs
}

pub fn collect_runtime_libraries(
    bridge_dir: &Path,
    runtime_dirs: &[PathBuf],
    target_os: &str,
) -> Vec<PathBuf> {
    if target_os == "windows" {
        let entry = bridge_dir.join("occt_bridge.dll");
        if entry.is_file() {
            return collect_windows_pe_closure_from_dirs(&entry, runtime_dirs);
        }
        return Vec::new();
    }
    collect_posix_runtime_libs(bridge_dir, runtime_dirs, target_os)
}

fn is_file_up_to_date(src: &Path, dst: &Path) -> bool {
    let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(src), fs::metadata(dst)) else {
        return false;
    };
    if src_meta.len() != dst_meta.len() {
        return false;
    }
    match (src_meta.modified(), dst_meta.modified()) {
        (Ok(s_t), Ok(d_t)) => d_t >= s_t,
        _ => true,
    }
}

/// Copy runtime libraries into `<profile_dir>` and link/copy them into `<profile_dir>/deps`
/// so both top-level binaries (`cad-cli.exe`) and `cargo test` binaries run cleanly.
pub fn stage_libraries_to_dir(
    libs: &[PathBuf],
    profile_dir: &Path,
    also_deps: bool,
) -> Result<usize, String> {
    fs::create_dir_all(profile_dir)
        .map_err(|err| format!("failed to create {}: {err}", profile_dir.display()))?;
    let deps_dir = profile_dir.join("deps");
    if also_deps {
        fs::create_dir_all(&deps_dir)
            .map_err(|err| format!("failed to create {}: {err}", deps_dir.display()))?;
    }

    let mut updated = 0usize;
    for src in libs {
        let Some(file_name) = src.file_name() else {
            continue;
        };
        let profile_dst = profile_dir.join(file_name);
        if !is_file_up_to_date(src, &profile_dst) {
            fs::copy(src, &profile_dst).map_err(|err| {
                format!(
                    "failed to copy {} -> {}: {err}",
                    src.display(),
                    profile_dst.display()
                )
            })?;
            updated += 1;
        }
        if also_deps {
            let deps_dst = deps_dir.join(file_name);
            if !is_file_up_to_date(&profile_dst, &deps_dst) {
                let _ = fs::remove_file(&deps_dst);
                if fs::hard_link(&profile_dst, &deps_dst).is_err() {
                    fs::copy(&profile_dst, &deps_dst).map_err(|err| {
                        format!(
                            "failed to stage {} -> {}: {err}",
                            profile_dst.display(),
                            deps_dst.display()
                        )
                    })?;
                }
            }
        }
    }
    Ok(updated)
}

pub fn run() {
    let repo_root = resolve_workspace_root();
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let profile = env::var("PROFILE").unwrap_or_else(|_| "debug".to_owned());
    let explicit_bridge = env::var_os("OCCT_BRIDGE_LIB_DIR").map(PathBuf::from);

    let bridge_dir = discover_bridge_dir_in(
        &repo_root,
        &target_os,
        &profile,
        explicit_bridge.as_deref(),
    )
    .or_else(|| {
        let auto_build = env::var("AICAD_AUTO_BUILD_OCCT_BRIDGE")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        if !auto_build {
            return None;
        }
        match try_auto_build_bridge(&repo_root, &target_os, &profile) {
            Ok(dir) => Some(dir),
            Err(reason) => {
                println!(
                    "cargo:warning=OCCT bridge auto-discovery/build skipped ({reason}); set OCCT_BRIDGE_LIB_DIR before linking occt-ffi"
                );
                None
            }
        }
    });

    let Some(bridge_dir) = bridge_dir else {
        println!("cargo:rustc-link-lib=dylib=occt_bridge");
        return;
    };

    println!("cargo:rustc-link-search=native={}", bridge_dir.display());
    println!("cargo:rustc-link-lib=dylib=occt_bridge");

    let bridge_watch_files: &[&str] = match target_os.as_str() {
        "windows" => &["occt_bridge.dll", "occt_bridge.lib", "libocct_bridge.dll.a"],
        "macos" => &["libocct_bridge.dylib"],
        _ => &["libocct_bridge.so"],
    };
    for file_name in bridge_watch_files {
        let watched = bridge_dir.join(file_name);
        if watched.is_file() {
            println!("cargo:rerun-if-changed={}", watched.display());
        }
    }

    let stage_enabled = env::var("AICAD_STAGE_OCCT_RUNTIME")
        .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    if !stage_enabled {
        return;
    }

    let Some(out_dir) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let Some(profile_dir) = profile_dir_from_out_dir(&out_dir) else {
        println!(
            "cargo:warning=Could not resolve Cargo profile dir from OUT_DIR={}; skipping OCCT DLL staging",
            out_dir.display()
        );
        return;
    };

    let runtime_dirs = candidate_runtime_dirs(&repo_root, &bridge_dir);
    let libs = collect_runtime_libraries(&bridge_dir, &runtime_dirs, &target_os);
    if let Err(err) = stage_libraries_to_dir(&libs, &profile_dir, true) {
        println!("cargo:warning=Failed to stage OCCT runtime libraries: {err}");
    }
}
