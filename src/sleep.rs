use crate::model::{Error, Result};
use image::{
    DynamicImage, GrayImage, ImageBuffer, ImageDecoder, ImageEncoder, ImageError, ImageFormat,
    Limits, Luma, Pixel, Rgb, RgbImage, Rgba, RgbaImage, imageops,
};
use std::{io::Cursor, sync::LazyLock};

const PIXEL_LIMIT: u64 = 16_000_000;

pub struct SleepImage {
    pub bmp: Vec<u8>,
    pub preview: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn invalid() -> Error {
    Error::new(
        "IMAGE_CONTENT",
        "Use a valid still JPEG, PNG or WebP image up to 16 million pixels",
    )
}

fn decode(mut decoder: impl ImageDecoder) -> Result<DynamicImage> {
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > PIXEL_LIMIT {
        return Err(invalid());
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(160 * 1024 * 1024);
    decoder.set_limits(limits).map_err(|_| invalid())?;
    let orientation = decoder.orientation().map_err(|_| invalid())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn decode_still(input: &[u8]) -> Result<DynamicImage> {
    use image::codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder};
    let input_cursor = Cursor::new(input);
    let bad = |_: ImageError| invalid();
    match image::guess_format(input).map_err(bad)? {
        ImageFormat::Jpeg => decode(JpegDecoder::new(input_cursor).map_err(bad)?),
        ImageFormat::Png => {
            let decoder = PngDecoder::new(input_cursor).map_err(bad)?;
            if decoder.is_apng().map_err(bad)? {
                return Err(invalid());
            }
            decode(decoder)
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(input_cursor).map_err(bad)?;
            if decoder.has_animation() {
                return Err(invalid());
            }
            decode(decoder)
        }
        _ => Err(invalid()),
    }
}

struct Bmp {
    bytes: Vec<u8>,
    offset: usize,
    stride: usize,
    height: usize,
}
impl Bmp {
    fn new(width: u32, height: u32, bits: u16) -> Self {
        let stride = (width as usize * bits as usize).div_ceil(32) * 4;
        let palette = if bits == 2 { 4usize } else { 0 };
        let offset = 54 + palette * 4;
        let length = offset + stride * height as usize;
        let mut bytes = vec![0; length];
        bytes[..2].copy_from_slice(b"BM");
        for (at, value) in [
            (2, length as u32),
            (10, offset as u32),
            (14, 40),
            (18, width),
            (22, height),
            (34, (length - offset) as u32),
            (46, palette as u32),
            (50, palette as u32),
        ] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&bits.to_le_bytes());
        for shade in 0..palette {
            let start = 54 + shade * 4;
            bytes[start..start + 3].fill(shade as u8 * 85);
        }
        Self {
            bytes,
            offset,
            stride,
            height: height as usize,
        }
    }

    fn row(&mut self, y: u32) -> &mut [u8] {
        let start = self.offset + (self.height - y as usize - 1) * self.stride;
        &mut self.bytes[start..start + self.stride]
    }
}

pub fn build(input: &[u8], panel: (u32, u32), cover: bool, landscape: bool) -> Result<SleepImage> {
    let (panel_width, panel_height) = panel;
    let image = flatten(decode_still(input)?);
    let (width, height) = if landscape {
        (panel_height, panel_width)
    } else {
        (panel_width, panel_height)
    };
    let fitted = fit_image(&image, width, height, cover, Rgb([255; 3]));
    let mut preview = Bmp::new(width, height, 24);
    let levels = GrayImage::from_fn(width, height, |x, y| {
        let level = (u16::from(luminance(fitted.get_pixel(x, y).0)) + 42) / 85;
        Luma([level as u8])
    });
    for (y, image_row) in levels.rows().enumerate() {
        let row = preview.row(y as u32);
        for (x, pixel) in image_row.enumerate() {
            row[x * 3..x * 3 + 3].fill(pixel.0[0] * 85);
        }
    }
    let mut bmp = Bmp::new(panel_width, panel_height, 2);
    for y in 0..panel_height {
        let row = bmp.row(y);
        for x in 0..panel_width {
            let (sx, sy) = if landscape {
                (y, panel_width - 1 - x)
            } else {
                (x, y)
            };
            row[x as usize / 4] |= levels.get_pixel(sx, sy).0[0] << (6 - (x % 4) * 2);
        }
    }
    Ok(SleepImage {
        bmp: bmp.bytes,
        preview: preview.bytes,
        width,
        height,
    })
}

fn fit_image<P: Pixel<Subpixel = u8> + 'static>(
    image: &ImageBuffer<P, Vec<u8>>,
    width: u32,
    height: u32,
    cover: bool,
    background: P,
) -> ImageBuffer<P, Vec<u8>> {
    let (src_width, src_height) = image.dimensions();
    let filter = imageops::FilterType::Lanczos3;
    let wider = u64::from(src_width) * u64::from(height) > u64::from(src_height) * u64::from(width);
    if cover {
        // Crop the source first so very long images cannot allocate an oversized resized canvas.
        let (cw, ch) = if wider {
            (
                (u64::from(src_height) * u64::from(width) / u64::from(height)).max(1) as u32,
                src_height,
            )
        } else {
            (
                src_width,
                (u64::from(src_width) * u64::from(height) / u64::from(width)).max(1) as u32,
            )
        };
        imageops::resize(
            &imageops::crop_imm(image, (src_width - cw) / 2, (src_height - ch) / 2, cw, ch)
                .to_image(),
            width,
            height,
            filter,
        )
    } else {
        let (rw, rh) = if wider {
            (
                width,
                (u64::from(src_height) * u64::from(width) / u64::from(src_width)).max(1) as u32,
            )
        } else {
            (
                (u64::from(src_width) * u64::from(height) / u64::from(src_height)).max(1) as u32,
                height,
            )
        };
        let resized = imageops::resize(image, rw, rh, filter);
        let mut canvas = ImageBuffer::from_pixel(width, height, background);
        imageops::replace(
            &mut canvas,
            &resized,
            i64::from((width - rw) / 2),
            i64::from((height - rh) / 2),
        );
        canvas
    }
}

