fn main() {
    println!(
        "cargo:rustc-env=CORE_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
    tauri_build::build()
}
