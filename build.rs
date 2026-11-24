fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo::rerun-if-changed=linker.ld");
    println!("cargo::rustc-link-arg=-T{dir}/linker.ld");
    println!("cargo::rustc-link-arg=--orphan-handling=error");
}
