fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Restrict imports before main can call SetDefaultDllDirectories.
        println!("cargo:rustc-link-arg-bin=quickthorn-elevate=/DEPENDENTLOADFLAG:0x800");
    }
}
