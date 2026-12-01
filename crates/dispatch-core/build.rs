//! Records the target this binary is built for, so `update` downloads the
//! release archive with the same name (`dispatch-core-<tag>-<target>`).

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=DISPATCH_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
