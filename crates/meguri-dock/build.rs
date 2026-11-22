use std::{
    collections::hash_map::DefaultHasher,
    env, fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};

fn run(program: &str, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .expect("start native build tool");
    if !output.status.success() {
        panic!(
            "{program} {} failed:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
fn main() {
    let target = env::var("TARGET").unwrap();
    assert_eq!(
        target, "aarch64-apple-darwin",
        "MeguriWM currently targets Apple silicon macOS only"
    );
    let files = [
        "protocol.h",
        "clip.h",
        "process.h",
        "remote_thread.h",
        "bootstrap.h",
        "bootstrap.S",
        "injector.m",
        "payload.m",
        "bridge.m",
        "test_host.m",
    ];
    let mut hash = DefaultHasher::new();
    fs::read("build.rs").unwrap().hash(&mut hash);
    env::var("CARGO_PKG_VERSION").unwrap().hash(&mut hash);
    for file in files {
        println!("cargo:rerun-if-changed=native/{file}");
        fs::read(Path::new("native").join(file))
            .unwrap()
            .hash(&mut hash);
    }
    let build_id = format!("{:016x}", hash.finish());
    println!("cargo:rustc-env=MEGURI_BUILD_ID={build_id}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let out_s = |name: &str| out.join(name).to_string_lossy().into_owned();
    let define = format!("-DMG_BUILD_ID=\"{build_id}\"");
    let common = [
        "clang",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-mmacosx-version-min=26.0",
        "-Inative",
    ];
    let compile = |extra: &[&str]| {
        let mut args = common.to_vec();
        args.extend_from_slice(extra);
        run("xcrun", &args);
    };
    compile(&[
        "-arch",
        "arm64e",
        "-fobjc-arc",
        "native/injector.m",
        "native/bootstrap.S",
        "-framework",
        "Foundation",
        "-o",
        &out_s("meguri-dock-injector"),
    ]);
    compile(&[
        "-arch",
        "arm64e",
        "-fobjc-arc",
        "-dynamiclib",
        "native/payload.m",
        &define,
        "-framework",
        "Foundation",
        "-o",
        &out_s("libmeguri-dock.dylib"),
    ]);
    compile(&[
        "-arch",
        "arm64",
        "-fobjc-arc",
        "-c",
        "native/bridge.m",
        "-o",
        &out_s("bridge.o"),
    ]);
    run(
        "xcrun",
        &[
            "ar",
            "crs",
            &out_s("libmeguri_native.a"),
            &out_s("bridge.o"),
        ],
    );
    compile(&[
        "-arch",
        "arm64e",
        "-fobjc-arc",
        "native/test_host.m",
        "-framework",
        "Foundation",
        "-o",
        &out_s("meguri-test-host"),
    ]);
    for file in [
        "meguri-dock-injector",
        "libmeguri-dock.dylib",
        "meguri-test-host",
    ] {
        run(
            "/usr/bin/codesign",
            &["--force", "--sign", "-", "--timestamp=none", &out_s(file)],
        );
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    // The tests create a SkyLight window of their own; SkyLight is a private framework.
    println!("cargo:rustc-link-search=framework=/System/Library/PrivateFrameworks");
    println!("cargo:rustc-link-lib=static=meguri_native");
    println!("cargo:rustc-link-lib=framework=AppKit");
}
