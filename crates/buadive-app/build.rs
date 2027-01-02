use std::path::PathBuf;

fn main() {
    // Rune's interactive debug UI exceeds the Windows linker's 1 MiB main-thread
    // stack reserve during startup. This reserves address space, not 8 MiB of RAM.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("PROFILE").as_deref() == Ok("debug")
    {
        // MSVC and MinGW linkers spell the option differently.
        let stack = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "/STACK:8388608",
            _ => "-Wl,--stack,8388608",
        };
        println!("cargo:rustc-link-arg-bin=buadive={stack}");
    }
    let source = "../../assets/logo.png";
    println!("cargo:rerun-if-changed={source}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let logo = image::open(source).unwrap().thumbnail(256, 256).into_rgba8();
    std::fs::write(out.join("logo.rgba"), logo.as_raw()).unwrap();
    #[cfg(windows)]
    windows_resources(&logo, &out);
}

#[cfg(windows)]
fn windows_resources(logo: &image::RgbaImage, out: &std::path::Path) {
    let ico = out.join("buadive.ico");
    logo.save(&ico).unwrap();
    winresource::WindowsResource::new()
        .set_icon(ico.to_str().unwrap())
        .set("ProductName", "BUA Dive")
        .set("FileDescription", "BUA Dive")
        .compile().unwrap();
}
