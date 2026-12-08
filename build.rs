use std::env;
use std::path::PathBuf;

fn main() {
    let mut bridge = cxx_build::bridge("src/bridge.rs");
    bridge
        .file("shim/torrent_fish_shim.cpp")
        .include("shim")
        .std("c++17");

    // An optional self-contained prefix (used by the local measurement harness).
    // Emit its search paths *first* so they take precedence over any
    // system-installed libtorrent, since cc/ld search -I/-L in command order.
    if let Ok(sysroot) = env::var("LT_SYSROOT") {
        let root = PathBuf::from(&sysroot);
        for sub in ["usr/include", "usr/include/x86_64-linux-gnu"] {
            let inc = root.join(sub);
            if inc.exists() {
                bridge.include(inc);
            }
        }
        for sub in ["usr/lib/x86_64-linux-gnu", "usr/lib"] {
            let lib = root.join(sub);
            if lib.exists() {
                println!("cargo:rustc-link-search=native={}", lib.display());
            }
        }
    }

    // Standard prefixes for a normal `make install` / distro / Docker build.
    for inc in ["/usr/local/include", "/usr/include"] {
        if PathBuf::from(inc).exists() {
            bridge.include(inc);
        }
    }
    for lib in ["/usr/local/lib", "/usr/lib/x86_64-linux-gnu", "/usr/lib"] {
        if PathBuf::from(lib).exists() {
            println!("cargo:rustc-link-search=native={lib}");
        }
    }

    bridge.compile("torrent-fish-shim");

    println!("cargo:rustc-link-lib=torrent-rasterbar");
    println!("cargo:rustc-link-lib=pthread");

    // Make the binary find a libtorrent bundled next to it, so the precompiled
    // release tarballs do not require the user to install libtorrent-rasterbar.
    // Layout: <prefix>/bin/torrent-fish -> <prefix>/lib/torrent-fish/lib*.so.
    // RPATH is searched before the default paths, but if the bundled copy is
    // absent (e.g. a `cargo install` build) the system libtorrent is still used.
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/torrent-fish");

    println!("cargo:rerun-if-changed=shim/torrent_fish_shim.cpp");
    println!("cargo:rerun-if-changed=shim/torrent_fish_shim.h");
    println!("cargo:rerun-if-changed=src/bridge.rs");
    println!("cargo:rerun-if-env-changed=LT_SYSROOT");
}
