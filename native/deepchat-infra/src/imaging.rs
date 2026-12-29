use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{
    ColorType, DynamicImage, GenericImageView, ImageEncoder, ImageFormat, Rgba, RgbaImage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Cursor;

pub const OCR_MAX_DECODED_PIXELS: u64 = 50_000_000;
pub const OCR_MAX_IMAGE_SIDE: u32 = 16_384;
pub const OCR_MAX_NORMALIZED_SIDE: u32 = 4_096;
pub const OCR_BOUNDED_STRATEGY_THRESHOLD: u32 = 1_600;
pub const OCR_PREPROCESSING_REVISION: &str = "rust-image-png-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageMetadata {
    pub width: u32,
    pub height: u32,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreprocessedImageResult {
    pub encoded_base64: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub strategy: String,
    pub preprocessing_revision: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkTexts {
    pub brand: Option<String>,
    pub time: Option<String>,
    pub tip: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkOptions {
    #[serde(default)]
    pub is_dark: bool,
    pub version: Option<String>,
    #[serde(default)]
    pub texts: WatermarkTexts,
}

pub fn sniff_ocr_mime(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.is_empty() {
        return Err("empty_input: OCR input is empty".into());
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Ok("image/jpeg");
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Ok("image/png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2a, 0x00])
        || bytes.starts_with(&[0x4d, 0x4d, 0x00, 0x2a])
        || bytes.starts_with(&[0x49, 0x49, 0x2b, 0x00])
        || bytes.starts_with(&[0x4d, 0x4d, 0x00, 0x2b])
    {
        return Ok("image/tiff");
    }
    if bytes.starts_with(b"BM") {
        return Ok("image/bmp");
    }
    Err("unsupported_format: Unsupported OCR image format".into())
}

fn format_name(fmt: ImageFormat) -> &'static str {
    match fmt {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Gif => "gif",
        ImageFormat::WebP => "webp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Ico => "ico",
        _ => "unknown",
    }
}

pub fn read_metadata(bytes: &[u8]) -> Result<ImageMetadata, String> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("failed to probe image format: {e}"))?;
    let fmt = reader
        .format()
        .ok_or_else(|| "unable to detect image format".to_string())?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| format!("failed to read image dimensions: {e}"))?;
    Ok(ImageMetadata {
        width,
        height,
        format: format_name(fmt).to_string(),
    })
}

fn flatten_on_white(img: &DynamicImage) -> image::RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u32;
        let inv = 255 - a;
        let r = ((px[0] as u32 * a + 255 * inv) / 255) as u8;
        let g = ((px[1] as u32 * a + 255 * inv) / 255) as u8;
        let b = ((px[2] as u32 * a + 255 * inv) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    rgb
}

fn encode_jpeg(rgb: &image::RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    enc.encode(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8.into(),
    )
    .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(out)
}

fn encode_png_rgb(rgb: &image::RgbImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = PngEncoder::new(&mut out);
    enc.write_image(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ColorType::Rgb8.into(),
    )
    .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

fn encode_png_rgba(rgba: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = PngEncoder::new(&mut out);
    enc.write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        ColorType::Rgba8.into(),
    )
    .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

pub fn resize_jpeg(
    bytes: &[u8],
    max_width: u32,
    max_height: u32,
    quality: u8,
) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("image decode failed: {e}"))?;
    let (w, h) = img.dimensions();
    let resized = if w > max_width || h > max_height {
        img.resize(max_width.max(1), max_height.max(1), FilterType::Lanczos3)
    } else {
        img
    };
    let (rw, rh) = resized.dimensions();
    let rgb = flatten_on_white(&resized);
    let jpeg = encode_jpeg(&rgb, quality)?;
    Ok((jpeg, rw, rh))
}

pub(crate) struct PreprocessedImageMeta {
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub strategy: String,
}

