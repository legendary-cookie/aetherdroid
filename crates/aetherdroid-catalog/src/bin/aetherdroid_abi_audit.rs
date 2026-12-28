//! CLI utility for running AetherDroid's pure-Rust APK/ELF ABI compatibility test suite.

use aetherdroid_catalog::inspect_apk_file;
use std::env;
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: aetherdroid-abi-audit [--json] <apk_path> [apk_path ...]");
        std::process::exit(2);
    }
    let json_mode = args.iter().any(|a| a == "--json");
    let paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| *a != "--json")
        .map(PathBuf::from)
        .collect();

    let mut reports = Vec::new();
    for p in paths {
        let t0 = Instant::now();
        match inspect_apk_file(&p) {
            Ok(rep) => {
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                if !json_mode {
                    println!(
                        "{} | {} KB | abis=[{}] | engines={:?} | tier={:?} | rec={} | {:.2} ms",
                        rep.file_name,
                        rep.size_bytes / 1024,
                        if rep.declared_abis.is_empty() {
                            "pure-dalvik".to_string()
                        } else {
                            rep.declared_abis.join(",")
                        },
                        rep.engines,
                        rep.compatibility_tier,
                        rep.recommended_manifest_id,
                        elapsed_ms
                    );
                }
                reports.push(rep);
            }
            Err(e) => {
                eprintln!("ERROR auditing {}: {e}", p.display());
                std::process::exit(1);
            }
        }
    }

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&reports).unwrap_or_else(|_| "[]".into())
        );
    }
}
