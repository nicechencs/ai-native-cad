#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

strip_win_verbatim() {
    local raw=$1
    local unc_prefix='\\?\UNC\'
    local dos_prefix='\\?\'
    if [[ "$raw" == "$unc_prefix"* ]]; then
        printf '\\\\%s\n' "${raw#"$unc_prefix"}"
    elif [[ "$raw" == "$dos_prefix"* ]]; then
        printf '%s\n' "${raw#"$dos_prefix"}"
    else
        printf '%s\n' "$raw"
    fi
}

to_shell_path() {
    local raw
    raw=$(strip_win_verbatim "$1")
    if command -v cygpath >/dev/null 2>&1; then
        case "$raw" in
            [a-zA-Z]:/*|[a-zA-Z]:\\*|\\\\*)
                cygpath -u "$raw"
                return 0
                ;;
        esac
    fi
    printf '%s\n' "$raw"
}

out_dir=dist/release
profile=release
skip_frontend=false
skip_build=false
cli_only=false
with_occt=true
occt_flag_set=false
with_python=
python_flag_set=false
python_runtime_dir=
python_deps_dir=
python_wheelhouse=
skip_python_deps=false
require_python_deps=false
with_pdf_fonts=
pdf_fonts_dir=
no_zip=false
dry_run=false

while (($#)); do
    case "$1" in
        --out-dir)
            (($# >= 2)) && [[ -n "$2" ]] || fail "--out-dir requires a path"
            out_dir=$2
            shift 2
            ;;
        --profile)
            (($# >= 2)) || fail "--profile requires release or debug"
            profile=$2
            shift 2
            ;;
        --skip-frontend) skip_frontend=true; shift ;;
        --skip-build) skip_build=true; shift ;;
        --cli-only) cli_only=true; shift ;;
        --with-occt)
            $occt_flag_set && fail "Pass only one of --with-occt or --without-occt."
            with_occt=true
            occt_flag_set=true
            shift
            ;;
        --without-occt)
            $occt_flag_set && fail "Pass only one of --with-occt or --without-occt."
            with_occt=false
            occt_flag_set=true
            shift
            ;;
        --with-python)
            $python_flag_set && fail "Pass only one of --with-python or --without-python."
            with_python=true
            python_flag_set=true
            shift
            ;;
        --without-python)
            $python_flag_set && fail "Pass only one of --with-python or --without-python."
            with_python=false
            python_flag_set=true
            shift
            ;;
        --python-runtime-dir)
            (($# >= 2)) && [[ -n "$2" ]] || fail "--python-runtime-dir requires a path"
            python_runtime_dir=$2
            shift 2
            ;;
        --python-deps-dir)
            (($# >= 2)) && [[ -n "$2" ]] || fail "--python-deps-dir requires a path"
            python_deps_dir=$2
            shift 2
            ;;
        --wheelhouse)
            (($# >= 2)) && [[ -n "$2" ]] || fail "--wheelhouse requires a path"
            python_wheelhouse=$2
            shift 2
            ;;
        --skip-python-deps) skip_python_deps=true; shift ;;
        --require-python-deps) require_python_deps=true; shift ;;
        --with-pdf-fonts|--without-pdf-fonts)
            [[ -z "$with_pdf_fonts" ]] || fail "Pass only one of --with-pdf-fonts or --without-pdf-fonts."
            with_pdf_fonts=$1
            shift
            ;;
        --pdf-fonts-dir)
            (($# >= 2)) && [[ -n "$2" && "$2" != --* ]] || fail "--pdf-fonts-dir requires a path"
            pdf_fonts_dir=$2
            shift 2
            ;;
        --no-zip) no_zip=true; shift ;;
        --dry-run) dry_run=true; shift ;;
        *) fail "Unknown option: $1" ;;
    esac
done
if $skip_python_deps && $require_python_deps; then
    fail "Pass only one of --skip-python-deps or --require-python-deps."
fi
case "$profile" in
    release|debug) ;;
    *) fail "Invalid profile: $profile (expected release or debug)" ;;
esac
out_dir=$(to_shell_path "$out_dir")
case "$out_dir" in
    /*) ;;
    *) out_dir="$PWD/$out_dir" ;;
esac

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo_root"

resolve_path_from_repo() {
    local raw
    raw=$(to_shell_path "$1")
    case "$raw" in
        /*) printf '%s\n' "$raw" ;;
        *) printf '%s\n' "$repo_root/$raw" ;;
    esac
}
version=$(node -p "require('./package.json').version")
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$ ]] || fail "Invalid package version: $version"

exe_suffix=
runtime_dir=cpp/occt-prebuilt/lib
case "$(uname -s)" in
    Linux) platform=linux; bridge_name=libocct_bridge.so; library_glob='*.so*' ;;
    Darwin) platform=macos; bridge_name=libocct_bridge.dylib; library_glob='*.dylib' ;;
    MINGW*|MSYS*|CYGWIN*)
        platform=windows
        exe_suffix=.exe
        bridge_name=occt_bridge.dll
        library_glob='*.dll'
        runtime_dir=cpp/occt-prebuilt/Library/bin
        ;;
    *) fail "Unsupported platform: $(uname -s)" ;;
esac
case "$(uname -m)" in
    x86_64|amd64) arch=x64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) fail "Unsupported architecture: $(uname -m)" ;;
esac

has_python_exe() {
    local dir=$1
    if [[ "$platform" == windows ]]; then
        [[ -f "$dir/python.exe" ]]
    else
        [[ -f "$dir/bin/python3" || -f "$dir/bin/python" ]]
    fi
}

resolved_python_dir=
default_python_dir="$repo_root/runtime/python-standalone/$platform-$arch"
if [[ "$with_python" != "false" ]]; then
    if [[ -n "$python_runtime_dir" ]]; then
        candidate_python_dir=$(resolve_path_from_repo "$python_runtime_dir")
        if ! $dry_run && ! has_python_exe "$candidate_python_dir"; then
            fail "Standalone Python runtime executable not found under $candidate_python_dir"
        fi
        resolved_python_dir=$candidate_python_dir
    elif has_python_exe "$default_python_dir"; then
        resolved_python_dir=$default_python_dir
    elif [[ "$with_python" == "true" ]] && ! $dry_run; then
        fail "Standalone Python runtime not found under $default_python_dir. Run scripts/fetch-python-standalone.py --platform $platform-$arch or pass --python-runtime-dir."
    fi
fi

resolved_pdf_fonts_dir=
if [[ "$with_pdf_fonts" != --without-pdf-fonts ]]; then
    font_candidate=$(resolve_path_from_repo "${pdf_fonts_dir:-runtime/pdf-fonts}")
    for font in "$font_candidate"/*.[tT][tT][fF]; do
        if [[ -f "$font" ]]; then
            resolved_pdf_fonts_dir=$font_candidate
            break
        fi
    done
    if [[ -z "$resolved_pdf_fonts_dir" && ( "$with_pdf_fonts" == --with-pdf-fonts || -n "$pdf_fonts_dir" ) ]]; then
        $dry_run || fail "No valid .ttf PDF font pack found. Run scripts/fetch-pdf-fonts.py or pass --pdf-fonts-dir."
        resolved_pdf_fonts_dir=$font_candidate
    fi
fi

bundle_name="ai-native-cad-v$version-$platform-$arch"
bundle_path="$out_dir/$bundle_name"
archive_path=
if ! $no_zip; then
    archive_path="$bundle_path.tar.gz"
fi

desktop_manifest=apps/desktop/src-tauri/Cargo.toml
frontend_index=apps/studio-ui/dist/index.html
frontend_cmd=(pnpm --filter @ai-native-cad/studio-ui build)
cli_cmd=(cargo build -p cad-cli)
desktop_cmd=(cargo build --manifest-path "$desktop_manifest" --features custom-protocol)
if [[ "$profile" == release ]]; then
    cli_cmd+=(--release)
    desktop_cmd+=(--release)
fi
if $with_occt; then
    cli_cmd+=(--features occt-ffi)
    desktop_cmd+=(--features occt-ffi)
fi

resolve_cargo_artifact() {
    local bin_name=$1
    local default_rel=$2
    local candidates=()
    if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
        local target_base
        target_base=$(resolve_path_from_repo "$CARGO_TARGET_DIR")
        if $with_occt; then
            candidates+=("$target_base/occt-ffi/$profile/$bin_name")
        fi
        candidates+=("$target_base/$profile/$bin_name")
    fi
    if $with_occt; then
        candidates+=("$repo_root/target/occt-ffi/$profile/$bin_name")
    fi
    candidates+=("$repo_root/$default_rel")
    local candidate
    for candidate in "${candidates[@]}"; do
        if [[ -f "$candidate" ]]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    printf '%s\n' "${candidates[0]}"
}

binary_sources=("target/$profile/cad-cli$exe_suffix")
if ! $cli_only; then
    binary_sources+=("apps/desktop/src-tauri/target/$profile/ai-native-cad-desktop$exe_suffix")
fi

if $dry_run; then
    steps=()
    if ! $skip_build; then
        if ! $cli_only && ! $skip_frontend; then
            steps+=("${frontend_cmd[*]}" "Verify $frontend_index")
        fi
        steps+=("${cli_cmd[*]}")
        if ! $cli_only; then
            steps+=("${desktop_cmd[*]}")
        fi
    fi
    steps+=("Stage ${binary_sources[*]} in $bundle_path")
    if $with_occt; then
        if [[ "$platform" == windows ]]; then
            steps+=("Stage available $bridge_name, $runtime_dir/$library_glob, and cpp/occt-prebuilt/$library_glob")
        else
            steps+=("Stage available $bridge_name and $runtime_dir/$library_glob")
        fi
    fi
    if [[ -d "$repo_root/docs/public" || -d "$repo_root/docs" ]]; then
        steps+=("Stage docs/ into $bundle_path/docs")
    fi
    steps+=("Stage packages/python-sdk/src/aicad into $bundle_path/packages/python-sdk/src/aicad")
    steps+=("Stage schemas/materials.json into $bundle_path/schemas/materials.json")
    steps+=("Stage locales/ into $bundle_path/locales")
    if [[ -d "$repo_root/skills/aicad-engineering" ]]; then
        steps+=("Stage skills/aicad-engineering/ into $bundle_path/skills/aicad-engineering")
    fi
    if [[ -f "$repo_root/LICENSE" || -f "$repo_root/CHANGELOG.md" || -f "$repo_root/THIRD_PARTY_NOTICES.md" ]]; then
        steps+=("Stage LICENSE, CHANGELOG.md, and THIRD_PARTY_NOTICES.md into $bundle_path")
    fi
    if [[ -d "$repo_root/examples/aicad-projects/01_mounting_plate.aicad" || -f "$repo_root/examples/mvp-tier1-plates/01_mounting_plate.kcl" ]]; then
        steps+=("Stage starter examples into $bundle_path/examples")
    fi
    if [[ "$with_python" != "false" ]] && [[ "$with_python" == "true" || -n "$resolved_python_dir" ]]; then
        steps+=("Stage standalone Python runtime into $bundle_path/python")
    fi
    if [[ -n "$resolved_pdf_fonts_dir" ]]; then
        steps+=("Stage PDF fonts into $bundle_path/fonts")
    fi
    steps+=("Write README-PORTABLE.txt, BUILD-MANIFEST.json and SHA256SUMS.txt")
    if [[ -n "$archive_path" ]]; then
        steps+=("Create tar.gz archive at $archive_path")
    fi
    printf '[DRY-RUN] %s\n' "${steps[@]}"
    bundled_pdf_fonts=false
    [[ -n "$resolved_pdf_fonts_dir" ]] && bundled_pdf_fonts=true
    bundled_locales=false
    [[ -f "$repo_root/locales/manifest.json" ]] && bundled_locales=true
    node -e '
        const [version, profile, bundle, archive, bundledPdfFontsRaw, bundledLocalesRaw, ...steps] = process.argv.slice(1);
        console.log(JSON.stringify({
            version,
            profile,
            dryRun: true,
            bundle,
            archive: archive || null,
            bundledPdfFonts: bundledPdfFontsRaw === "true",
            bundledLocales: bundledLocalesRaw === "true",
            steps,
        }, null, 2));
    ' -- "$version" "$profile" "$bundle_path" "$archive_path" "$bundled_pdf_fonts" "$bundled_locales" "${steps[@]}"
    exit 0
fi

run_build() {
    printf '[BUILD] %s\n' "$*"
    "$@"
}

if $with_occt && ! $skip_build && [[ -z "${OCCT_BRIDGE_LIB_DIR:-}" ]]; then
    bridge_lib_candidates=(
        "build/occt-bridge/Release"
        "build/occt-bridge/RelWithDebInfo"
        "build/occt-bridge/MinSizeRel"
        "build/occt-bridge/Debug"
        "build/occt-bridge/$profile"
        "build/occt-bridge"
        "cpp/occt-bridge/build/Release"
        "cpp/occt-bridge/build/RelWithDebInfo"
        "cpp/occt-bridge/build/MinSizeRel"
        "cpp/occt-bridge/build/Debug"
        "cpp/occt-bridge/build/$profile"
        "cpp/occt-bridge/build"
    )
    for directory in "${bridge_lib_candidates[@]}"; do
        if [[ -f "$directory/occt_bridge.lib" || -f "$directory/libocct_bridge.so" || -f "$directory/libocct_bridge.dylib" ]]; then
            OCCT_BRIDGE_LIB_DIR=$(cd -- "$directory" && pwd)
            export OCCT_BRIDGE_LIB_DIR
            printf '[OCCT] OCCT_BRIDGE_LIB_DIR=%s\n' "$OCCT_BRIDGE_LIB_DIR"
            break
        fi
    done
    [[ -n "${OCCT_BRIDGE_LIB_DIR:-}" ]] || fail "OCCT bridge library not found. Build cpp/occt-bridge or set OCCT_BRIDGE_LIB_DIR."
fi

if ! $skip_build; then
    if ! $cli_only && ! $skip_frontend; then
        run_build "${frontend_cmd[@]}"
        [[ -f "$frontend_index" ]] || fail "Frontend build did not produce $frontend_index"
    fi
    run_build "${cli_cmd[@]}"
    if ! $cli_only; then
        run_build "${desktop_cmd[@]}"
    fi
fi

binary_sources=("$(resolve_cargo_artifact "cad-cli$exe_suffix" "target/$profile/cad-cli$exe_suffix")")
if ! $cli_only; then
    binary_sources+=("$(resolve_cargo_artifact "ai-native-cad-desktop$exe_suffix" "apps/desktop/src-tauri/target/$profile/ai-native-cad-desktop$exe_suffix")")
fi

for source in "${binary_sources[@]}"; do
    [[ -f "$source" ]] || fail "Missing binary: $source. Build the selected profile before using --skip-build."
done

if $with_occt; then
    profile_title=Release
    if [[ "$profile" == debug ]]; then
        profile_title=Debug
    fi
    raw_runtime_dirs=()
    if [[ -n "${OCCT_RUNTIME_BIN_DIR:-}" ]]; then
        raw_runtime_dirs+=("$(resolve_path_from_repo "$OCCT_RUNTIME_BIN_DIR")")
    fi
    if [[ -n "${OCCT_ROOT:-}" ]]; then
        occt_root_resolved=$(resolve_path_from_repo "$OCCT_ROOT")
        if [[ "$platform" == windows ]]; then
            raw_runtime_dirs+=("$occt_root_resolved/Library/bin" "$occt_root_resolved/bin" "$occt_root_resolved")
        else
            raw_runtime_dirs+=("$occt_root_resolved/lib" "$occt_root_resolved/bin" "$occt_root_resolved")
        fi
    fi
    if ((${#raw_runtime_dirs[@]} == 0)); then
        raw_runtime_dirs=("$runtime_dir")
        if [[ "$platform" == windows ]]; then
            raw_runtime_dirs+=("cpp/occt-prebuilt")
        fi
    fi
    runtime_dirs=()
    for dir in "${raw_runtime_dirs[@]}"; do
        dup_dir=false
        for seen_dir in ${runtime_dirs[@]+"${runtime_dirs[@]}"}; do
            if [[ "$seen_dir" == "$dir" ]]; then
                dup_dir=true
                break
            fi
        done
        if ! $dup_dir; then
            runtime_dirs+=("$dir")
        fi
    done

    normalized_bridge_env=
    if [[ -n "${OCCT_BRIDGE_LIB_DIR:-}" ]]; then
        normalized_bridge_env=$(resolve_path_from_repo "$OCCT_BRIDGE_LIB_DIR")
    fi
    bridge_dirs=("$normalized_bridge_env" "build/occt-bridge/$profile" "build/occt-bridge/$profile_title"
        "build/occt-bridge/Release" "build/occt-bridge/RelWithDebInfo" "build/occt-bridge/MinSizeRel"
        "build/occt-bridge/Debug" "build/occt-bridge" "target/$profile"
        "apps/desktop/src-tauri/target/$profile" "cpp/occt-bridge/build/$profile"
        "cpp/occt-bridge/build/Release" "cpp/occt-bridge/build/RelWithDebInfo"
        "cpp/occt-bridge/build/MinSizeRel" "cpp/occt-bridge/build/Debug"
        "cpp/occt-bridge/build" "${runtime_dirs[@]}")
    bridge_file=
    for directory in "${bridge_dirs[@]}"; do
        if [[ -n "$directory" && -f "$directory/$bridge_name" ]]; then
            bridge_file="$directory/$bridge_name"
            break
        fi
    done
    staged_libs=()
    closure_used=false
    if [[ -n "$bridge_file" && "$platform" != windows && -f "$repo_root/scripts/sync-occt-runtime.py" ]]; then
        sync_py=
        for cand_py in python3 python; do
            if command -v "$cand_py" >/dev/null 2>&1; then
                sync_py="$cand_py"
                break
            fi
        done
        if [[ -n "$sync_py" ]]; then
            sync_args=(--target-os "$platform" --bridge-dir "${bridge_file%/*}" --print-paths)
            for dir in "${runtime_dirs[@]}"; do
                [[ -d "$dir" ]] && sync_args+=(--occt-dir "$dir")
            done
            if closure_output=$("$sync_py" -X utf8 "$repo_root/scripts/sync-occt-runtime.py" "${sync_args[@]}" 2>/dev/null); then
                closure_paths=()
                while IFS= read -r lib_line; do
                    [[ -n "$lib_line" && -f "$lib_line" ]] || continue
                    closure_paths+=("$lib_line")
                done <<< "$closure_output"
                if ((${#closure_paths[@]} > 1)); then
                    for lib_path in "${closure_paths[@]}"; do
                        lib_name="${lib_path##*/}"
                        binary_sources+=("$lib_path")
                        if [[ "$lib_name" != "$bridge_name" ]]; then
                            staged_libs+=("$lib_name")
                        fi
                    done
                    closure_used=true
                fi
            fi
        fi
    fi
    if ! $closure_used; then
        if [[ -n "$bridge_file" ]]; then
            binary_sources+=("$bridge_file")
        fi
        shopt -s nullglob
        for dir in "${runtime_dirs[@]}"; do
            [[ -d "$dir" ]] || continue
            for library in "$dir"/$library_glob; do
                lib_name="${library##*/}"
                if [[ -f "$library" && "$lib_name" != "$bridge_name" ]]; then
                    already_staged=false
                    for seen in ${staged_libs[@]+"${staged_libs[@]}"}; do
                        if [[ "$seen" == "$lib_name" ]]; then
                            already_staged=true
                            break
                        fi
                    done
                    if ! $already_staged; then
                        staged_libs+=("$lib_name")
                        binary_sources+=("$library")
                    fi
                fi
            done
        done
        shopt -u nullglob
    fi
    bridge_found=false
    for source in "${binary_sources[@]}"; do
        if [[ "${source##*/}" == "$bridge_name" ]]; then
            bridge_found=true
            break
        fi
    done
    $bridge_found || fail "OCCT bridge library $bridge_name was not found. Build cpp/occt-bridge or set OCCT_BRIDGE_LIB_DIR."
    ((${#staged_libs[@]} > 0)) || fail "No OCCT runtime libraries found under ${runtime_dirs[*]}."
fi

mkdir -p -- "$out_dir"
work_dir=$(mktemp -d "$out_dir/.package-XXXXXXXX")
trap 'rm -rf -- "$work_dir"' EXIT
stage_dir="$work_dir/$bundle_name"
mkdir -- "$stage_dir"
binary_names=()
for source in "${binary_sources[@]}"; do
    cp -pL -- "$source" "$stage_dir/"
    binary_names+=("${source##*/}")
done

stage_cad_agent() {
    local src_cli="$repo_root/services/cad-agent/src/cad_agent/cli.py"
    [[ -f "$src_cli" ]] || fail "cad_agent.cli source not found at $src_cli"
    mkdir -p -- "$stage_dir/services/cad-agent/src"
    tar -C "$repo_root/services/cad-agent/src" --exclude='__pycache__' --exclude='*.pyc' --exclude='*.pyo' --exclude='.pytest_cache' -cf - cad_agent \
        | tar -C "$stage_dir/services/cad-agent/src" -xf -
    if [[ -f "$repo_root/services/cad-agent/pyproject.toml" ]]; then
        cp -p -- "$repo_root/services/cad-agent/pyproject.toml" "$stage_dir/services/cad-agent/"
    fi
    [[ -f "$stage_dir/services/cad-agent/src/cad_agent/cli.py" ]] || fail "Failed to stage cad_agent.cli into the portable bundle."
}
stage_cad_agent

stage_python_sdk() {
    local src_sdk="$repo_root/packages/python-sdk/src/aicad"
    [[ -f "$src_sdk/__init__.py" ]] || fail "aicad SDK package not found at $src_sdk/__init__.py"
    mkdir -p -- "$stage_dir/packages/python-sdk/src"
    tar -C "$repo_root/packages/python-sdk/src" --exclude='__pycache__' --exclude='*.pyc' --exclude='*.pyo' --exclude='.pytest_cache' -cf - aicad \
        | tar -C "$stage_dir/packages/python-sdk/src" -xf -
    if [[ -f "$repo_root/packages/python-sdk/pyproject.toml" ]]; then
        cp -p -- "$repo_root/packages/python-sdk/pyproject.toml" "$stage_dir/packages/python-sdk/"
    fi
    [[ -f "$stage_dir/packages/python-sdk/src/aicad/__init__.py" ]] || fail "Failed to stage aicad SDK into the portable bundle."
}
stage_python_sdk

stage_materials_catalog() {
    local src_materials="$repo_root/schemas/materials.json"
    [[ -f "$src_materials" ]] || fail "Materials catalog not found at $src_materials"
    mkdir -p -- "$stage_dir/schemas"
    cp -p -- "$src_materials" "$stage_dir/schemas/materials.json"
}
stage_materials_catalog

stage_locales_catalog() {
    local src_locales="$repo_root/locales"
    local src_manifest="$src_locales/manifest.json"
    [[ -f "$src_manifest" ]] || fail "Locales manifest not found at $src_manifest"
    mkdir -p -- "$stage_dir/locales"
    cp -p -- "$src_manifest" "$stage_dir/locales/manifest.json"
    if [[ -f "$src_locales/terminology.json" ]]; then
        cp -p -- "$src_locales/terminology.json" "$stage_dir/locales/terminology.json"
    fi
    local locale_dir json_file locale_name
    shopt -s nullglob
    for locale_dir in "$src_locales"/*/; do
        locale_name="${locale_dir%/}"
        locale_name="${locale_name##*/}"
        for json_file in "$locale_dir"*.json; do
            [[ -f "$json_file" ]] || continue
            mkdir -p -- "$stage_dir/locales/$locale_name"
            cp -p -- "$json_file" "$stage_dir/locales/$locale_name/"
        done
    done
    shopt -u nullglob
}
stage_locales_catalog

stage_docs() {
    local src_docs=
    if [[ -d "$repo_root/docs/public" ]]; then
        src_docs="$repo_root/docs/public"
    elif [[ -d "$repo_root/docs" ]]; then
        src_docs="$repo_root/docs"
    else
        return 0
    fi
    mkdir -p -- "$stage_dir/docs"
    tar -C "$src_docs" --exclude='internal' --exclude='qa' --exclude='__pycache__' --exclude='.DS_Store' --exclude='*.pyc' --exclude='*.pyo' -cf - . \
        | tar -C "$stage_dir/docs" -xf -
}
stage_docs

stage_skills() {
    local src_skills="$repo_root/skills/aicad-engineering"
    [[ -d "$src_skills" ]] || return 0
    mkdir -p -- "$stage_dir/skills/aicad-engineering"
    tar -C "$src_skills" --exclude='__pycache__' --exclude='.DS_Store' --exclude='*.pyc' --exclude='*.pyo' -cf - . \
        | tar -C "$stage_dir/skills/aicad-engineering" -xf -
}
stage_skills

stage_legal_docs() {
    if [[ -f "$repo_root/LICENSE" ]]; then
        cp -p -- "$repo_root/LICENSE" "$stage_dir/LICENSE"
    fi
    if [[ -f "$repo_root/CHANGELOG.md" ]]; then
        cp -p -- "$repo_root/CHANGELOG.md" "$stage_dir/CHANGELOG.md"
    fi
    if [[ -f "$repo_root/THIRD_PARTY_NOTICES.md" ]]; then
        cp -p -- "$repo_root/THIRD_PARTY_NOTICES.md" "$stage_dir/THIRD_PARTY_NOTICES.md"
    fi
}
stage_legal_docs

stage_starter_examples() {
    local rel src dst
    for rel in \
        examples/aicad-projects/01_mounting_plate.aicad \
        examples/aicad-projects/02_flanged_collar.aicad \
        examples/aicad-projects/README.md \
        examples/mvp-tier1-plates/01_mounting_plate.kcl \
        examples/mvp-tier1-plates/02_circular_flange.kcl; do
        src="$repo_root/$rel"
        dst="$stage_dir/$rel"
        if [[ -d "$src" ]]; then
            mkdir -p -- "$dst"
            tar -C "$src" --exclude='__pycache__' --exclude='.DS_Store' --exclude='*.pyc' --exclude='*.pyo' -cf - . \
                | tar -C "$dst" -xf -
        elif [[ -f "$src" ]]; then
            mkdir -p -- "${dst%/*}"
            cp -p -- "$src" "$dst"
        fi
    done
}
stage_starter_examples

stage_python_runtime() {
    [[ -n "$resolved_python_dir" ]] || return 0
    mkdir -p -- "$stage_dir/python"
    tar -C "$resolved_python_dir" --exclude='__pycache__' --exclude='.DS_Store' --exclude='*.pyc' --exclude='*.pyo' --exclude='.pytest_cache' -cf - . \
        | tar -C "$stage_dir/python" -xf -
    has_python_exe "$stage_dir/python" || fail "Failed to stage standalone Python runtime into $stage_dir/python"
}
stage_python_runtime

if [[ -n "$resolved_pdf_fonts_dir" ]]; then
    font_python=
    for candidate in "${CAD_AGENT_PYTHON:-}" python3 python py; do
        if [[ -n "$candidate" ]] && command -v "$candidate" >/dev/null 2>&1 \
            && "$candidate" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)' >/dev/null 2>&1; then
            font_python=$candidate
            break
        fi
    done
    [[ -n "$font_python" ]] || fail "Python 3.11+ is required to stage PDF fonts."
    "$font_python" -I -X utf8 scripts/fetch-pdf-fonts.py --out-dir "$resolved_pdf_fonts_dir" --stage-to "$stage_dir/fonts" \
        || fail "Failed to stage the PDF font pack."
fi

has_pdf_deps() {
    local site_dir=$1
    [[ -d "$site_dir/fitz" || -f "$site_dir/fitz.py" ]] && [[ -d "$site_dir/PIL" ]]
}

find_host_pip_python() {
    local cand
    for cand in python3 python; do
        if command -v "$cand" >/dev/null 2>&1 && "$cand" -m pip --version >/dev/null 2>&1; then
            printf '%s\n' "$cand"
            return 0
        fi
    done
    fail "No Python interpreter with pip available to stage [pdf] dependencies."
}

stage_python_deps() {
    local resolved_deps_dir=
    if [[ -n "$python_deps_dir" ]]; then
        resolved_deps_dir=$(resolve_path_from_repo "$python_deps_dir")
    elif [[ -n "${CAD_PYTHON_DEPS_DIR:-}" ]]; then
        resolved_deps_dir=$(resolve_path_from_repo "$CAD_PYTHON_DEPS_DIR")
    fi

    local resolved_wheelhouse=
    if [[ -n "$python_wheelhouse" ]]; then
        resolved_wheelhouse=$(resolve_path_from_repo "$python_wheelhouse")
    elif [[ -n "${CAD_PYTHON_WHEELHOUSE:-}" ]]; then
        resolved_wheelhouse=$(resolve_path_from_repo "$CAD_PYTHON_WHEELHOUSE")
    elif [[ -d "$repo_root/runtime/python-wheelhouse" ]]; then
        shopt -s nullglob
        local wh_files=("$repo_root/runtime/python-wheelhouse"/*.whl)
        shopt -u nullglob
        if ((${#wh_files[@]} > 0)); then
            resolved_wheelhouse="$repo_root/runtime/python-wheelhouse"
        fi
    fi

    local py_ver=3.12
    local is_runnable=false
    local target_site=
    if [[ -n "$resolved_python_dir" ]]; then
        local bundled_py=
        if [[ "$platform" == windows ]]; then
            bundled_py="$stage_dir/python/python.exe"
        elif [[ -f "$stage_dir/python/bin/python3" ]]; then
            bundled_py="$stage_dir/python/bin/python3"
        else
            bundled_py="$stage_dir/python/bin/python"
        fi
        if [[ -f "$bundled_py" ]]; then
            local py_size=0
            py_size=$(wc -c < "$bundled_py" | tr -d '[:space:]')
            if ((py_size >= 4096)); then
                local detected_ver=
                if detected_ver=$("$bundled_py" -c "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')" 2>/dev/null); then
                    detected_ver=$(printf '%s' "$detected_ver" | tr -d '\r[:space:]')
                    if [[ "$detected_ver" =~ ^[0-9]+\.[0-9]+$ ]]; then
                        py_ver=$detected_ver
                        is_runnable=true
                    fi
                fi
            fi
        fi
        if ! $is_runnable && [[ -d "$stage_dir/python/lib" ]]; then
            shopt -s nullglob
            local py_lib_dirs=("$stage_dir/python/lib"/python3.*)
            shopt -u nullglob
            if ((${#py_lib_dirs[@]} > 0)); then
                local base_py_dir="${py_lib_dirs[0]##*/}"
                py_ver="${base_py_dir#python}"
            fi
        fi
        if [[ "$platform" == windows ]]; then
            target_site="$stage_dir/python/Lib/site-packages"
            mkdir -p -- "$target_site"
            printf '../../../services/cad-agent/src\n../../../packages/python-sdk/src\n' > "$target_site/aicad_bundle.pth"
        else
            target_site="$stage_dir/python/lib/python$py_ver/site-packages"
            mkdir -p -- "$target_site"
            printf '../../../../services/cad-agent/src\n../../../../packages/python-sdk/src\n' > "$target_site/aicad_bundle.pth"
        fi
    else
        if $skip_python_deps || { [[ -z "$resolved_deps_dir" && -z "$resolved_wheelhouse" ]] && ! $require_python_deps; }; then
            return 0
        fi
        target_site="$stage_dir/python-deps"
    fi

    $skip_python_deps && return 0

    if [[ -n "$resolved_deps_dir" ]]; then
        [[ -d "$resolved_deps_dir" ]] || fail "Python deps directory not found: $resolved_deps_dir"
        mkdir -p -- "$target_site"
        tar -C "$resolved_deps_dir" --exclude='__pycache__' --exclude='.DS_Store' --exclude='*.pyc' --exclude='*.pyo' --exclude='.pytest_cache' -cf - . \
            | tar -C "$target_site" -xf -
        has_pdf_deps "$target_site" || fail "Staged Python deps from $resolved_deps_dir are missing 'fitz' or 'PIL' in $target_site"
        return 0
    fi

    if has_pdf_deps "$target_site"; then
        return 0
    fi

    if [[ -n "$resolved_python_dir" ]] && ! $is_runnable && [[ -z "$resolved_wheelhouse" ]] && ! $require_python_deps; then
        return 0
    fi

    local requirements="$work_dir/pdf-requirements.txt"
    local req_python=
    local candidate
    for candidate in "${CAD_AGENT_PYTHON:-}" python3 python py; do
        if [[ -n "$candidate" ]] && command -v "$candidate" >/dev/null 2>&1 \
            && "$candidate" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)' >/dev/null 2>&1; then
            req_python=$candidate
            break
        fi
    done
    [[ -n "$req_python" ]] || fail "Python 3.11+ is required to read the [pdf] packaging requirements."
    "$req_python" -X utf8 scripts/stage-tauri-bundle.py --print-pdf-requirements > "$requirements" \
        || fail "Failed to read the [pdf] packaging requirements from stage-tauri-bundle.py."
    [[ -s "$requirements" ]] || fail "No [pdf] packaging requirements returned by stage-tauri-bundle.py."

    local pip_py
    pip_py=$(find_host_pip_python)

    local pip_plat=manylinux_2_28_x86_64
    if [[ "$platform" == windows ]]; then
        pip_plat=win_amd64
    elif [[ "$platform" == macos ]]; then
        pip_plat=$([[ "$arch" == arm64 ]] && echo macosx_14_0_arm64 || echo macosx_11_0_x86_64)
    elif [[ "$arch" == arm64 ]]; then
        pip_plat=manylinux_2_28_aarch64
    fi
    local abi_tag="cp${py_ver//./}"
    mkdir -p -- "$target_site"
    local pip_args=(
        -m pip install
        --disable-pip-version-check
        --only-binary :all:
        --python-version "$py_ver"
        --platform "$pip_plat"
        --implementation cp
        --abi "$abi_tag"
        --upgrade
        --target "$target_site"
    )
    if [[ -n "$resolved_wheelhouse" ]]; then
        [[ -d "$resolved_wheelhouse" ]] || fail "Python wheelhouse directory not found: $resolved_wheelhouse"
        pip_args+=(--no-index --find-links "$resolved_wheelhouse")
    fi
    pip_args+=(--requirement "$requirements")
    "$pip_py" "${pip_args[@]}"
    has_pdf_deps "$target_site" || fail "Python [pdf] dependency installation completed but 'fitz' or 'PIL' is missing in $target_site"
}
stage_python_deps

