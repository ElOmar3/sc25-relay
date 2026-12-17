use std::io::{self, Write};
use std::process::ExitCode;

use sc25_host::{parse_args, print_usage, run_host};
use tokio::sync::watch;

fn should_pause(pause_on_exit: bool, launched_without_args: bool, is_error: bool) -> bool {
    if pause_on_exit {
        return true;
    }
    #[cfg(windows)]
    {
        launched_without_args && is_error
    }
    #[cfg(not(windows))]
    {
        let _ = (launched_without_args, is_error);
        false
    }
}

fn pause_before_exit() {
    print!("\nPulsa Enter para cerrar...");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let launched_without_args = args.is_empty();
    let requested_pause = args.iter().any(|arg| arg == "--pause-on-exit");

    let opts = match parse_args(&args) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            print_usage();
            if should_pause(requested_pause, launched_without_args, true) {
                pause_before_exit();
            }
            return ExitCode::from(2);
        }
    };

    if opts.show_help {
        print_usage();
        if should_pause(opts.pause_on_exit, launched_without_args, false) {
            pause_before_exit();
        }
        return ExitCode::SUCCESS;
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!("\n[host] Ctrl+C received, closing tunnel...");
            let _ = shutdown_tx.send(true);
        }
    });

    match run_host(opts.config, shutdown_rx, None).await {
        Ok(()) => {
            if should_pause(opts.pause_on_exit, launched_without_args, false) {
                pause_before_exit();
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: host agent failed: {err}");
            if should_pause(opts.pause_on_exit, launched_without_args, true) {
                pause_before_exit();
            }
            ExitCode::FAILURE
        }
    }
}
