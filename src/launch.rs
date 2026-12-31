//! Validate the requested entry point before connecting a source or creating a window.
use std::ffi::OsString;
use std::path::PathBuf;

use gpui_kit::component::ThemeMode;

pub(crate) const USAGE: &str = "\
GPUI Graph · Git and Compute
Usage: fleet [options]
  --git <repository>       open a local repository or worktree without changing it
  --zed-example            open the four offline Zed history windows
  --verify-git             check the Git and Compute journey in a real window
  --stills-git <dir>       capture the Git journey at the chosen size and theme
  --record-git <dir>       also record the Git journey as a movie (needs ffmpeg)
  --bench-git <repository> measure the Git journey on a local repository
  --compact                open at 940x640 instead of 1360x860
  --theme <light|dark>     override the system appearance
  --connect <machines.json> read these machines over SSH, with nothing installed on them
  --discover               print a machines file for this Tailscale network, then exit
  --live <file.json>       show real readings from a file and follow it as it changes
  --replay <file.json>     play recorded snapshots in a loop, such as a changing build queue
  --delta-status <file>    match saved Delta thread status metadata with --live runs
  --verify                 play and check the walkthrough in a real window, then exit
  --stills <dir>           write window-only stills at both sizes, light and dark; with
                           --live or --connect, three stills of the fleet as it is now
  --record <file.mp4>      record the walkthrough (needs ffmpeg)";

pub(crate) enum GitEntry {
    Repository(PathBuf),
    Example,
    Verify,
    Capture { dir: PathBuf, record: bool },
    Benchmark(PathBuf),
}

#[derive(Default)]
pub(crate) struct Options {
    pub(crate) git: Option<GitEntry>,
    pub(crate) compact: bool,
    pub(crate) theme: Option<ThemeMode>,
    pub(crate) live: Option<PathBuf>,
    pub(crate) replay: Option<PathBuf>,
    pub(crate) delta_status: Option<PathBuf>,
    pub(crate) connect: Option<PathBuf>,
    pub(crate) discover: bool,
    pub(crate) verify: bool,
    pub(crate) stills: Option<PathBuf>,
    pub(crate) record: Option<PathBuf>,
}

impl Options {
    /// A direct local launch has no authorized source of machine results yet.
    pub(crate) fn local_only(&self) -> bool {
        matches!(self.git, Some(GitEntry::Repository(_)))
            && self.live.is_none()
            && self.connect.is_none()
            && self.replay.is_none()
    }

    pub(crate) fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            let flag = arg.to_string_lossy();
            if matches!(flag.as_ref(), "--help" | "-h") {
                return Ok(None);
            }
            options.accept(&flag, &mut args)?;
        }
        options.validate_sources()?;
        options.validate_entry()?;
        Ok(Some(options))
    }

    fn accept(
        &mut self,
        flag: &str,
        args: &mut impl Iterator<Item = OsString>,
    ) -> Result<(), String> {
        match flag {
            "--compact" => self.compact = true,
            "--verify" => self.verify = true,
            "--discover" => self.discover = true,
            "--verify-git" => return self.set_git(GitEntry::Verify),
            "--zed-example" => return self.set_git(GitEntry::Example),
            _ => return self.with_value(flag, args.next()),
        }
        Ok(())
    }

    fn with_value(&mut self, flag: &str, value: Option<OsString>) -> Result<(), String> {
        let value = value.ok_or_else(|| format!("{flag} needs a value"));
        match flag {
            "--theme" => self.theme = Some(parse_theme(value?)?),
            "--git" => return self.set_git(GitEntry::Repository(value?.into())),
            "--bench-git" => return self.set_git(GitEntry::Benchmark(value?.into())),
            "--stills-git" | "--record-git" => {
                return self.set_git(GitEntry::Capture {
                    dir: value?.into(),
                    record: flag == "--record-git",
                });
            }
            _ => return self.compute_path(flag, value),
        }
        Ok(())
    }

    fn set_git(&mut self, entry: GitEntry) -> Result<(), String> {
        if self.git.replace(entry).is_some() {
            return Err("choose only one Git entry point".into());
        }
        Ok(())
    }

    fn compute_path(&mut self, flag: &str, path: Result<OsString, String>) -> Result<(), String> {
        let slot = match flag {
            "--delta-status" => &mut self.delta_status,
            "--live" => &mut self.live,
            "--replay" => &mut self.replay,
            "--connect" => &mut self.connect,
            "--stills" => &mut self.stills,
            "--record" => &mut self.record,
            _ => return Err(format!("unknown option `{flag}`\n{USAGE}")),
        };
        if slot.replace(path?.into()).is_some() {
            return Err(format!("{flag} may only be supplied once"));
        }
        Ok(())
    }

    fn validate_sources(&self) -> Result<(), String> {
        let real = [&self.live, &self.connect, &self.replay]
            .into_iter()
            .flatten()
            .count();
        if self.delta_status.is_some() && self.live.is_none() {
            return Err("--delta-status requires --live".into());
        }
        if real > 1 {
            return Err("choose one of --live, --connect and --replay".into());
        }

        if self.discover && real != 0 {
            return Err("discovery cannot also open a Compute source".into());
        }
        if self.stills.is_some() && self.replay.is_some() {
            return Err("--stills cannot capture a changing replay".into());
        }
        Ok(())
    }

    fn validate_entry(&self) -> Result<(), String> {
        let walkthrough = self.verify || self.record.is_some();
        let modes = [
            self.git.is_some(),
            self.verify,
            self.record.is_some(),
            self.stills.is_some(),
            self.discover,
        ];
        if modes.into_iter().filter(|selected| *selected).count() > 1 {
            return Err("choose only one entry point, walkthrough, capture or discovery".into());
        }
        let scripted = matches!(
            self.git,
            Some(GitEntry::Verify | GitEntry::Capture { .. } | GitEntry::Benchmark(_))
        );
        if (walkthrough || scripted)
            && [&self.live, &self.connect, &self.replay]
                .into_iter()
                .any(Option::is_some)
        {
            return Err("the walkthrough requires synthetic Compute data".into());
        }
        Ok(())
    }
}

