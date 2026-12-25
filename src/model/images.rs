//! Prepares pictures for a chat message: large ones are scaled down, and a small preview is made
//! for the chat history.

use std::io::Cursor;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};

use crate::backend::chat::ChatImage;

pub struct PreparedImage {
    pub name: String,
    pub image: ChatImage,
    /// Small data URL shown in the composer and kept in the history.
    pub preview: String,
}

/// Longer sides are scaled down: more pixels cost time and add nothing for the reader.
const MAX_SIDE: u32 = 1568;
const MAX_BYTES: usize = 3 * 1024 * 1024;
const PREVIEW_SIDE: u32 = 240;
const JPEG: &str = "image/jpeg";
/// Guards against files that unpack into gigabytes.
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

fn fit(image: &DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) <= side {
        image.clone()
    } else {
        image.resize(side, side, FilterType::CatmullRom)
    }
}

/// JPEG has no transparency; it is laid over white.
fn jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgba = image.to_rgba8();
    let flat = RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0.map(u32::from);
        image::Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a)) / 255) as u8))
    });
    let mut bytes = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
    flat.write_with_encoder(encoder)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn preview(image: &DynamicImage) -> Result<String, String> {
    let bytes = jpeg(&fit(image, PREVIEW_SIDE), 80)?;
    Ok(format!(
        "data:{JPEG};base64,{}",
        BASE64_STANDARD.encode(bytes)
    ))
}

fn prepared(
    name: String,
    media_type: &str,
    bytes: &[u8],
    image: &DynamicImage,
) -> Result<PreparedImage, String> {
    let data = BASE64_STANDARD.encode(bytes);
    let image_data = ChatImage {
        media_type: media_type.into(),
        data,
    };
    Ok(PreparedImage {
        name,
        image: image_data,
        preview: preview(image)?,
    })
}

/// From pixels, as pasted from the clipboard.
pub fn from_pixels(name: String, image: DynamicImage) -> Result<PreparedImage, String> {
    let image = fit(&image, MAX_SIDE);
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    // Screenshots keep their sharp text as PNG unless that makes them too heavy.
    if png.len() > MAX_BYTES {
        return prepared(name, JPEG, &jpeg(&image, 90)?, &image);
    }
    prepared(name, "image/png", &png, &image)
}

/// From the content of a file. Sent as is when its type and size allow.
pub fn from_file(name: String, bytes: &[u8]) -> Result<PreparedImage, String> {
    let not_an_image = tr!(
        "файл не является изображением, которое можно показать",
        "the file is not an image that can be shown"
    );
    if bytes.len() > MAX_FILE_BYTES {
        return Err(tr!("файл слишком большой", "the file is too large").into());
    }
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let reader = reader.map_err(|e| e.to_string())?;
    let media_type = match reader.format() {
        Some(ImageFormat::Png) => Some("image/png"),
        Some(ImageFormat::Jpeg) => Some(JPEG),
        Some(ImageFormat::Gif) => Some("image/gif"),
        Some(ImageFormat::WebP) => Some("image/webp"),
        _ => None,
    };
    let mut decoder = reader.into_decoder().map_err(|_| not_an_image)?;
    // Photos are often stored sideways with a note on how to turn them.
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| not_an_image)?;
    image.apply_orientation(orientation);
    match media_type {
        Some(media_type)
            if bytes.len() <= MAX_BYTES && image.width().max(image.height()) <= MAX_SIDE =>
        {
            prepared(name, media_type, bytes, &image)
        }
        _ => from_pixels(name, image),
    }
}

/// Decodes a preview made by this module.
pub fn decode_preview(data_url: &str) -> Option<DynamicImage> {
    let (_, data) = data_url.split_once(";base64,")?;
    image::load_from_memory(&BASE64_STANDARD.decode(data).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = DynamicImage::new_rgba8(width, height);
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn sends_small_files_as_they_are() {
        let bytes = png(300, 100);
        let result = from_file("a.png".into(), &bytes).unwrap();
        assert_eq!(result.image.media_type, "image/png");
        assert_eq!(BASE64_STANDARD.decode(&result.image.data).unwrap(), bytes);
        let preview = decode_preview(&result.preview).unwrap();
        assert_eq!((preview.width(), preview.height()), (240, 80));
        // What was transparent is white, not black.
        assert_eq!(preview.to_rgb8().get_pixel(5, 5).0, [255, 255, 255]);
    }

    #[test]
    fn scales_large_ones_down_and_converts_other_formats() {
        let result = from_file("a.png".into(), &png(3136, 100)).unwrap();
        let sent = image::load_from_memory(&BASE64_STANDARD.decode(&result.image.data).unwrap());
        assert_eq!(
            (sent.as_ref().unwrap().width(), sent.unwrap().height()),
            (1568, 50)
        );

        let mut bmp = Vec::new();
        DynamicImage::new_rgb8(4, 4)
            .write_to(&mut Cursor::new(&mut bmp), ImageFormat::Bmp)
            .unwrap();
        assert_eq!(
            from_file("a.bmp".into(), &bmp).unwrap().image.media_type,
            "image/png"
        );
    }

    #[test]
    fn rejects_what_is_not_a_picture() {
        assert!(from_file("a.png".into(), b"hello").is_err());
        assert!(from_file("a.png".into(), &png(10, 10)[..30]).is_err());
        assert!(decode_preview("data:image/png;base64,xx").is_none());
    }
}