fn flatten(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0.map(u32::from);
        Rgb([r, g, b].map(|c| ((c * a + 255 * (255 - a) + 127) / 255) as u8))
    })
}

fn luminance([r, g, b]: [u8; 3]) -> u8 {
    // Convert sRGB to linear light before computing Rec. 709 luminance.
    static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let v = i as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let y = 0.2126 * LINEAR[r as usize] + 0.7152 * LINEAR[g as usize] + 0.0722 * LINEAR[b as usize];
    let srgb = if y <= 0.0031308 {
        12.92 * y
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round() as u8
}

pub fn overlay(
    input: &[u8],
    panel: (u32, u32),
    cover: bool,
    landscape: bool,
) -> Result<SleepImage> {
    let (panel_width, panel_height) = panel;
    let image = decode_still(input)?.into_rgba8();
    let (width, height) = if landscape {
        (panel_height, panel_width)
    } else {
        (panel_width, panel_height)
    };
    let image = RgbaImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let premultiplied = (u16::from(luminance([r, g, b])) * u16::from(a) + 127) / 255;
        Rgba([
            premultiplied as u8,
            premultiplied as u8,
            premultiplied as u8,
            a,
        ])
    });
    let mut fitted = fit_image(&image, width, height, cover, Rgba([0; 4]));
    let mut has_transparent = false;
    let mut has_visible = false;
    for pixel in fitted.pixels_mut() {
        let a = pixel.0[3];
        has_transparent |= a < 255;
        has_visible |= a >= 8;
        let gray = if a == 0 {
            0
        } else {
            let unpremultiplied = (u16::from(pixel.0[0]) * 255 + u16::from(a) / 2) / u16::from(a);
            ((unpremultiplied.min(255) + 42) / 85 * 85) as u8
        };
        pixel.0[..3].fill(gray);
    }
    if !has_transparent || !has_visible {
        return Err(Error::new(
            "OVERLAY_ALPHA",
            "Use an image with visible art and at least some transparency on the panel",
        ));
    }
    let mut bmp = Bmp::new(panel_width, panel_height, 32);
    for y in 0..panel_height {
        let row = bmp.row(y);
        for x in 0..panel_width {
            let (sx, sy) = if landscape {
                (y, panel_width - 1 - x)
            } else {
                (x, y)
            };
            // Gray RGB channels are equal, so the RGBA bytes also encode BGRA.
            row[(x as usize) * 4..(x as usize + 1) * 4]
                .copy_from_slice(&fitted.get_pixel(sx, sy).0);
        }
    }
    let mut preview = Vec::new();
    image::codecs::png::PngEncoder::new(&mut preview)
        .write_image(
            fitted.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| invalid())?;
    Ok(SleepImage {
        bmp: bmp.bytes,
        preview,
        width,
        height,
    })
}
