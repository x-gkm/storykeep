//! With the `bundle` feature the built client (`dist/`) is embedded: rebuild when it changes.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_BUNDLE").is_some() {
        println!("cargo:rerun-if-changed=../../dist");
    }
}
