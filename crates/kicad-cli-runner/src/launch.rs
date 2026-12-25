// SPDX-License-Identifier: GPL-3.0-or-later
//! Starting `kicad-cli` on macOS without a KiCad icon in the Dock.
//!
//! `kicad-cli` sits in `KiCad.app/Contents/MacOS` and sets up Cocoa for every command, so macOS
//! takes each run for the KiCad app and bounces its icon in the Dock. Started through a link that
//! is outside the app, it is a plain program without an icon. KiCad follows the link to find its
//! own libraries and plug-ins.

use std::io;
use std::path::{Path, PathBuf};

use crate::install::CLI_NAME;

/// The path to start `cli` by. This is `cli` itself, except on macOS for a `kicad-cli` in an app,
/// which gets a link in the user's cache folder. If the link can't be made, `cli` is returned: the
/// icon is only a nuisance.
pub fn launch_path(cli: &Path) -> PathBuf {
    if !cfg!(target_os = "macos") || !is_cli_in_app(cli) {
        return cli.to_owned();
    }
    // Not the temporary folder: where that is shared, someone else could put a program there.
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute()) else {
        return cli.to_owned();
    };
    let links = home.join("Library/Caches/thingsvu-tools/kicad-cli");
    link_in(&links, cli).unwrap_or_else(|_| cli.to_owned())
}

/// Whether `cli` is `<name>.app/Contents/MacOS/kicad-cli`. Other programs, such as the Freerouting
/// app's launcher, may need to be started from where they are.
fn is_cli_in_app(cli: &Path) -> bool {
    let mut parts = cli.ancestors().skip(1);
    cli.is_absolute()
        && cli.file_name().is_some_and(|n| n == CLI_NAME)
        && parts.next().is_some_and(|p| p.ends_with("MacOS"))
        && parts.next().is_some_and(|p| p.ends_with("Contents"))
        && parts
            .next()
            .and_then(Path::extension)
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// The link to `cli` below `links`, made if it isn't there. Each install has a folder of its own,
/// because the link must be named `kicad-cli`: KiCad names its settings after the program.
#[cfg(unix)]
fn link_in(links: &Path, cli: &Path) -> io::Result<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNT: AtomicU32 = AtomicU32::new(0);

    let mut hasher = DefaultHasher::new();
    cli.hash(&mut hasher);
    let folder = links.join(format!("{:016x}", hasher.finish()));
    let link = folder.join(CLI_NAME);
    if std::fs::read_link(&link).is_ok_and(|target| target == cli) {
        return Ok(link);
    }
    std::fs::create_dir_all(&folder)?;
    // Renamed into place, so that another process never finds the link missing.
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let new = folder.join(format!(".new-{}-{count}", std::process::id()));
    std::os::unix::fs::symlink(cli, &new)?;
    if let Err(error) = std::fs::rename(&new, &link) {
        let _ = std::fs::remove_file(&new);
        return Err(error);
    }
    Ok(link)
}

#[cfg(not(unix))]
fn link_in(_links: &Path, _cli: &Path) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_cli_in_an_app_needs_a_link() {
        let needs = |p: &str| is_cli_in_app(Path::new(p));
        assert!(needs("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"));
        assert!(!needs("/usr/local/bin/kicad-cli"));
        assert!(!needs("KiCad.app/Contents/MacOS/kicad-cli"));
        assert!(!needs("/Applications/Freerouting.app/Contents/MacOS/Freerouting"));
        assert_eq!(
            launch_path(Path::new("/usr/bin/kicad-cli")),
            Path::new("/usr/bin/kicad-cli")
        );
    }

    #[test]
    fn a_link_is_kept_repaired_and_separate_for_each_install() {
        let links = std::env::temp_dir().join(format!("thingsvu-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&links);
        let stable = Path::new("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli");
        let nightly = Path::new("/Applications/KiCad Nightly/KiCad.app/Contents/MacOS/kicad-cli");

        let link = link_in(&links, stable).unwrap();
        assert_eq!(link.file_name().unwrap(), CLI_NAME);
        assert_eq!(std::fs::read_link(&link).unwrap(), stable);
        assert_eq!(link_in(&links, stable).unwrap(), link);
        assert_ne!(link_in(&links, nightly).unwrap(), link);

        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/elsewhere", &link).unwrap();
        assert_eq!(link_in(&links, stable).unwrap(), link);
        assert_eq!(std::fs::read_link(&link).unwrap(), stable);
        assert_eq!(std::fs::read_dir(link.parent().unwrap()).unwrap().count(), 1);
        std::fs::remove_dir_all(&links).unwrap();
    }
}
