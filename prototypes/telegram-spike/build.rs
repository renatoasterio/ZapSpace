// Builds the small VP8 bridge (src/call/vp8.c) and links libvpx statically, so
// the program does not need libvpx installed to run. libvpx comes from
// LIBVPX_PREFIX, or Homebrew's place.

fn main() {
    println!("cargo:rerun-if-changed=src/call/vp8.c");
    println!("cargo:rerun-if-env-changed=LIBVPX_PREFIX");
    let prefix = std::env::var("LIBVPX_PREFIX").unwrap_or_else(|_| "/opt/homebrew/opt/libvpx".into());
    cc::Build::new().file("src/call/vp8.c").include(format!("{prefix}/include")).warnings(true).compile("zs_vp8");
    // The linker would take libvpx.dylib from the same folder: the archive is
    // copied alone to a folder of its own.
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("vpx");
    std::fs::create_dir_all(&out).expect("folder for libvpx");
    std::fs::copy(format!("{prefix}/lib/libvpx.a"), out.join("libvpx.a")).expect("libvpx.a (brew install libvpx)");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=vpx");
    // Parts of libvpx are C++.
    println!("cargo:rustc-link-lib=c++");
}
