//! Scripted DeepSeek + GLM mock server for tests, the eval suite and live QA.
//!
//! ```sh
//! cargo run -p kit-cloud --features mock --example mock_server -- [--port 8765] [--script rules.json]
//! ```
//! Prints `SAGE_CLOUD_BASE=http://127.0.0.1:<port>` as its first stdout line, then serves until
//! killed. Point the app at it with that variable (the app maps it through
//! `kit_cloud::CloudEndpoints::from_env("SAGE_CLOUD_BASE")`). Behaviour without a script, the
//! script format and the control routes (`/__mock/requests`, `/__mock/script`): see
//! `kit_cloud::mock`.

use std::io::Write;

use kit_cloud::mock::{MockScript, MockServer};

fn main() {
    let mut port = 0u16;
    let mut script = MockScript::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or_else(|| usage("--port needs a number")),
            "--script" => {
                let path = args.next().unwrap_or_else(|| usage("--script needs a path"));
                let text = std::fs::read_to_string(&path).unwrap_or_else(|e| usage(&format!("{path}: {e}")));
                script = MockScript::from_json(&text).unwrap_or_else(|e| usage(&format!("{path}: {e}")));
            }
            "-h" | "--help" => usage(""),
            other => usage(&format!("unknown argument {other}")),
        }
    }
    let rules = script.rules.len();
    let server = MockServer::bind(&format!("127.0.0.1:{port}"), script).unwrap_or_else(|e| usage(&format!("bind: {e}")));
    println!("SAGE_CLOUD_BASE={}", server.base());
    let _ = std::io::stdout().flush();
    eprintln!("kit-cloud mock: {rules} scripted rule(s); built-in magic keys otherwise. Ctrl-C to stop.");
    loop {
        std::thread::park();
    }
}

fn usage(err: &str) -> ! {
    if !err.is_empty() {
        eprintln!("error: {err}");
    }
    eprintln!("usage: mock_server [--port N] [--script rules.json]");
    std::process::exit(if err.is_empty() { 0 } else { 2 });
}
