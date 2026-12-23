use nui_app_icons::{AppIcon, IconImage, IconResult};
use std::{ffi::OsString, path::PathBuf};

fn main() {
    if let Err(error) = run() {
        eprintln!("nui-app-icons: {error}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let Some(command) = args.next() else {
        help();
        return Ok(());
    };
    if command == "--help" || command == "-h" {
        help();
        return Ok(());
    }
    if command != "generate" && command != "demo" {
        return Err("expected generate or demo (see --help)".into());
    }
    let mut input = None;
    let mut output = None;
    let mut foreground = None;
    let mut monochrome = None;
    let mut name = "ic_launcher".to_string();
    let mut background = [35, 80, 180];
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("missing option value")?;
        match flag.to_str() {
            Some("--input") => set_path(&mut input, value)?,
            Some("--output") => set_path(&mut output, value)?,
            Some("--foreground") => set_path(&mut foreground, value)?,
            Some("--monochrome") => set_path(&mut monochrome, value)?,
            Some("--name") => name = value.into_string().map_err(|_| "name must be UTF-8")?,
            Some("--background") => {
                let value = value.to_str().ok_or("background must be RRGGBB")?;
                if value.len() != 6 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("background must be RRGGBB without #".into());
                }
                for (index, channel) in background.iter_mut().enumerate() {
                    *channel = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)?;
                }
            }
            _ => return Err("unknown option (see --help)".into()),
        }
    }
    let output = output.ok_or("--output NEW_DIRECTORY is required")?;
    let (image, demo_foreground) = if command == "demo" {
        if input.is_some() || foreground.is_some() || monochrome.is_some() {
            return Err("demo uses synthetic images; use generate for custom input".into());
        }
        let (image, foreground) = demo_images()?;
        (image, Some(foreground))
    } else {
        (
            IconImage::read_png(input.ok_or("--input PNG is required")?)?,
            None,
        )
    };
    let mut app = AppIcon::new(image.clone())
        .background(background)
        .resource_name(name)?;
    if let Some(path) = foreground {
        app = app.adaptive_foreground(IconImage::read_png(path)?);
    }
    if let Some(path) = monochrome {
        app = app.monochrome(IconImage::read_png(path)?);
    }
    if let Some(foreground) = demo_foreground {
        app = app
            .adaptive_foreground(foreground.clone())
            .monochrome(foreground);
    }
    let assets = app.generate()?;
    assets.write_new(&output)?;
    // Keep the synthetic source for a reproducible sample; never overwrite.
    if command == "demo" {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output.join("synthetic-source.png"))?
            .write_all(&image.png_bytes()?)?;
    }
    println!(
        "Generated {} packaging assets in {}",
        assets.files().len(),
        output.display()
    );
    println!(
        "No app installed, signed or modified. Merge the fragments; do not replace existing manifests."
    );
    Ok(())
}
fn set_path(slot: &mut Option<PathBuf>, value: OsString) -> Result<(), &'static str> {
    if slot.is_some() {
        return Err("duplicate path option");
    }
    *slot = Some(value.into());
    Ok(())
}
fn help() {
    println!(
        "nui-app-icons generate --input ICON.png --output NEW_DIR [--foreground LOGO.png] [--monochrome MASK.png] [--background RRGGBB] [--name ic_launcher]\nnui-app-icons demo --output NEW_DIR\n\nBuild-time Rust generator: macOS ICNS/iconset + Android legacy/adaptive/themed resources.\nSquare PNG/RGBA, up to 2048px. Recommended source: 1024px. Output must not exist."
    );
}

fn demo_images() -> IconResult<(IconImage, IconImage)> {
    let side = 1024u32;
    let mut icon = vec![0; (side * side * 4) as usize];
    let mut foreground = icon.clone();
    for y in 0..side {
        for x in 0..side {
            let index = ((y * side + x) * 4) as usize;
            let dx = x.abs_diff(x.clamp(220, 803));
            let dy = y.abs_diff(y.clamp(220, 803));
            if dx * dx + dy * dy <= 220 * 220 {
                icon[index..index + 4].copy_from_slice(&[35, 80, 180, 255]);
            }
            let page = (290..734).contains(&x) && (190..834).contains(&y);
            let line = (370..650).contains(&x)
                && ((380..420).contains(&y) || (490..530).contains(&y) || (600..640).contains(&y));
            if page && !line {
                icon[index..index + 4].copy_from_slice(&[245, 249, 255, 255]);
                foreground[index..index + 4].copy_from_slice(&[245, 249, 255, 255]);
            }
        }
    }
    Ok((
        IconImage::from_rgba(side, side, icon)?,
        IconImage::from_rgba(side, side, foreground)?,
    ))
}
