//! Builds the scheduler for the kernel, and its rules (policy.h) once more for the agent and the tests.

use std::{env, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo gives OUT_DIR"));
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "-D__TARGET_ARCH_arm64",
        _ => "-D__TARGET_ARCH_x86",
    };
    libbpf_cargo::SkeletonBuilder::new()
        .source("src/bpf/majorframe.bpf.c")
        .clang_args(["-mcpu=v3", arch, "-Wall", "-Wno-unused-function"])
        .build_and_generate(out.join("majorframe.skel.rs"))
        .expect("the scheduler builds with clang");
    cc::Build::new().file("src/bpf/shim.c").compile("majorframe_policy");
    println!("cargo:rerun-if-changed=src/bpf");
}
