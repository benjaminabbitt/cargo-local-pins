//! `ctxloom-companion-local-pins`: local-pins under the name a companion host
//! looks for on `PATH`. The same commands as `cargo local-pins`, without the
//! cargo subcommand's leading `local-pins` argument.

fn main() -> std::process::ExitCode {
    local_pins::cli::main(local_pins::cli::Mode::Companion)
}
