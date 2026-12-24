#[path = "src/layout.rs"]
#[allow(dead_code)]
mod layout;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo::rerun-if-changed=linker.ld");
    println!("cargo::rustc-link-arg=-T{dir}/linker.ld");
    println!(
        "cargo::rustc-link-arg=--defsym=HIGH_BASE={:#x}",
        layout::HIGH_BASE
    );
    println!("cargo::rerun-if-changed=src/layout.rs");
    println!("cargo::rustc-link-arg=--orphan-handling=error");
}
