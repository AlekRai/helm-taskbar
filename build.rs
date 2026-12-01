fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
    // The commit being built, so the Update button can tell whether the checkout has moved on.
    let commit = std::process::Command::new("git").args(["rev-parse", "HEAD"]).output().ok();
    let commit = commit.filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    println!("cargo:rustc-env=HELM_COMMIT={}", commit.unwrap_or_default());
    println!("cargo:rerun-if-changed=.git/logs/HEAD");
    println!("cargo:rerun-if-changed=ui/icon.ico");
    // The exe's icon (Explorer, the Run list, Task Manager).
    let mut res = winresource::WindowsResource::new();
    res.set_icon("ui/icon.ico").set("ProductName", "Helm").set("FileDescription", "Helm");
    if let Err(e) = res.compile() {
        println!("cargo:warning=could not embed the exe icon: {e}");
    }
}