{
    printf 'AI-Native CAD %s portable bundle\n\n' "$version"
    if ! $cli_only; then
        printf 'Run ./ai-native-cad-desktop%s to start the desktop workbench.\n' "$exe_suffix"
    fi
    printf 'Run ./cad-cli%s --help to list CLI commands.\n' "$exe_suffix"
    printf 'Run ./cad-cli%s daemon to start the CLI daemon.\n' "$exe_suffix"
    if $with_occt; then
        case "$platform" in
            linux) printf 'Set LD_LIBRARY_PATH to the bundle directory when using the bundled OCCT libraries.\n' ;;
            macos) printf 'Set DYLD_LIBRARY_PATH to the bundle directory when using the bundled OCCT libraries.\n' ;;
        esac
    fi
    printf 'This bundle includes services/cad-agent for the desktop AI assistant. The workbench locates it next to the executable.\n'
    printf 'Documentation is included under docs/ (see docs/zh/getting-started.md and docs/zh/workbench-guide.md).\n'
    printf 'External AI (MCP) guide and skill templates are under docs/zh/agent-and-mcp-guide.md and skills/aicad-engineering/SKILL.md.\n'
    printf 'Starter examples are under examples/ (if bundled), alongside LICENSE, THIRD_PARTY_NOTICES.md, and CHANGELOG.md.\n'
    if [[ -n "$resolved_python_dir" ]]; then
        if [[ "$platform" == windows ]]; then
            printf 'A standalone Python 3.12 runtime is bundled under python/ (python/python.exe).\n'
        else
            printf 'A standalone Python 3.12 runtime is bundled under python/ (python/bin/python3).\n'
        fi
    fi
    printf 'Localization catalogs are bundled under locales/.\n'
    if [[ -n "$resolved_pdf_fonts_dir" ]]; then
        printf 'Static PDF fonts and OFL-1.1 license notices are bundled under fonts/.\n'
    fi
    printf 'Use SHA256SUMS.txt to verify the packaged binaries.\n'
} > "$stage_dir/README-PORTABLE.txt"

