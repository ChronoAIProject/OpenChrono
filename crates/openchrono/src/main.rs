//! Thin command-line entry point for OpenChrono.

use openchrono::VERSION;
use openchrono::verified_platform::{CommandRoute, classify_top_command, is_supported_platform};
use std::process::ExitCode;

// verus-boundary 333476ad84fabbece1afe7e2f57b5af7e8d7bf18ccbca48a1164ff83d7d98787 Reads host OS/architecture and CLI arguments, delegates platform admission and subcommand routing to verified_platform::is_supported_platform and verified_platform::classify_top_command, and writes bounded status output to stdout/stderr.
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
        CommandRoute::Gates
        | CommandRoute::Logs
        | CommandRoute::Plan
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
