fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    if std::env::var_os("CARGO_FEATURE_GUI").is_none() {
        return;
    }
    let output = std::process::Command::new("pkg-config")
        .args(["--libs", "vte-2.91 >= 0.60"])
        .output()
        .expect("Install pkg-config and libvte-2.91-dev");
    assert!(
        output.status.success(),
        "Install libvte-2.91-dev (VTE >= 0.60): {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for arg in String::from_utf8_lossy(&output.stdout).split_whitespace() {
        if let Some(path) = arg.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={path}");
        }
    }
    println!("cargo:rustc-link-lib=vte-2.91");
}
