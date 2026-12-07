fn main() {
    println!("cargo:rerun-if-env-changed=CODEX_PROXY_GIT_COMMIT");
    let commit = std::env::var("CODEX_PROXY_GIT_COMMIT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "dev".to_owned());
    println!("cargo:rustc-env=CODEX_PROXY_GIT_COMMIT={commit}");
}
