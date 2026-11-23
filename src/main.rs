//! `cargo local-pins`: patch this project's pinned git dependencies with
//! local checkouts found on the search path. See [`local_pins::cli`].

fn main() -> std::process::ExitCode {
    local_pins::cli::main(local_pins::cli::Mode::Cargo)
}