node --input-type=module -e '
    import { createHash } from "node:crypto";
    import { createReadStream, existsSync } from "node:fs";
    import { readdir, stat, writeFile } from "node:fs/promises";
    import { join } from "node:path";
    const [directory, version, profile, bundledPdfFontsRaw, bundledLocalesRaw, ...names] = process.argv.slice(1);
    const sha256File = async (path) => {
        const hash = createHash("sha256");
        for await (const chunk of createReadStream(path)) hash.update(chunk);
        return hash.digest("hex");
    };
    const collectRelFiles = async (rootRel) => {
        const base = join(directory, rootRel);
        if (!existsSync(base)) return [];
        const found = [];
        const walk = async (dir, prefix) => {
            const entries = await readdir(dir, { withFileTypes: true });
            entries.sort((a, b) => a.name.localeCompare(b.name));
            for (const entry of entries) {
                const rel = `${prefix}/${entry.name}`;
                const full = join(dir, entry.name);
                if (entry.isDirectory()) {
                    await walk(full, rel);
                } else if (entry.isFile()) {
                    found.push(rel);
                }
            }
        };
        await walk(base, rootRel);
        return found;
    };
    const binaries = [];
    for (const name of names) {
        const path = join(directory, name);
        const { size: sizeBytes } = await stat(path);
        binaries.push({name, sizeBytes, sha256: await sha256File(path)});
    }
    const extraChecksumLines = [];
    for (const subdir of ["fonts", "locales"]) {
        for (const rel of await collectRelFiles(subdir)) {
            extraChecksumLines.push(`${await sha256File(join(directory, rel))}  ${rel}\n`);
        }
    }
    const manifest = {
        version,
        profile,
        timestamp: new Date().toISOString(),
        bundledPdfFonts: bundledPdfFontsRaw === "true",
        bundledLocales: bundledLocalesRaw === "true",
        binaries,
    };
    const checksums = binaries.map(({sha256, name}) => `${sha256}  ${name}\n`).join("") + extraChecksumLines.join("");
    await writeFile(join(directory, "BUILD-MANIFEST.json"), JSON.stringify(manifest, null, 2) + "\n");
    await writeFile(join(directory, "SHA256SUMS.txt"), checksums);
