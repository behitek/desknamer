//! Tiny hand-rolled CLI parser (7 commands — clap would be overkill).

use std::path::PathBuf;

use crate::backends::BackendKind;

#[derive(Debug, PartialEq)]
pub enum Command {
    Run,
    Simulate,
    Panel,
    Status,
    Doctor,
    Autostart(AutostartCmd),
    Version,
    Help,
}

#[derive(Debug, PartialEq)]
pub enum AutostartCmd {
    Enable,
    Disable,
    Status,
}

#[derive(Debug, PartialEq)]
pub struct Args {
    pub command: Command,
    pub backend: BackendKind,
    pub port: Option<u16>,
    pub no_panel: bool,
    pub config: Option<PathBuf>,
}

pub const HELP: &str = "\
DeskNamer — name your desktops, know where you are.

USAGE:
    desknamer [COMMAND] [OPTIONS]

COMMANDS:
    run                     Run with the detected backend (default)
    simulate                Run with the simulated backend (demo/tests, any machine)
    panel                   Only serve the rename panel (no backend watching)
    status                  Print the current desktop + backend, then exit
    doctor                  Backend/panel/tray/autostart self-diagnostic
    autostart <enable|disable|status>
                            Manage launch-at-login (XDG autostart / LaunchAgent)
    version                 Print version
    help                    This help

OPTIONS:
    --backend <auto|x11|gnome|macos|simulate>
                            Backend override (default: auto)
    --port <n>              Rename panel port (default 8765, auto-increments)
    --no-panel              Don't start the rename panel
    --config <path>         Config file location
    -h, --help              This help
    -V, --version           Print version
";

pub fn parse(argv: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut backend = BackendKind::Auto;
    let mut port: Option<u16> = None;
    let mut no_panel = false;
    let mut config: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut argv = argv.peekable();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(finish(Command::Help, backend, port, no_panel, config)),
            "-V" | "--version" => return Ok(finish(Command::Version, backend, port, no_panel, config)),
            "--backend" => {
                let v = argv.next().ok_or("--backend needs a value")?;
                backend = BackendKind::parse(&v).ok_or_else(|| format!("unknown backend '{}'", v))?;
            }
            "--port" => {
                let v = argv.next().ok_or("--port needs a value")?;
                port = Some(v.parse().map_err(|_| format!("bad port '{}'", v))?);
            }
            "--no-panel" => no_panel = true,
            "--config" => {
                let v = argv.next().ok_or("--config needs a value")?;
                config = Some(PathBuf::from(v));
            }
            other if other.starts_with('-') => return Err(format!("unknown option '{}'", other)),
            _ => positional.push(arg),
        }
    }

    let cmd = match positional.first().map(|s| s.as_str()) {
        None => Command::Run,
        Some("run") => Command::Run,
        Some("simulate") | Some("sim") => Command::Simulate,
        Some("panel") => Command::Panel,
        Some("status") => Command::Status,
        Some("doctor") => Command::Doctor,
        Some("version") => Command::Version,
        Some("help") => Command::Help,
        Some("autostart") => {
            let sub = match positional.get(1).map(|s| s.as_str()) {
                Some("enable") => AutostartCmd::Enable,
                Some("disable") => AutostartCmd::Disable,
                Some("status") | None => AutostartCmd::Status,
                Some(other) => return Err(format!("unknown autostart subcommand '{}'", other)),
            };
            Command::Autostart(sub)
        }
        Some(other) => return Err(format!("unknown command '{}' (see `desknamer help`)", other)),
    };
    // `desknamer simulate` implies the simulate backend unless overridden.
    Ok(finish(cmd, backend, port, no_panel, config))
}

fn finish(
    command: Command,
    backend: BackendKind,
    port: Option<u16>,
    no_panel: bool,
    config: Option<PathBuf>,
) -> Args {
    Args { command, backend, port, no_panel, config }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(|x| x.to_string()))
    }

    #[test]
    fn defaults_to_run_auto() {
        let a = parse_str("").unwrap();
        assert_eq!(a.command, Command::Run);
        assert_eq!(a.backend, BackendKind::Auto);
        assert!(!a.no_panel);
    }

    #[test]
    fn commands_and_flags() {
        let a = parse_str("run --backend x11 --no-panel --port 9000").unwrap();
        assert_eq!(a.command, Command::Run);
        assert_eq!(a.backend, BackendKind::X11);
        assert!(a.no_panel);
        assert_eq!(a.port, Some(9000));

        let a = parse_str("simulate").unwrap();
        assert_eq!(a.command, Command::Simulate);

        let a = parse_str("autostart enable").unwrap();
        assert_eq!(a.command, Command::Autostart(AutostartCmd::Enable));
        let a = parse_str("autostart").unwrap();
        assert_eq!(a.command, Command::Autostart(AutostartCmd::Status));
    }

    #[test]
    fn errors_are_helpful() {
        assert!(parse_str("frobnicate").unwrap_err().contains("unknown command"));
        assert!(parse_str("--backend windows").unwrap_err().contains("unknown backend"));
        assert!(parse_str("--port abc").unwrap_err().contains("bad port"));
        assert!(parse_str("--backend").unwrap_err().contains("needs a value"));
    }

    #[test]
    fn help_and_version_shortcuts() {
        assert_eq!(parse_str("-h").unwrap().command, Command::Help);
        assert_eq!(parse_str("--version").unwrap().command, Command::Version);
        assert!(HELP.contains("USAGE:"));
        assert!(HELP.contains("autostart"));
    }
}
