use std::process::ExitCode;

use sc25_host::{parse_args, print_usage, run_host};
use tokio::sync::watch;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            print_usage();
            return ExitCode::from(2);
        }
    };

    if opts.show_help {
        print_usage();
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
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: host agent failed: {err}");
            ExitCode::FAILURE
        }
    }
}