' -- "$stage_dir" "$version" "$profile" "$([[ -n "$resolved_pdf_fonts_dir" ]] && echo true || echo false)" "true" "${binary_names[@]}"

if [[ -n "$archive_path" ]]; then
    [[ ! -d "$archive_path" && ! -L "$archive_path" ]] || fail "Cannot replace archive at $archive_path"
    tar -czf "$work_dir/$bundle_name.tar.gz" -C "$work_dir" "$bundle_name"
fi

previous_bundle="$work_dir/previous-bundle"
if [[ -e "$bundle_path" || -L "$bundle_path" ]]; then
    [[ -d "$bundle_path" && ! -L "$bundle_path" ]] || fail "Cannot replace bundle at $bundle_path"
    mv -- "$bundle_path" "$previous_bundle"
fi
if ! mv -- "$stage_dir" "$bundle_path"; then
    if [[ -d "$previous_bundle" ]]; then mv -- "$previous_bundle" "$bundle_path"; fi
    fail "Cannot publish bundle at $bundle_path"
fi
if [[ -n "$archive_path" ]] && ! mv -f -- "$work_dir/$bundle_name.tar.gz" "$archive_path"; then
    mv -- "$bundle_path" "$stage_dir"
    if [[ -d "$previous_bundle" ]]; then mv -- "$previous_bundle" "$bundle_path"; fi
    fail "Cannot publish archive at $archive_path"
fi

printf 'Bundle: %s\n' "$bundle_path"
if [[ -n "$archive_path" ]]; then
    printf 'Archive: %s\n' "$archive_path"
fi
