//! The icon and the name that Windows shows for this program.
fn main() {
    const ICON: &str = "../../assets/un-denoise.ico";
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set("ProductName", "U.N. DeNoise")
        .set("FileDescription", "U.N. DeNoise link to avatars")
        .set("LegalCopyright", "USAGI.NETWORK contributors")
        .compile()
        .expect("the Windows SDK compiles the resources");
}
