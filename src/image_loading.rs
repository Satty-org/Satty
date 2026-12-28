//! Decodes images through gdk-pixbuf, falling back to the `image` crate
//! for formats the system has no gdk-pixbuf loader for (e.g. webp).

use crate::START_TIME;
use crate::configuration::{APP_CONFIG, Input};
use crate::generate_profile_output;
use crate::logging::{LogLevel, log};
use anyhow::{Context, Result, anyhow};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};
use relm4::gtk::gdk_pixbuf::{Colorspace, Pixbuf, PixbufLoader};
use relm4::gtk::glib::Bytes;
use relm4::gtk::prelude::*;
use std::io::{Cursor, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::{fs, io};

/// Mime types the fallback decoder supports on top of the gdk-pixbuf formats.
pub const FALLBACK_MIME_TYPES: &[&str] = &["image/webp"];

pub fn rgba_image_from_bytes(bytes: &[u8]) -> Result<image::RgbaImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image.to_rgba8())
}

pub fn pixbuf_from_file(path: &Path) -> Result<Pixbuf> {
    let bytes = fs::read(path).with_context(|| format!("couldn't read file {}", path.display()))?;
    pixbuf_from_bytes(&bytes)
}

pub fn pixbuf_from_bytes(bytes: &[u8]) -> Result<Pixbuf> {
    gdk_pixbuf_from_bytes(bytes).or_else(|error| {
        // on a double failure report the gdk-pixbuf error, it covers far
        // more formats than the fallback
        log(
            "attempt image load via image crate fallback",
            LogLevel::Trace,
        );
        let image = rgba_image_from_bytes(bytes).map_err(|_| error)?;
        Ok(pixbuf_from_rgba_image(image))
    })
}

fn gdk_pixbuf_from_bytes(bytes: &[u8]) -> Result<Pixbuf> {
    let loader = PixbufLoader::new();
    let write_result = loader.write(bytes);
    // close even a failed loader, dropping an open one makes gdk-pixbuf warn
    let close_result = loader.close();
    write_result?;
    close_result?;
    loader
        .pixbuf()
        .ok_or(anyhow!("Conversion to Pixbuf failed"))
        .map(|pixbuf| pixbuf.apply_embedded_orientation().unwrap_or(pixbuf))
}

fn pixbuf_from_rgba_image(image: image::RgbaImage) -> Pixbuf {
    let (width, height) = image.dimensions();
    Pixbuf::from_bytes(
        &Bytes::from_owned(image.into_raw()),
        Colorspace::Rgb,
        true,
        8,
        width as i32,
        height as i32,
        width as i32 * 4,
    )
}

pub(crate) fn load_image() -> Result<Option<Pixbuf>> {
    // load app config
    let config = APP_CONFIG.read();

    generate_profile_output!("loading image");
    // load input image
    let image = match config.input() {
        Some(Input::Stdin) => {
            let mut buf = Vec::<u8>::new();
            io::stdin().lock().read_to_end(&mut buf)?;
            if buf.is_empty() {
                log("no image received on stdin, exiting", LogLevel::Error);
                return Ok(None);
            }
            pixbuf_from_bytes(&buf).context("couldn't load image from stdin")?
        }
        Some(Input::ClipboardCommand(paste_command)) => {
            let mut buf = Vec::<u8>::new();
            let mut child = Command::new("sh")
                .arg("-c")
                .arg(paste_command)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?;

            child.stdout.take().unwrap().read_to_end(&mut buf)?;
            pixbuf_from_bytes(&buf)
                .context(format!("couldn't load image from {:?}", paste_command))?
        }
        Some(Input::File(input_filename)) => {
            pixbuf_from_file(Path::new(input_filename)).context("couldn't load image")?
        }
        None => {
            anyhow::bail!("no input provided");
        }
    };
    generate_profile_output!("image loaded");
    Ok(Some(image))
}

#[cfg(test)]
mod tests {
    use super::*;

    // a 2x2 solid green lossless webp
    const WEBP_2X2_GREEN: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x1c, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0xd0, 0xff, 0x88, 0xfe,
        0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    #[test]
    fn decodes_webp() {
        let pixbuf = pixbuf_from_bytes(WEBP_2X2_GREEN).unwrap();
        assert_eq!((pixbuf.width(), pixbuf.height()), (2, 2));
        let pixels = unsafe { pixbuf.pixels() };
        assert_eq!(&pixels[..3], &[0x00, 0xff, 0x00]);
    }

    #[test]
    fn decodes_gdk_pixbuf_formats() {
        let pixbuf = Pixbuf::new(Colorspace::Rgb, false, 8, 2, 2).unwrap();
        pixbuf.fill(0xff0000ff);
        let png = pixbuf.save_to_bufferv("png", &[]).unwrap();

        let decoded = pixbuf_from_bytes(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (2, 2));
        let pixels = unsafe { decoded.pixels() };
        assert_eq!(&pixels[..3], &[0xff, 0x00, 0x00]);
    }

    #[test]
    fn rejects_data_that_is_not_an_image() {
        assert!(pixbuf_from_bytes(b"not an image").is_err());
    }
}
