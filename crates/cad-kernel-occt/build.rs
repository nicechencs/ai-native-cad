#[cfg(feature = "occt-ffi")]
mod build_runtime_stage;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_runtime_stage.rs");
    println!("cargo:rerun-if-env-changed=OCCT_BRIDGE_LIB_DIR");
    println!("cargo:rerun-if-env-changed=OCCT_RUNTIME_BIN_DIR");
    println!("cargo:rerun-if-env-changed=OCCT_ROOT");
    println!("cargo:rerun-if-env-changed=AICAD_STAGE_OCCT_RUNTIME");
    println!("cargo:rerun-if-env-changed=AICAD_AUTO_BUILD_OCCT_BRIDGE");
    #[cfg(feature = "occt-ffi")]
    build_runtime_stage::run();
}
