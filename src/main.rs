mod cli;
mod db;
mod telegram;
mod toggl;
mod web;

fn main() -> std::process::ExitCode {
    match cli::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chron: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
