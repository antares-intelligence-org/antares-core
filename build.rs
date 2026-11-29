//! Records the git commit in the binary so /health can report exactly what is running.
//! Builds from a source copy without .git can set ANTARES_GIT_COMMIT explicitly.
fn main() {
    println!("cargo:rerun-if-env-changed=ANTARES_GIT_COMMIT");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs");
    let from_env = std::env::var("ANTARES_GIT_COMMIT").ok().filter(|s| !s.trim().is_empty());
    let commit = from_env
        .or_else(|| {
            std::process::Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
        })
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=ANTARES_GIT_COMMIT={commit}");
}