pub(crate) fn preprocess_ocr_image_raw(
    bytes: &[u8],
) -> Result<(Vec<u8>, PreprocessedImageMeta), String> {
    let mime = sniff_ocr_mime(bytes)?;
    let meta = read_metadata(bytes)?;
    if meta.width == 0 || meta.height == 0 {
        return Err("invalid_image_dimensions: OCR image dimensions are invalid".into());
    }
    if meta.width > OCR_MAX_IMAGE_SIDE
        || meta.height > OCR_MAX_IMAGE_SIDE
        || (meta.width as u64) * (meta.height as u64) > OCR_MAX_DECODED_PIXELS
    {
        return Err(
            "image_dimensions_exceeded: OCR image exceeds the decoded dimension limit".into(),
        );
    }

    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("decode_failed: OCR image decoding failed: {e}"))?;
    let resized = if img.width() > OCR_MAX_NORMALIZED_SIDE || img.height() > OCR_MAX_NORMALIZED_SIDE
    {
        img.resize(
            OCR_MAX_NORMALIZED_SIDE,
            OCR_MAX_NORMALIZED_SIDE,
            FilterType::Lanczos3,
        )
    } else {
        img
    };
    let (w, h) = resized.dimensions();
    let rgb = flatten_on_white(&resized);
    let png = encode_png_rgb(&rgb)?;
    let longest = w.max(h);
    let strategy = if longest <= OCR_BOUNDED_STRATEGY_THRESHOLD {
        "bounded-960"
    } else {
        "tiled-v1"
    };
    let result = PreprocessedImageMeta {
        mime_type: mime.to_string(),
        width: w,
        height: h,
        strategy: strategy.to_string(),
    };
    Ok((png, result))
}

