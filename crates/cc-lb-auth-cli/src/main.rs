use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    match cc_lb_auth_cli::run_from_args(std::env::args_os().skip(1), &mut stdout, &mut stderr) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(stderr, "cc-lb-auth: {err}");
            ExitCode::FAILURE
        }
    }
}
