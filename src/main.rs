mod app;
mod auth;
mod cli;
mod commands;
mod config;
mod gateway_server;
mod logs;
mod model;
mod model_gateway;
mod overlay;
mod provision;
mod sandbox;
mod tailscale;
mod templates;
mod util;

use clap::{CommandFactory, Parser};

use app::App;
use cli::{Cli, Command};

fn main() {
    let cli = Cli::parse();
    if let Command::Completions { shell } = cli.command {
        clap_complete::generate(shell, &mut Cli::command(), "lilbox", &mut std::io::stdout());
        std::process::exit(0);
    }
    let code = match App::new().and_then(|app| {
        if let Some(config) = &app.model_gateway {
            // SAFETY: main is still single-threaded; run starts the Tokio runtime.
            unsafe { std::env::set_var(model_gateway::HOST_KEY_ENV, &config.vk) };
        }
        run(&app, cli.command)
    }) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            1
        }
    };
    std::process::exit(code);
}

#[tokio::main]
async fn run(app: &App, command: Command) -> anyhow::Result<i32> {
    commands::dispatch(app, command).await
}
