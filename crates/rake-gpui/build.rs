//! Detects whether `gpui-pre` is Rake's patched copy, which `motion` requires.

use std::env;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(rake_motion_unpatched)");
    println!("cargo::rerun-if-env-changed=DEP_GPUI_PRE_PRESENTATION_VERSION");

    let motion = env::var_os("CARGO_FEATURE_MOTION").is_some()
        && env::var_os("CARGO_FEATURE_GPUI_FAST").is_none();

    // Only Rake's patched gpui-pre declares `links = "gpui_pre_presentation"`.
    if motion && env::var_os("DEP_GPUI_PRE_PRESENTATION_VERSION").is_none() {
        println!("cargo::rustc-cfg=rake_motion_unpatched");
    }
}
