// SPDX-License-Identifier: GPL-3.0-or-later
//! `kicad-cli sch export png`: renders a schematic to PNG files (one per sheet).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::install::KicadInstall;
use crate::run::{check, run, CliError};

/// Renders `schematic` into `output_dir` (which must exist) and returns the PNG files written.
/// Needs a KiCad 11-series CLI; KiCad 10's `kicad-cli` has no PNG export.
pub async fn export_png(
    install: &KicadInstall,
    schematic: &Path,
    output_dir: &Path,
    dpi: u32,
    timeout: Duration,
) -> Result<Vec<PathBuf>, CliError> {
    export_png_with(install, schematic, output_dir, dpi, false, timeout).await
}

/// As [`export_png`], optionally without the drawing sheet (frame and title block), for an image
/// cropped to the drawing (Phase 15.8).
pub async fn export_png_with(
    install: &KicadInstall,
    schematic: &Path,
    output_dir: &Path,
    dpi: u32,
    exclude_drawing_sheet: bool,
    timeout: Duration,
) -> Result<Vec<PathBuf>, CliError> {
    let mut args: Vec<OsString> = vec![
        "sch".into(),
        "export".into(),
        "png".into(),
        "--dpi".into(),
        dpi.to_string().into(),
        "--output".into(),
        output_dir.into(),
    ];
    if exclude_drawing_sheet {
        args.push("--exclude-drawing-sheet".into());
    }
    args.push(schematic.into());
    check(run(&install.cli, &args, timeout).await?, schematic)?;
    let mut pngs: Vec<PathBuf> = std::fs::read_dir(output_dir)
        .map_err(|e| CliError::BadReport {
            path: output_dir.to_owned(),
            detail: e.to_string(),
        })?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
        .collect();
    pngs.sort();
    if pngs.is_empty() {
        return Err(CliError::BadReport {
            path: output_dir.to_owned(),
            detail: "no PNG was written".into(),
        });
    }
    Ok(pngs)
}

/// What `kicad-cli sch export bom` should write.
#[derive(Debug, Clone, Default)]
pub struct BomSettings {
    /// Fields to export, in order (`Reference`, `Value`, custom fields, `QUANTITY`, `DNP`, ...).
    pub fields: Vec<String>,
    /// The column heading for each field.
    pub labels: Vec<String>,
    /// Fields that must match for parts to share a line.
    pub group_by: Vec<String>,
    pub exclude_dnp: bool,
}

/// Writes the BOM of `schematic` as CSV to `output`.
pub async fn export_bom(
    install: &KicadInstall,
    schematic: &Path,
    output: &Path,
    settings: &BomSettings,
    timeout: Duration,
) -> Result<(), CliError> {
    let mut args: Vec<OsString> = vec!["sch".into(), "export".into(), "bom".into()];
    for (flag, values) in [
        ("--fields", &settings.fields),
        ("--labels", &settings.labels),
        ("--group-by", &settings.group_by),
    ] {
        if !values.is_empty() {
            args.push(flag.into());
            args.push(values.join(",").into());
        }
    }
    // R1,R2,R3 and not R1-R3, which a board house's import does not take apart.
    args.push("--ref-range-delimiter".into());
    args.push("".into());
    if settings.exclude_dnp {
        args.push("--exclude-dnp".into());
    }
    args.push("--output".into());
    args.push(output.into());
    args.push(schematic.into());
    check(run(&install.cli, &args, timeout).await?, schematic)?;
    if !output.is_file() {
        return Err(CliError::BadReport {
            path: output.to_owned(),
            detail: "no BOM was written".into(),
        });
    }
    Ok(())
}

/// A PNG cropped to the pixel box `x0..x1`, `y0..y1` (clamped to the image), as a new PNG with its
/// width and height. Phase 15.8: `kicad-cli` plots the whole page, so a render of the drawing alone
/// is cut out of it.
pub fn crop_png(bytes: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> Result<(Vec<u8>, u32, u32), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("the image is too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!("a {:?}-bit image cannot be cropped", info.bit_depth));
    }
    let channels = info.color_type.samples();
    let (w, h) = (info.width, info.height);
    let (x0, x1) = (x0.min(w), x1.min(w));
    let (y0, y1) = (y0.min(h), y1.min(h));
    if x1 <= x0 || y1 <= y0 {
        return Err("the crop is outside the image".into());
    }
    let (cw, ch) = (x1 - x0, y1 - y0);
    let mut out = Vec::with_capacity((cw * ch) as usize * channels);
    for y in y0..y1 {
        let row = &buf[y as usize * info.line_size..(y as usize + 1) * info.line_size];
        out.extend_from_slice(&row[x0 as usize * channels..x1 as usize * channels]);
    }
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, cw, ch);
        encoder.set_color(info.color_type);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&out).map_err(|e| e.to_string())?;
    }
    Ok((png_bytes, cw, ch))
}

#[cfg(test)]
mod crop_tests {
    #[test]
    fn a_png_is_cropped() {
        // A 4 x 3 RGB image, each pixel coloured by its place.
        let (w, h) = (4u32, 3u32);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&[x as u8 * 10, y as u8 * 10, 0]);
            }
        }
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, w, h);
            e.set_color(png::ColorType::Rgb);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&data).unwrap();
        }
        let (out, cw, ch) = super::crop_png(&bytes, 1, 1, 3, 9).unwrap();
        assert_eq!((cw, ch), (2, 2));
        let mut r = png::Decoder::new(std::io::Cursor::new(out)).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut buf).unwrap();
        assert_eq!(&buf[0..3], &[10, 10, 0]);
        assert_eq!(&buf[3..6], &[20, 10, 0]);
        assert!(super::crop_png(&bytes, 5, 0, 6, 1).is_err());
    }
}
