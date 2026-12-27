//! Command-line flags. Parsed once at startup (and by the headless self-check).

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliOptions {
    /// Started by the HKCU Run entry: begin hidden in the tray.
    pub autostart: bool,
    /// Start minimized to the tray.
    pub minimized: bool,
    /// Start without showing any window of the main UI.
    pub no_ui: bool,
    /// Run the self-check, print/log the report and exit without opening windows.
    pub selfcheck: bool,
    /// Force portable storage (settings and logs next to the executable).
    pub portable: bool,
    /// Show the first-run wizard even if it was already completed.
    pub wizard: bool,
    pub help: bool,
    pub version: bool,
}

impl CliOptions {
    pub fn parse<I>(args: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        let mut o = Self::default();
        for raw in args {
            // Accept `--flag=value` style gracefully: only the flag name matters.
            let name = raw
                .trim()
                .split('=')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match name.as_str() {
                "--autostart" => {
                    o.autostart = true;
                    o.minimized = true;
                }
                "--minimized" | "--minimised" | "--tray" => o.minimized = true,
                "--no-ui" | "--nui" => {
                    o.no_ui = true;
                    o.minimized = true;
                }
                "--selfcheck" | "--self-check" => o.selfcheck = true,
                "--portable" => o.portable = true,
                "--wizard" | "--setup" => o.wizard = true,
                "--help" | "-h" | "/?" => o.help = true,
                "--version" | "-v" => o.version = true,
                _ => {}
            }
        }
        o
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    /// Hide the main window on launch (tray-only start).
    pub fn hide_main(&self) -> bool {
        self.minimized || self.no_ui || self.autostart
    }

    /// Portable storage: forced by `--portable`, or compiled in for the
    /// portable distribution (`--features portable`).
    pub fn portable_mode(&self) -> bool {
        self.portable || cfg!(feature = "portable")
    }

    /// Help text built at runtime from `CARGO_PKG_VERSION` so it can never
    /// drift from the binary version again.
    pub fn help_text() -> String {
        let version = env!("CARGO_PKG_VERSION");
        format!(
            "Luma Overlay {version}\n\
             \n\
             Usage: luma-overlay [options]  (installed: Luma-Overlay-{version}.exe)\n\
             \n\
               --autostart     Silent start in the notification area (used by the Run entry)\n\
               --minimized     Start hidden in the tray\n\
               --no-ui         Start with no main window; only the tray and hotkeys\n\
               --selfcheck     Run read-only installation checks, write the report and exit\n                \
                                 (exit codes: 0 ok, 1 check failed, 2 startup error, 3 report not saved)\n\
               --portable      Keep settings, logs and sessions next to the executable\n\
               --wizard        Show the first-run setup wizard again\n\
               --version       Print the version and exit\n\
               --help          Show this help\n"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> CliOptions {
        CliOptions::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults_are_all_off_and_show_the_window() {
        let o = parse(&[]);
        assert_eq!(o, CliOptions::default());
        assert!(!o.hide_main());
        assert!(!o.portable_mode() || cfg!(feature = "portable"));
        assert!(!o.selfcheck);
    }

    #[test]
    fn autostart_flag_implies_silent_tray_start() {
        let o = parse(&["--autostart"]);
        assert!(o.autostart && o.minimized && o.hide_main());
        assert!(!o.selfcheck && !o.portable && !o.wizard);
    }

    #[test]
    fn minimized_and_no_ui_hide_the_window() {
        assert!(parse(&["--minimized"]).hide_main());
        let o = parse(&["--no-ui"]);
        assert!(o.no_ui && o.hide_main() && !o.autostart);
        assert_eq!(parse(&["--tray"]), parse(&["--minimized"]));
    }

    #[test]
    fn selfcheck_portable_wizard_and_info_flags() {
        let o = parse(&["--selfcheck", "--portable", "--wizard"]);
        assert!(o.selfcheck && o.portable && o.wizard);
        assert!(o.portable_mode());
        assert!(parse(&["--self-check"]).selfcheck);
        assert!(parse(&["--help"]).help && parse(&["-h"]).help);
        assert!(parse(&["--version"]).version && parse(&["-v"]).version);
    }

    #[test]
    fn parsing_is_case_insensitive_and_ignores_unknown_or_valued_flags() {
        let o = parse(&[
            "--AUTOSTART",
            "--SelfCheck",
            "--bogus",
            "positional",
            "--portable=true",
        ]);
        assert!(o.autostart && o.selfcheck && o.portable);
        // A second copy launched with arbitrary args is harmless.
        assert_eq!(parse(&["--random", "42"]), CliOptions::default());
    }

    #[test]
    fn help_text_mentions_every_flag_and_version() {
        let h = CliOptions::help_text();
        for flag in [
            "--autostart",
            "--minimized",
            "--no-ui",
            "--selfcheck",
            "--portable",
            "--wizard",
            "--version",
            "--help",
        ] {
            assert!(h.contains(flag), "help is missing {flag}");
        }
        assert!(
            h.contains(env!("CARGO_PKG_VERSION")),
            "help text must use the compiled package version"
        );
        assert_eq!(
            h.lines().next(),
            Some(format!("Luma Overlay {}", env!("CARGO_PKG_VERSION")).as_str())
        );
    }
}
