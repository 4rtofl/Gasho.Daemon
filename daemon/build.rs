// Embeds the files of the mock agents' scenarios (src/mock_agents/scenarios/; docs/mock-agents.md tells how to write them):
// every file of that folder, so that a scenario is added by adding its file. scenario.rs reads them as `FILES`.
use std::path::Path;

const SCENARIOS: &str = "src/mock_agents/scenarios";

fn main() {
    println!("cargo:rerun-if-changed={SCENARIOS}");
    let mut names: Vec<String> = std::fs::read_dir(SCENARIOS)
        .unwrap_or_else(|e| panic!("{SCENARIOS}: {e}"))
        .map(|e| e.unwrap_or_else(|e| panic!("{SCENARIOS}: {e}")))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut out = String::from("&[\n");
    for n in &names {
        // A name goes into the Rust below as it is.
        assert!(
            n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')),
            "{SCENARIOS}/{n}: a name of a file of the scenarios is of letters, digits, '-', '_' and '.'"
        );
        out.push_str(&format!(
            "    (\"{n}\", include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/{SCENARIOS}/{n}\"))),\n"
        ));
    }
    out.push_str("]\n");
    let file = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("mock_scenarios.rs");
    std::fs::write(&file, out).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
}
