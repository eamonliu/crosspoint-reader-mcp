use image::{
    DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, Limits,
    codecs::jpeg::JpegEncoder, imageops,
};
use std::io::Cursor;

pub(super) const JPEG_QUALITY: u8 = 85;

pub(super) fn convert(bytes: &[u8], bounds: (u32, u32)) -> image::ImageResult<Vec<u8>> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let format = reader.format();
    if !matches!(
        format,
        Some(
            ImageFormat::Jpeg
                | ImageFormat::Png
                | ImageFormat::Gif
                | ImageFormat::WebP
                | ImageFormat::Bmp
        )
    ) {
        return Err(image::ImageError::Unsupported(
            image::error::UnsupportedError::from_format_and_kind(
                format.map_or(image::error::ImageFormatHint::Unknown, Into::into),
                image::error::UnsupportedErrorKind::GenericFeature("EPUB raster image".into()),
            ),
        ));
    }
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 32_000_000 {
        return Err(image::ImageError::Limits(
            image::error::LimitError::from_kind(image::error::LimitErrorKind::DimensionError),
        ));
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut source = DynamicImage::from_decoder(decoder)?;
    source.apply_orientation(orientation);
    let source = source.into_rgba8();
    let gray = GrayImage::from_fn(source.width(), source.height(), |x, y| {
        let [red, green, blue, alpha] = source.get_pixel(x, y).0.map(u32::from);
        let luma = (299 * red + 587 * green + 114 * blue + 500) / 1000;
        image::Luma([((luma * alpha + 255 * (255 - alpha) + 127) / 255) as u8])
    });
    let scale = (f64::from(bounds.0) / f64::from(gray.width()))
        .min(f64::from(bounds.1) / f64::from(gray.height()));
    let gray = if scale < 1.0 {
        let fit = |side| ((f64::from(side) * scale).round() as u32).max(1);
        imageops::resize(
            &gray,
            fit(gray.width()),
            fit(gray.height()),
            imageops::FilterType::Lanczos3,
        )
    } else {
        gray
    };
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, JPEG_QUALITY).encode_image(&gray)?;
    Ok(output)
}
