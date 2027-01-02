// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Embeds the files of the mock agents' scenarios (src/mock_agents/scenarios/; docs/mock-agents.md tells how to write them):
// every file of that folder, so that a scenario is added by adding its file. scenario.rs reads them as `FILES`. Also
// the sample files that a scenario sends (src/mock_agents/samples/), as bytes: scenario.rs reads them as `SAMPLES`.
use std::path::Path;

const SCENARIOS: &str = "src/mock_agents/scenarios";
const SAMPLES: &str = "src/mock_agents/samples";

/// The names of the files of `folder`, in order.
fn names_in(folder: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("{folder}: {e}"))
        .map(|e| e.unwrap_or_else(|e| panic!("{folder}: {e}")))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for n in &names {
        // A name goes into the Rust below as it is.
        assert!(
            n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
            "{folder}/{n}: a name of a file of the mock agents is of letters, digits, '-', '_' and '.'"
        );
    }
    names
}

/// The files of `folder` as Rust: (name, what `include` gives of it).
fn embedded(folder: &str, include: &str) -> String {
    let mut out = String::from("&[\n");
    for n in names_in(folder) {
        out.push_str(&format!(
            "    (\"{n}\", {include}!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{folder}/{n}\"))),\n"
        ));
    }
    out.push_str("]\n");
    out
}

fn main() {
    // gasho-daemon does all of its work on its main thread, whose stack Windows makes as long as the program says: 1 MB
    // without a word, too little to start a session. As long as on macOS and Linux.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    for (folder, include, name) in [
        (SCENARIOS, "include_str", "mock_scenarios.rs"),
        (SAMPLES, "include_bytes", "mock_samples.rs"),
    ] {
        println!("cargo:rerun-if-changed={folder}");
        let file = Path::new(&out).join(name);
        std::fs::write(&file, embedded(folder, include)).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}
