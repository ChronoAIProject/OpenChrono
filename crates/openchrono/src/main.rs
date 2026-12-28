//! Thin command-line entry point for OpenChrono.

use openchrono::VERSION;
use openchrono::verified_platform::{CommandRoute, classify_top_command, is_supported_platform};
use std::process::ExitCode;

// verus-boundary bd3e6530431ab2e355e01e7eb4aec80779bdfe51579473e008859edf2e351a2e Checks host OS/architecture via verified_platform::is_supported_platform and dispatches CLI subcommands via verified_platform::classify_top_command, writing bounded status output to stdout/stderr.
fn main() -> ExitCode {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    if !is_supported_platform(os, arch) {
        eprintln!(
            "Unsupported platform ({os}-{arch}): openchrono supports linux-x86_64 and macos-aarch64 only."
        );
        return ExitCode::from(2);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    match classify_top_command(args.first().map(String::as_str)) {
        CommandRoute::Version => {
            println!("openchrono {VERSION}");
            ExitCode::SUCCESS
        }
        CommandRoute::Help => {
            println!(
                "openchrono {VERSION}\nUsage: openchrono <--version | --help | gates | logs | plan | check | verus | rehearse | kit>"
            );
            ExitCode::SUCCESS
        }
        CommandRoute::Gates => openchrono::gates::cli_main(&args[1..]),
        CommandRoute::Logs => openchrono::logs::cli_main(&args[1..]),
        CommandRoute::Plan
        | CommandRoute::Check
        | CommandRoute::Verus
        | CommandRoute::Rehearse
        | CommandRoute::Kit => {
            let sub = args.first().map_or("", String::as_str);
            eprintln!("openchrono {sub}: subcommand migration scheduled in follow-up stage (#13).");
            ExitCode::from(2)
        }
        CommandRoute::Unknown => {
            eprintln!("Unknown openchrono command. Run `openchrono --help`.");
            ExitCode::from(2)
        }
    }
}
