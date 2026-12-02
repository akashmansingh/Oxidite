use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let web_dist = manifest_dir.join("../../web/dist");
    let index_html = web_dist.join("index.html");

    println!("cargo:rerun-if-changed={}", web_dist.display());
    println!("cargo:rerun-if-changed={}", index_html.display());

    let profile = env::var("PROFILE").unwrap_or_default();
    if profile == "release" {
        if !index_html.is_file() {
            panic!(
                "web/dist/index.html is missing at '{}'. Run `cd web && bun run build` before `cargo build --release` so oxidited embeds the web UI.",
                index_html.display()
            );
        }
    } else if !web_dist.exists() {
        // Ensure `#[derive(Embed)]` compiles cleanly in CI unit-test/clippy jobs before `web/dist` is built.
        let _ = std::fs::create_dir_all(&web_dist);
    }
}
