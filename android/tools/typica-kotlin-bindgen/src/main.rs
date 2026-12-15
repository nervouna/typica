use std::env;
use std::fs;
use std::process;

use camino::Utf8PathBuf;
use uniffi_bindgen::bindings::{GenerateOptions, TargetLanguage, generate};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 && args.len() != 4 {
        eprintln!(
            "usage: {} <library_path> <kotlin_out_dir> [config_toml]",
            args.first()
                .map(String::as_str)
                .unwrap_or("typica-kotlin-bindgen")
        );
        process::exit(2);
    }
    let source = Utf8PathBuf::from(&args[1]);
    let kotlin_out = Utf8PathBuf::from(&args[2]);
    let config_override = args.get(3).map(Utf8PathBuf::from);

    if let Err(err) = fs::create_dir_all(&kotlin_out) {
        eprintln!("failed to create kotlin out dir: {err}");
        process::exit(1);
    }

    if let Err(err) = generate(GenerateOptions {
        languages: vec![TargetLanguage::Kotlin],
        source,
        out_dir: kotlin_out,
        config_override,
        crate_filter: Some("typica_ffi".to_string()),
        ..Default::default()
    }) {
        eprintln!("failed to generate kotlin bindings: {err}");
        process::exit(1);
    }
}
