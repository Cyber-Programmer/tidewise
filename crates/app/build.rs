use std::path::PathBuf;

fn main() {
    slint_build::compile("ui/main.slint").expect("Slint UI should compile");

    // The same UI once more, with the debug info that lets tests find elements (tests/layout_window.rs). The app
    // never includes this file, so the shipped binary carries none of it. Release builds make it too: the package's
    // check() runs `cargo test --release`.
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo"));
    slint_build::compile_with_output_path(
        manifest.join("ui/main.slint"),
        out.join("main_with_debug.rs"),
        slint_build::CompilerConfiguration::new().with_debug_info(true),
    )
    .expect("Slint UI should compile with debug info");
}
