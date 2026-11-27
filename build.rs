// The "pdf" feature renders with poppler-glib (C); link it only when used.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_PDF").is_some() {
        println!("cargo:rustc-link-lib=poppler-glib");
    }
}
