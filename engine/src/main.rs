use std::io::IsTerminal;

use cfactory::{agents, orders::Settings, screen, screen::said};

fn main() {
    agents::watch_for_interrupts();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        if let Err(halt) = screen::run(Settings::from_env()) {
            eprintln!("cfactory: {}", said(halt));
            std::process::exit(1);
        }
        return;
    }
    std::process::exit(screen::command_line(&args, &Settings::from_env(), &mut std::io::stdout(), &mut std::io::stderr()));
}
