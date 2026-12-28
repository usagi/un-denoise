#![windows_subsystem = "windows"]

#[cfg(all(windows, target_arch = "x86_64"))]
mod clip;
#[cfg(all(windows, target_arch = "x86_64"))]
mod fit;
#[cfg(all(windows, target_arch = "x86_64"))]
mod link;
#[cfg(all(windows, target_arch = "x86_64"))]
mod parts;
#[cfg(all(windows, target_arch = "x86_64"))]
mod shelf;
#[cfg(all(windows, target_arch = "x86_64"))]
mod signin;
#[cfg(all(windows, target_arch = "x86_64"))]
mod star;
#[cfg(all(windows, target_arch = "x86_64"))]
mod trail;
#[cfg(all(windows, target_arch = "x86_64"))]
mod tray;
#[cfg(all(windows, target_arch = "x86_64"))]
mod view;
#[cfg(all(windows, target_arch = "x86_64"))]
mod widen;
#[cfg(all(windows, target_arch = "x86_64"))]
mod words;

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    if let Err(e) = view::run() {
        tray::alert(&e.to_string());
        std::process::exit(1)
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("Windows x64 required");
    std::process::exit(1)
}
