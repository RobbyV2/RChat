use std::io::IsTerminal;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(args) = std::env::args_os()
        .map(|arg| arg.into_string().ok())
        .collect::<Option<Vec<_>>>()
    else {
        eprintln!("error: arguments must be valid UTF-8");
        return ExitCode::FAILURE;
    };
    if args.iter().any(|arg| arg == "--session-stdin") && std::io::stdin().is_terminal() {
        eprintln!("error: pipe the session or use --session-file");
        return ExitCode::FAILURE;
    }
    let env = |name: &str| std::env::var(name).ok();
    match rchat_pow::cli::run(args, &env, &mut std::io::stdin()) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