fn parse_theme(name: OsString) -> Result<ThemeMode, String> {
    match name.to_string_lossy().as_ref() {
        "light" => Ok(ThemeMode::Light),
        "dark" => Ok(ThemeMode::Dark),
        other => Err(format!("unknown theme `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(args.iter().map(OsString::from)).map(Option::unwrap)
    }

    #[test]
    fn captures_keep_the_requested_size_theme_and_format() {
        for (action, expected) in [("--record-git", true), ("--stills-git", false)] {
            let options = parse(&[action, "out", "--compact", "--theme", "light"]).unwrap();
            assert!(options.compact);
            assert!(matches!(options.theme, Some(ThemeMode::Light)));
            assert!(
                matches!(options.git, Some(GitEntry::Capture { dir, record })
                if dir == std::path::Path::new("out") && record == expected)
            );
        }
        let options = parse(&["--bench-git", "repo"]).unwrap();
        assert!(
            matches!(options.git, Some(GitEntry::Benchmark(path)) if path == std::path::Path::new("repo"))
        );
        assert!(Options::parse(["-h".into()].into_iter()).unwrap().is_none());
    }

    #[test]
    fn local_and_example_sources_do_not_choose_a_compute_provider() {
        for args in [&["--git", "path with spaces"][..], &["--zed-example"]] {
            let options = parse(args).unwrap();
            assert!(
                options.live.is_none() && options.connect.is_none() && options.replay.is_none()
            );
        }
        let options = parse(&["--live", "hosts", "--git", "/tmp/repo"]).unwrap();
        assert_eq!(options.live.as_deref(), Some(std::path::Path::new("hosts")));
        assert!(
            matches!(options.git, Some(GitEntry::Repository(path)) if path == std::path::Path::new("/tmp/repo"))
        );
    }

    #[test]
    fn private_launch_defers_synthetic_results_until_compute_is_opened() {
        assert!(parse(&["--git", "."]).unwrap().local_only());
        for args in [
            &["--git", ".", "--connect", "hosts"][..],
            &["--git", ".", "--live", "metrics"],
            &["--git", ".", "--replay", "metrics"],
            &["--zed-example"],
            &["--verify-git"],
            &[],
        ] {
            assert!(!parse(args).unwrap().local_only(), "{args:?}");
        }
    }

    #[test]
    fn scripted_runs_never_connect_to_real_machines() {
        for action in ["--record-git", "--stills-git", "--bench-git", "--record"] {
            assert!(parse(&[action, "dir", "--connect", "live"]).is_err());
            assert!(parse(&[action, "dir"]).is_ok());
        }
        for action in ["--verify-git", "--verify"] {
            assert!(parse(&[action, "--replay", "readings"]).is_err());
            assert!(parse(&[action, "--theme", "dark", "--compact"]).is_ok());
        }
    }

    #[test]
    fn each_launch_has_one_purpose() {
        for args in [
            &["--discover", "--zed-example"][..],
            &["--live", "hosts", "--connect", "list"],
            &["--discover", "--live", "hosts"],
            &["--discover", "--connect", "machines"],
            &["--discover", "--verify"],
            &["--discover", "--record", "out"],
            &["--discover", "--stills", "dir"],
            &["--verify", "--record", "out"],
            &["--verify", "--stills", "dir"],
            &["--live", "hosts", "--live", "dup"],
            &["--stills", "dir", "--replay", "file"],
            &["--verify-git", "--verify"],
            &["--git", ".", "--record", "file"],
            &["--git", ".", "--stills", "dir"],
            &["--git", ".", "--zed-example"],
            &["--delta-status", "metadata"],
            &[
                "--live",
                "hosts",
                "--delta-status",
                "metadata",
                "--discover",
            ],
            &["--theme", "invisible"],
            &["--git"],
            &["--unknown"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(parse(&["--live", "hosts", "--delta-status", "metadata"]).is_ok());
        assert!(parse(&["--connect", "machines", "--stills", "dir"]).is_ok());
        assert!(parse(&["--discover"]).is_ok());
        for args in [&["--unknown"][..], &["--unknown", "file"]] {
            assert!(parse(args).err().unwrap().contains("unknown option"));
        }
        assert!(parse(&[]).is_ok());
    }
}
