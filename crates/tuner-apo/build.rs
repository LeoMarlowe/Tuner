fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let def_path = std::path::Path::new(&manifest).join("tuner_apo.def");
    println!("cargo:rerun-if-changed={}", def_path.display());
    // Apply the .def exports only to cdylib outputs so unit/integration tests link cleanly.
    println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def_path.display());
}
