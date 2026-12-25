//! Embeds the Tuner acoustic medallion icon and version metadata directly into `tuner.exe`
//! so Windows Explorer, Desktop shortcuts, Taskbar, and Start Menu show the crisp Tuner icon.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/Tuner.ico");
    println!("cargo:rerun-if-env-changed=TUNER_NO_RESOURCES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var_os("TUNER_NO_RESOURCES").is_some()
    {
        return;
    }

    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("../../assets/Tuner.ico");
    resource.set("ProductName", "Tuner");
    resource.set("FileDescription", "Tuner — Spatial Audio & Equalizer Engine");
    resource.set("OriginalFilename", "tuner.exe");
    resource.set("InternalName", "Tuner");
    if let Err(error) = resource.compile() {
        println!("cargo:warning=Tuner icon not embedded: {error}");
    }
}
