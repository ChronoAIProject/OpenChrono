//! Thin command-line entry point for OpenChrono.

use openchrono::ci_cmd::display_version;
use openchrono::process_runner::interrupted_signal;
use openchrono::verified_platform::{CommandRoute, classify_top_command, is_supported_platform};
use std::process::ExitCode;

// verus-boundary 7358675196baa55546425eefd68c8d829fe1c138d6a5e9013b3ba7502f328e56 Checks host OS/architecture via verified_platform::is_supported_platform, validates UTF-8 CLI arguments via `args_os` without printing raw bytes, and dispatches subcommands via verified_platform::classify_top_command.
fn main() -> ExitCode {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    if !is_supported_platform(os, arch) {
        eprintln!(
            "Unsupported platform ({os}-{arch}): openchrono supports linux-x86_64 and macos-aarch64 only."
        );
        return ExitCode::from(2);
    }

    let mut args: Vec<String> = Vec::new();
    for raw_arg in std::env::args_os().skip(1) {
        match raw_arg.into_string() {
            Ok(s) => args.push(s),
            Err(_) => {
                eprintln!("Stopped: invalid UTF-8 in command-line arguments");
                return ExitCode::from(2);
            }
        }
    }

    let code = match classify_top_command(args.first().map(String::as_str)) {
        CommandRoute::Version => {
            let ver = display_version();
            println!("openchrono {ver}");
            ExitCode::SUCCESS
        }
        CommandRoute::Help => {
            let ver = display_version();
            println!(
                "openchrono {ver}\nUsage: openchrono <--version | --help | gates | logs | plan | check | verus | rehearse | kit | ci | frontend-scan>"
            );
            ExitCode::SUCCESS
        }
        CommandRoute::Gates => openchrono::gates::cli_main(&args[1..]),
        CommandRoute::Logs => openchrono::logs::cli_main(&args[1..]),
        CommandRoute::Plan => openchrono::local_ci::cli_main("plan", &args[1..]),
        CommandRoute::Check => openchrono::local_ci::cli_main("check", &args[1..]),
        CommandRoute::Verus => openchrono::verus_cmd::cli_main(&args[1..]),
        CommandRoute::Rehearse => openchrono::rehearse::cli_main(&args[1..]),
        CommandRoute::Kit => openchrono::kit::cli_main(&args[1..]),
        CommandRoute::Ci => openchrono::ci_cmd::cli_main(&args[1..]),
        CommandRoute::FrontendScan => openchrono::frontend_scan::cli_main(&args[1..]),
        CommandRoute::Unknown => {
            eprintln!("Unknown openchrono command. Run `openchrono --help`.");
            ExitCode::from(2)
        }
    };

    if let Some(sig) = interrupted_signal() {
        let sig_code = (128i32.saturating_add(sig)).clamp(1, 255) as u8;
        return ExitCode::from(sig_code);
    }
    code
}
