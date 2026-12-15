use std::env;
use std::fs;
use std::process;

use camino::Utf8PathBuf;
use uniffi_bindgen::bindings::{SwiftBindingsOptions, generate_swift_bindings};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        eprintln!(
            "usage: {} <library_path> <swift_out_dir> <headers_out_dir>",
            args.first().map(String::as_str).unwrap_or("typica-bindgen")
        );
        process::exit(2);
    }
    let source = Utf8PathBuf::from(&args[1]);
    let swift_out = Utf8PathBuf::from(&args[2]);
    let headers_out = Utf8PathBuf::from(&args[3]);

    if let Err(err) = fs::create_dir_all(&swift_out) {
        eprintln!("failed to create swift out dir: {err}");
        process::exit(1);
    }
    if let Err(err) = fs::create_dir_all(&headers_out) {
        eprintln!("failed to create headers out dir: {err}");
        process::exit(1);
    }

    if let Err(err) = generate_swift_bindings(SwiftBindingsOptions {
        generate_swift_sources: true,
        generate_headers: false,
        generate_modulemap: false,
        source: source.clone(),
        out_dir: swift_out,
        ..Default::default()
    }) {
        eprintln!("failed to generate swift sources: {err}");
        process::exit(1);
    }

    if let Err(err) = generate_swift_bindings(SwiftBindingsOptions {
        generate_swift_sources: false,
        generate_headers: true,
        generate_modulemap: true,
        source,
        out_dir: headers_out,
        xcframework: false,
        module_name: Some("typica_ffiFFI".to_string()),
        modulemap_filename: Some("module.modulemap".to_string()),
        ..Default::default()
    }) {
        eprintln!("failed to generate swift headers/modulemap: {err}");
        process::exit(1);
    }
}
