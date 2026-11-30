// SPDX-License-Identifier: GPL-3.0-or-later
//! `kicad-cli sym upgrade` and `fp upgrade` (Phase 18): symbol and footprint libraries from any
//! source, in any KiCad format, brought to the install's own.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::install::KicadInstall;
use crate::run::{check, run, CliError};

/// Writes `input` (a `.kicad_sym` file) to `output` in the install's format.
pub async fn upgrade_symbols(
    install: &KicadInstall,
    input: &Path,
    output: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let args: Vec<OsString> = vec![
        "sym".into(),
        "upgrade".into(),
        "--force".into(),
        "--output".into(),
        output.into(),
        input.into(),
    ];
    check(run(&install.cli, &args, timeout).await?, input)?;
    Ok(())
}

/// Writes the footprints of `input` (a `.pretty` folder) to the folder `output` in the install's
/// format.
pub async fn upgrade_footprints(
    install: &KicadInstall,
    input: &Path,
    output: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let args: Vec<OsString> = vec![
        "fp".into(),
        "upgrade".into(),
        "--force".into(),
        "--output".into(),
        output.into(),
        input.into(),
    ];
    check(run(&install.cli, &args, timeout).await?, input)?;
    Ok(())
}
