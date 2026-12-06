//! `pdfcraft-cli models` says what the optional models are without fetching anything, and no
//! automation tool (so no script or MCP agent) can start a download.

use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_pdfcraft-cli");

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

#[test]
fn models_shows_what_would_be_fetched_and_fetches_nothing() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-models-{}", std::process::id()));
    let out = run(&["models", "--dir", &dir.to_string_lossy()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["licence"], "Apache-2.0");
    assert_eq!(v["total_bytes"], 177_594_681u64);
    let files = v["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert!(files.iter().all(|f| f["url"].as_str().unwrap().starts_with("https://huggingface.co/PaddlePaddle/")), "{v}");
    assert!(v["download_dir"].as_str().unwrap().starts_with(&*dir.to_string_lossy()), "{v}");
    assert!(!dir.exists(), "asking creates nothing");
}

/// Nothing close to `fetch` is taken for it, so a mistake never downloads.
#[test]
fn anything_but_fetch_is_refused() {
    for args in [
        &["models", "fecth"][..],
        &["models", "fetch", "now"],
        &["models", "--fetch"],
        &["models", "fetch", "--dir"],
        &["models", "--dir", "--gpu", "fetch"],
    ] {
        let out = run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains("models: "), "{args:?}: {stderr}");
        assert!(!stderr.contains("huggingface"), "{args:?} began a download: {stderr}");
    }
}

#[test]
fn no_tool_downloads_the_models() {
    let out = run(&["tools"]);
    assert!(out.status.success());
    let tools: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        assert!(!["download", "fetch", "models"].iter().any(|w| name.contains(w)), "{name}");
    }
    for tool in ["models", "models_fetch", "ocr_models_fetch"] {
        assert!(!run(&["run", tool]).status.success(), "{tool}");
    }
}
