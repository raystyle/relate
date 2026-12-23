//! The integration-test binary: the fork's dispatch alone (no upstream
//! family) so `daemon/tests/cli.rs` can exercise the subcommand
//! grammar without linking the whole upstream CLI.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match relate_daemon::cli_handle(&args) {
        Some(code) => std::process::exit(code),
        None => {
            eprintln!("relate-test: argv is not a fork word");
            std::process::exit(2);
        }
    }
}