pub fn preprocess_ocr_image(bytes: &[u8]) -> Result<(Vec<u8>, PreprocessedImageResult), String> {
    let (png, meta) = preprocess_ocr_image_raw(bytes)?;
    let result = PreprocessedImageResult {
        encoded_base64: BASE64.encode(&png),
        mime_type: meta.mime_type,
        width: meta.width,
        height: meta.height,
        strategy: meta.strategy,
        preprocessing_revision: OCR_PREPROCESSING_REVISION.to_string(),
    };
    Ok((png, result))
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn build_watermark_svg(width: u32, options: &WatermarkOptions) -> String {
    let border_height = 80u32;
    let x_pad = 40u32;
    let upper_y = 32u32;
    let lower_y = 56u32;
    let brand = xml_escape(options.texts.brand.as_deref().unwrap_or("DeepChat"));
    let version = xml_escape(&format!(
        "v{}",
        options.version.as_deref().unwrap_or("1.2.1")
    ));
    let tip = xml_escape(
        options
            .texts
            .tip
            .as_deref()
            .unwrap_or("Generated by DeepChat"),
    );
    let time_line = {
        let mut parts = Vec::new();
        if let Some(p) = options.texts.provider.as_deref().filter(|s| !s.is_empty()) {
            parts.push(p.to_string());
        }
        if let Some(m) = options.texts.model.as_deref().filter(|s| !s.is_empty()) {
            parts.push(m.to_string());
        }
        if let Some(t) = options.texts.time.as_deref().filter(|s| !s.is_empty()) {
            parts.push(t.to_string());
        }
        xml_escape(&parts.join(" · "))
    };

    let bg = if options.is_dark {
        "rgba(0,0,0,0.85)"
    } else {
        "rgba(255,255,255,0.9)"
    };
    let fg = if options.is_dark {
        "rgba(255,255,255,0.92)"
    } else {
        "rgba(0,0,0,0.9)"
    };
    let line = if options.is_dark {
        "rgba(200,200,200,0.5)"
    } else {
        "rgba(50,50,50,0.5)"
    };

    format!(
        r#"<svg width="{width}" height="{border_height}" xmlns="http://www.w3.org/2000/svg">
  <rect width="{width}" height="{border_height}" fill="{bg}"/>
  <rect x="0" y="0" width="{width}" height="1" fill="{line}"/>
  <text x="{x_pad}" y="{upper_y}" font-family="sans-serif" font-size="16" fill="{fg}">{time_line}</text>
  <text x="{x_pad}" y="{lower_y}" font-family="sans-serif" font-size="16" fill="{fg}">{tip}</text>
  <text x="{}" y="{upper_y}" font-family="sans-serif" font-size="26" font-weight="bold" text-anchor="end" fill="{fg}">{brand}</text>
  <text x="{}" y="{lower_y}" font-family="sans-serif" font-size="16" text-anchor="end" fill="{fg}">{version}</text>
</svg>"#,
        width.saturating_sub(x_pad),
        width.saturating_sub(x_pad)
    )
}

fn render_svg_rgba(svg: &str, width: u32, height: u32) -> Result<RgbaImage, String> {
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree =
        resvg::usvg::Tree::from_str(svg, &opt).map_err(|e| format!("SVG parse failed: {e}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width.max(1), height.max(1))
        .ok_or_else(|| "failed to allocate SVG pixmap".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    // Convert premultiplied RGBA to straight RGBA
    let mut rgba = RgbaImage::new(width.max(1), height.max(1));
    for (idx, px) in pixmap.pixels().iter().enumerate() {
        let x = (idx as u32) % width.max(1);
        let y = (idx as u32) / width.max(1);
        let c = px.demultiply();
        rgba.put_pixel(x, y, Rgba([c.red(), c.green(), c.blue(), c.alpha()]));
    }
    Ok(rgba)
}

pub fn add_watermark(bytes: &[u8], options: &WatermarkOptions) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("failed to decode image for watermark: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let border_height = 80u32;
    let svg = build_watermark_svg(w, options);
    let footer = render_svg_rgba(&svg, w, border_height)?;

    let mut canvas = RgbaImage::from_pixel(w, h + border_height, Rgba([255, 255, 255, 255]));
    image::imageops::overlay(&mut canvas, &img, 0, 0);
    image::imageops::overlay(&mut canvas, &footer, 0, h as i64);
    encode_png_rgba(&canvas)
}

pub fn stitch_vertical(buffers: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    if buffers.is_empty() {
        return Err("No images to stitch".into());
    }
    if buffers.len() == 1 {
        return Ok(buffers[0].clone());
    }
    let mut decoded = Vec::with_capacity(buffers.len());
    let mut max_w = 0u32;
    let mut total_h = 0u32;
    for buf in buffers {
        let img = image::load_from_memory(buf)
            .map_err(|e| format!("failed decoding stitch segment: {e}"))?
            .to_rgba8();
        max_w = max_w.max(img.width());
        total_h = total_h.saturating_add(img.height());
        decoded.push(img);
    }
    let mut canvas =
        RgbaImage::from_pixel(max_w.max(1), total_h.max(1), Rgba([255, 255, 255, 255]));
    let mut cur_y = 0i64;
    for img in decoded {
        let left = ((max_w - img.width()) / 2) as i64;
        image::imageops::overlay(&mut canvas, &img, left, cur_y);
        cur_y += img.height() as i64;
    }
    encode_png_rgba(&canvas)
}

fn load_input_bytes(params: &Value) -> Result<Vec<u8>, String> {
    if let Some(b64) = params.get("base64").and_then(Value::as_str) {
        return BASE64
            .decode(b64)
            .map_err(|e| format!("invalid base64 image payload: {e}"));
    }
    if let Some(file_path) = params.get("filePath").and_then(Value::as_str) {
        return std::fs::read(file_path)
            .map_err(|e| format!("failed to read image file {file_path}: {e}"));
    }
    Err("image request requires base64 or filePath".into())
}

pub fn handle_rpc(method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "image.metadata" => {
            let bytes = load_input_bytes(params)?;
            let meta = read_metadata(&bytes)?;
            serde_json::to_value(meta).map_err(|e| e.to_string())
        }
        "image.thumbnail" => {
            let bytes = load_input_bytes(params)?;
            let max_w = params
                .get("maxWidth")
                .or_else(|| params.get("maxSide"))
                .and_then(Value::as_u64)
                .unwrap_or(256) as u32;
            let max_h = params
                .get("maxHeight")
                .or_else(|| params.get("maxSide"))
                .and_then(Value::as_u64)
                .unwrap_or(max_w as u64) as u32;
            let quality = params.get("quality").and_then(Value::as_u64).unwrap_or(70) as u8;
            let (jpeg, width, height) = resize_jpeg(&bytes, max_w, max_h, quality)?;
            Ok(json!({
                "base64": BASE64.encode(&jpeg),
                "dataUrl": format!("data:image/jpeg;base64,{}", BASE64.encode(&jpeg)),
                "width": width,
                "height": height,
            }))
        }
        "image.preprocessOcr" => {
            let bytes = load_input_bytes(params)?;
            let (_, result) = preprocess_ocr_image(&bytes)?;
            serde_json::to_value(result).map_err(|e| e.to_string())
        }
        "image.watermark" => {
            let bytes = load_input_bytes(params)?;
            let options: WatermarkOptions = params
                .get("options")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| format!("invalid watermark options: {e}"))?
                .unwrap_or_default();
            let png = add_watermark(&bytes, &options)?;
            Ok(json!({ "base64": BASE64.encode(&png) }))
        }
        "image.stitchVertical" => {
            let items = params
                .get("imagesBase64")
                .and_then(Value::as_array)
                .ok_or_else(|| "image.stitchVertical requires imagesBase64".to_string())?;
            let mut buffers = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| "imagesBase64 entries must be strings".to_string())?;
                buffers.push(
                    BASE64
                        .decode(s)
                        .map_err(|e| format!("invalid base64 segment: {e}"))?,
                );
            }
            let png = stitch_vertical(&buffers)?;
            Ok(json!({ "base64": BASE64.encode(&png) }))
        }
        "image.previewFrame" => {
            let bytes = load_input_bytes(params)?;
            let max_w = params
                .get("maxWidth")
                .and_then(Value::as_u64)
                .unwrap_or(480) as u32;
            let max_h = params
                .get("maxHeight")
                .and_then(Value::as_u64)
                .unwrap_or(300) as u32;
            let quality = params.get("quality").and_then(Value::as_u64).unwrap_or(72) as u8;
            let (jpeg, width, height) = resize_jpeg(&bytes, max_w, max_h, quality)?;
            Ok(json!({
                "base64": BASE64.encode(&jpeg),
                "width": width,
                "height": height,
            }))
        }
        _ => Err(format!("unsupported image method: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, Rgba([40, 120, 220, 200]));
        encode_png_rgba(&img).unwrap()
    }

    #[test]
    fn metadata_thumbnail_preprocess_watermark_and_stitch() {
        let png = sample_png(600, 300);
        let meta = read_metadata(&png).unwrap();
        assert_eq!(
            (meta.width, meta.height, meta.format.as_str()),
            (600, 300, "png")
        );

        let (jpeg, tw, th) = resize_jpeg(&png, 256, 256, 70).unwrap();
        assert!(tw <= 256 && th <= 256);
        assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));

        let (ocr_png, pre) = preprocess_ocr_image(&png).unwrap();
        assert_eq!(pre.mime_type, "image/png");
        assert_eq!(pre.strategy, "bounded-960");
        assert!(ocr_png.starts_with(&[0x89, 0x50, 0x4e, 0x47]));

        let watermarked = add_watermark(
            &png,
            &WatermarkOptions {
                is_dark: true,
                version: Some("1.2.1".into()),
                texts: WatermarkTexts {
                    brand: Some("DeepChat".into()),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        let wm_meta = read_metadata(&watermarked).unwrap();
        assert_eq!((wm_meta.width, wm_meta.height), (600, 380));

        let stitched = stitch_vertical(&[sample_png(100, 50), sample_png(120, 40)]).unwrap();
        let st_meta = read_metadata(&stitched).unwrap();
        assert_eq!((st_meta.width, st_meta.height), (120, 90));
    }
}
