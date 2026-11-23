use clap::Parser;
use meguribar::cli::{Cli, Command, ConfigArgs, ConfigCommand, ServiceArgs};

fn main() {
    match Cli::parse().into_command() {
        Command::Run(args) => std::process::exit(meguribar::app::run(args)),
        Command::Config(ConfigArgs {
            command: ConfigCommand::Check { config },
        }) => match meguribar::lua::check_config(config.as_deref()) {
            Ok(()) => println!("ok"),
            Err(e) => {
                eprintln!("meguribar: {e}");
                std::process::exit(1);
            }
        },
        Command::Service(ServiceArgs { command }) => {
            if let Err(e) = meguribar::service::run(command) {
                eprintln!("meguribar: {e}");
                std::process::exit(1);
            }
        }
    }
}
