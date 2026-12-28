// Links the prebuilt libwebrtc shim archive (librove_lwrtc.a: libwebrtc M154 plus
// shim/rove_lwrtc.cc, one complete static library) and the OpenSSL 3.5 static libs
// it was compiled against. The archive is not in the repository (about 60 MB); make it
// with ./build-libwebrtc.sh and point ROVE_LIBWEBRTC_DIR at the directory holding it.
use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=ROVE_LIBWEBRTC_DIR");
    println!("cargo:rerun-if-env-changed=RBX_OPENSSL_DIR");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let dir = match env::var("ROVE_LIBWEBRTC_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => panic!(
            "rove-libwebrtc-sys: set ROVE_LIBWEBRTC_DIR to the directory holding librove_lwrtc.a \
             (build it with libwebrtc-sys/build-libwebrtc.sh), or build without the voice-listen feature"
        ),
    };
    let lib = dir.join(if is_msvc { "rove_lwrtc.lib" } else { "librove_lwrtc.a" });
    if !lib.exists() {
        panic!("rove-libwebrtc-sys: {} not found", lib.display());
    }
    println!("cargo:rerun-if-changed={}", lib.display());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=rove_lwrtc");

    // libwebrtc was built with rtc_build_ssl=false against these (the real client links
    // OpenSSL 3.5.0 too), so the binary carries one OpenSSL, shared with rbx-transport.
    let ossl = PathBuf::from(env::var("RBX_OPENSSL_DIR").expect("RBX_OPENSSL_DIR (OpenSSL 3.5 static install)"));
    for sub in ["lib", "lib64"] {
        let d = ossl.join(sub);
        if d.exists() {
            println!("cargo:rustc-link-search=native={}", d.display());
        }
    }
    if is_msvc {
        println!("cargo:rustc-link-lib=static=libssl");
        println!("cargo:rustc-link-lib=static=libcrypto");
    } else {
        println!("cargo:rustc-link-lib=static=ssl");
        println!("cargo:rustc-link-lib=static=crypto");
    }
    match target_os.as_str() {
        "linux" => {
            // Built with use_custom_libcxx=false: the system libstdc++.
            for l in ["stdc++", "pthread", "dl", "m"] {
                println!("cargo:rustc-link-lib=dylib={l}");
            }
        }
        "android" => {
            println!("cargo:rustc-link-lib=dylib=c++_shared");
            println!("cargo:rustc-link-lib=dylib=log");
            println!("cargo:rustc-link-lib=dylib=OpenSLES");
        }
        "macos" | "ios" => {
            println!("cargo:rustc-link-lib=dylib=c++");
            for f in ["Foundation", "CoreFoundation", "CoreServices", "Security", "SystemConfiguration", "ApplicationServices"] {
                println!("cargo:rustc-link-lib=framework={f}");
            }
        }
        "windows" => {
            for l in ["ws2_32", "secur32", "winmm", "iphlpapi", "crypt32", "advapi32", "user32", "ole32", "bcrypt", "dmoguids", "wmcodecdspuuid", "amstrmid", "msdmo", "strmiids"] {
                println!("cargo:rustc-link-lib=dylib={l}");
            }
        }
        _ => {}
    }
}
