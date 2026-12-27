fn main() -> anyhow::Result<std::process::ExitCode> {
    rchat_server::cli::run(std::env::args_os().collect())
}
