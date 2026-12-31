use base64::Engine;
use dim_agent_types::{ImageSource, ImageSourceType, ModelProtocol};
#[cfg(feature = "media")]
use image::{
    AnimationDecoder, DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Rgb,
    RgbImage, codecs::jpeg::JpegEncoder, imageops::FilterType, metadata::Orientation,
};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
#[cfg(feature = "media")]
use std::io::{BufRead, Cursor, Read, Seek, SeekFrom};
#[cfg(not(feature = "media"))]
use std::io::{BufRead, Read, Seek};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use std::{fs::OpenOptions, path::Path};
use tokio_util::sync::CancellationToken;

const UNSENDABLE: &str = "[Image omitted: the image cannot be sent to this model.]";

pub const MISSING_STORED_FILE: &str = "[Image omitted: the stored file is missing.]";

const GEMINI_IMAGE_FORMATS: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/heic",
    "image/heif",
];

const XAI_IMAGE_FORMATS: [&str; 2] = ["image/png", "image/jpeg"];

pub(crate) const REQUEST_IMAGE_FORMATS: [&str; 4] =
    ["image/png", "image/jpeg", "image/webp", "image/gif"];

#[derive(Clone, Copy, Default)]
pub struct ImageDestination<'a> {
    pub protocol: Option<ModelProtocol>,
    pub preset: Option<&'a str>,
}

pub fn takes_image_format(
    protocol: Option<ModelProtocol>,
    preset: Option<&str>,
    media_type: &str,
) -> bool {
    match (protocol, preset) {
        (Some(ModelProtocol::Gemini), _) => GEMINI_IMAGE_FORMATS.contains(&media_type),
        (Some(ModelProtocol::Xai | ModelProtocol::XaiResponses), _)
        | (Some(ModelProtocol::OpenaiCompatible), Some("xai")) => {
            XAI_IMAGE_FORMATS.contains(&media_type)
        }
        _ => REQUEST_IMAGE_FORMATS.contains(&media_type),
    }
}

pub fn image_reference(source: &ImageSource) -> Option<String> {
    if source.source_type != ImageSourceType::Base64
        || !REQUEST_IMAGE_FORMATS.contains(&source.media_type.as_str())
    {
        return None;
    }
    let data = source.data.as_deref().filter(|data| !data.is_empty())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let digest = format!("{:x}", Sha256::digest(bytes));
    Some(format!("img:{}", &digest[..16]))
}

pub fn image_reference_or_placeholder(source: &ImageSource) -> String {
    image_reference(source).unwrap_or_else(|| UNSENDABLE.into())
}

pub(crate) const REQUEST_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ImageBudgetError {
    #[error("The model accepts at most {0} images per request. Send fewer images at a time.")]
    CountLimit(usize),
    #[error(
        "Model request images exceed the {0}-byte encoded limit. Send fewer or smaller images at a time."
    )]
    EncodedByteLimit(usize),
}

pub struct RequestImageBudget {
    count: usize,
    bytes: usize,
    max_count: usize,
    max_bytes: usize,
}

impl RequestImageBudget {
    pub fn new(limits: Option<dim_agent_types::ModelInputLimits>) -> Self {
        let limits = limits.unwrap_or_default();
        Self {
            count: 0,
            bytes: 0,
            max_count: limits.max_images.map_or(usize::MAX, |n| n.get() as usize),
            max_bytes: limits.max_request_bytes.map_or(REQUEST_IMAGE_BYTES, |n| {
                REQUEST_IMAGE_BYTES.min(n.get() as usize)
            }),
        }
    }

    pub fn check_submission(
        mut self,
        files: &[(&str, u64)],
        destination: ImageDestination<'_>,
    ) -> Result<(), ImageBudgetError> {
        for &(media_type, raw_bytes) in files {
            if raw_bytes > 0
                && takes_image_format(destination.protocol, destination.preset, media_type)
            {
                self.include(base64_len(raw_bytes) as usize)?;
            }
        }
        Ok(())
    }

    pub fn include(&mut self, encoded: usize) -> Result<(), ImageBudgetError> {
        if self.count == self.max_count {
            return Err(ImageBudgetError::CountLimit(self.max_count));
        }
        if encoded > self.max_bytes - self.bytes {
            return Err(ImageBudgetError::EncodedByteLimit(self.max_bytes));
        }
        self.bytes += encoded;
        self.count += 1;
        Ok(())
    }
}

pub const MAX_EDGE: u32 = 2048;
pub const MAX_BASE64_BYTES: u64 = 5_000_000;
pub const MAX_PIXELS: u64 = 100_000_000;
pub const MAX_DECODE_BYTES: u64 = MAX_PIXELS * 8;
pub const DEFAULT_DECODE_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_SMALL_IMAGE_RESERVE_BYTES: u64 = 32 * 1024 * 1024;
pub const SMALL_IMAGE_MAX_DECODE_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(feature = "media")]
const JPEG_QUALITY: u8 = 85;
const SNIFF_BYTES: usize = 16;
const POLL_WAIT_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    WebP,
    Gif,
    Tiff,
}

impl ImageKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
            Self::Gif => "GIF",
            Self::Tiff => "TIFF",
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::WebP => "image/webp",
            Self::Gif => "image/gif",
            Self::Tiff => "image/tiff",
        }
    }

    #[cfg(feature = "media")]
    fn format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::WebP => ImageFormat::WebP,
            Self::Gif => ImageFormat::Gif,
            Self::Tiff => ImageFormat::Tiff,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

impl ImageSize {
    pub fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sniffed {
    Image(ImageKind),
    Unsupported(&'static str),
}

pub fn sniff(bytes: &[u8]) -> Option<Sniffed> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(Sniffed::Image(ImageKind::Png));
    }
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        return Some(Sniffed::Image(ImageKind::Jpeg));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(Sniffed::Image(ImageKind::Gif));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(Sniffed::Image(ImageKind::WebP));
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some(match &bytes[8..12] {
            b"avif" | b"avis" => Sniffed::Unsupported("AVIF"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs" => {
                Sniffed::Unsupported("HEIC/HEIF")
            }
            b"mif1" | b"msf1" => Sniffed::Unsupported("HEIF/AVIF"),
            _ => return None,
        });
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaledImage {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    pub kind: ImageKind,
    pub original: ImageSize,
    pub sent: ImageSize,
    pub scaled: bool,
    pub animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageRefusal {
    NotAnImage,
    UnsupportedFormat(&'static str),
    TooManyPixels(ImageSize),
    Invalid { kind: ImageKind, reason: String },
    Cancelled,
}

pub fn estimated_decode_bytes(size: ImageSize) -> u64 {
    size.pixels().saturating_mul(8).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecodeLaneKind {
    Large,
    Small,
}

#[derive(Debug)]
struct DecodeLane {
    capacity_bytes: u64,
    used_bytes: u64,
    waiters: VecDeque<u64>,
    next_waiter: u64,
}

impl DecodeLane {
    fn new(capacity_bytes: u64) -> Self {
        Self {
            capacity_bytes,
            used_bytes: 0,
            waiters: VecDeque::new(),
            next_waiter: 0,
        }
    }

    fn enqueue(&mut self) -> u64 {
        let ticket = self.next_waiter;
        self.next_waiter = self.next_waiter.wrapping_add(1);
        self.waiters.push_back(ticket);
        ticket
    }

    fn remove(&mut self, ticket: u64) {
        if let Some(position) = self.waiters.iter().position(|queued| *queued == ticket) {
            self.waiters.remove(position);
        }
    }
}

#[derive(Debug)]
struct DecodeBudgetState {
    large: DecodeLane,
    small: DecodeLane,
}

impl DecodeBudgetState {
    fn lane_mut(&mut self, kind: DecodeLaneKind) -> &mut DecodeLane {
        match kind {
            DecodeLaneKind::Large => &mut self.large,
            DecodeLaneKind::Small => &mut self.small,
        }
    }
}

#[derive(Debug)]
struct DecodeBudgetInner {
    state: Mutex<DecodeBudgetState>,
    changed: Condvar,
    total_capacity_bytes: u64,
    large_capacity_bytes: u64,
    small_capacity_bytes: u64,
    small_threshold_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ImageDecodeBudget {
    inner: Arc<DecodeBudgetInner>,
}

impl Default for ImageDecodeBudget {
    fn default() -> Self {
        Self::new(
            DEFAULT_DECODE_BUDGET_BYTES,
            DEFAULT_SMALL_IMAGE_RESERVE_BYTES,
        )
    }
}

impl ImageDecodeBudget {
    pub fn new(total_bytes: u64, small_reserve_bytes: u64) -> Self {
        let total_capacity_bytes = total_bytes.max(1);
        let small_capacity_bytes = small_reserve_bytes.min(total_capacity_bytes.saturating_sub(1));
        let large_capacity_bytes = total_capacity_bytes - small_capacity_bytes;
        let small_threshold_bytes = SMALL_IMAGE_MAX_DECODE_BYTES.min(small_capacity_bytes);
        Self {
            inner: Arc::new(DecodeBudgetInner {
                state: Mutex::new(DecodeBudgetState {
                    large: DecodeLane::new(large_capacity_bytes),
                    small: DecodeLane::new(small_capacity_bytes),
                }),
                changed: Condvar::new(),
                total_capacity_bytes,
                large_capacity_bytes,
                small_capacity_bytes,
                small_threshold_bytes,
            }),
        }
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.inner.total_capacity_bytes
    }

    pub fn large_capacity_bytes(&self) -> u64 {
        self.inner.large_capacity_bytes
    }

    pub fn small_capacity_bytes(&self) -> u64 {
        self.inner.small_capacity_bytes
    }

    pub fn used_bytes(&self) -> u64 {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.large.used_bytes + state.small.used_bytes
    }

    pub fn large_used_bytes(&self) -> u64 {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.large.used_bytes
    }

    pub fn small_used_bytes(&self) -> u64 {
        let state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.small.used_bytes
    }

    pub fn reserve(
        &self,
        estimated_bytes: u64,
        cancel: &CancellationToken,
    ) -> Result<ImageDecodePermit, ImageRefusal> {
        if cancel.is_cancelled() {
            return Err(ImageRefusal::Cancelled);
        }
        let (lane_kind, charge_bytes) = if self.inner.small_capacity_bytes > 0
            && estimated_bytes <= self.inner.small_threshold_bytes
        {
            (DecodeLaneKind::Small, estimated_bytes.max(1))
        } else {
            (
                DecodeLaneKind::Large,
                estimated_bytes.clamp(1, self.inner.large_capacity_bytes),
            )
        };
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if cancel.is_cancelled() {
            return Err(ImageRefusal::Cancelled);
        }
        let lane = state.lane_mut(lane_kind);
        if lane.waiters.is_empty() && lane.used_bytes + charge_bytes <= lane.capacity_bytes {
            lane.used_bytes += charge_bytes;
            return Ok(ImageDecodePermit {
                inner: self.inner.clone(),
                lane: lane_kind,
                charged_bytes: charge_bytes,
            });
        }
        let ticket = lane.enqueue();
        struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);
        impl Drop for AbortOnDrop {
            fn drop(&mut self) {
                if let Some(handle) = self.0.take() {
                    handle.abort();
                }
            }
        }
        let waker = AbortOnDrop(tokio::runtime::Handle::try_current().ok().map(|handle| {
            let token = cancel.clone();
            let inner = self.inner.clone();
            handle.spawn(async move {
                token.cancelled().await;
                let _state = inner
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                inner.changed.notify_all();
            })
        }));
        let has_waker = waker.0.is_some();
        loop {
            if cancel.is_cancelled() {
                let lane = state.lane_mut(lane_kind);
                lane.remove(ticket);
                self.inner.changed.notify_all();
                return Err(ImageRefusal::Cancelled);
            }
            let lane = state.lane_mut(lane_kind);
            if lane.waiters.front() == Some(&ticket)
                && lane.used_bytes + charge_bytes <= lane.capacity_bytes
            {
                lane.waiters.pop_front();
                lane.used_bytes += charge_bytes;
                self.inner.changed.notify_all();
                return Ok(ImageDecodePermit {
                    inner: self.inner.clone(),
                    lane: lane_kind,
                    charged_bytes: charge_bytes,
                });
            }
            state = if has_waker {
                self.inner
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner())
            } else {
                self.inner
                    .changed
                    .wait_timeout(state, POLL_WAIT_INTERVAL)
                    .unwrap_or_else(|poison| poison.into_inner())
                    .0
            };
        }
    }
}

#[derive(Debug)]
pub struct ImageDecodePermit {
    inner: Arc<DecodeBudgetInner>,
    lane: DecodeLaneKind,
    charged_bytes: u64,
}

impl Drop for ImageDecodePermit {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let lane = state.lane_mut(self.lane);
        lane.used_bytes = lane.used_bytes.saturating_sub(self.charged_bytes);
        self.inner.changed.notify_all();
    }
}

pub fn scale_image<R: BufRead + Seek>(source: R) -> Result<ScaledImage, ImageRefusal> {
    scale_image_inner(source, None, &CancellationToken::new())
}

pub fn scale_image_with_budget<R: BufRead + Seek>(
    source: R,
    budget: &ImageDecodeBudget,
    cancel: &CancellationToken,
) -> Result<ScaledImage, ImageRefusal> {
    scale_image_inner(source, Some(budget), cancel)
}

#[cfg(feature = "media")]
fn scale_image_inner<R: BufRead + Seek>(
    mut source: R,
    budget: Option<&ImageDecodeBudget>,
    cancel: &CancellationToken,
) -> Result<ScaledImage, ImageRefusal> {
    if cancel.is_cancelled() {
        return Err(ImageRefusal::Cancelled);
    }
    let kind = match sniffed(&mut source)? {
        Some(Sniffed::Image(kind)) => kind,
        Some(Sniffed::Unsupported(name)) => return Err(ImageRefusal::UnsupportedFormat(name)),
        None => return Err(ImageRefusal::NotAnImage),
    };
    match kind {
        ImageKind::Gif => {
            rewind(&mut source, kind)?;
            let (stored, _) = read_header(&mut source, kind)?;
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            let _permit = match budget {
                Some(budget) => Some(budget.reserve(estimated_decode_bytes(stored), cancel)?),
                None => None,
            };
            rewind(&mut source, kind)?;
            let (image, animated) = {
                let mut decoder = image::codecs::gif::GifDecoder::new(&mut source)
                    .map_err(|error| invalid(kind, error))?;
                decoder
                    .set_limits(decode_limits())
                    .map_err(|error| decode_refusal(kind, stored, error))?;
                first_frame(kind, stored, decoder.into_frames())?
            };
            if let Some(unchanged_image) = unchanged(
                &mut source,
                kind,
                stored,
                Orientation::NoTransforms,
                animated,
            )? {
                return Ok(unchanged_image);
            }
            drop(source);
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            reencoded(kind, stored, Orientation::NoTransforms, image, animated)
        }
        ImageKind::WebP => {
            rewind(&mut source, kind)?;
            check_webp_metadata(&mut source, kind)?;
            rewind(&mut source, kind)?;
            let mut decoder = image::codecs::webp::WebPDecoder::new(&mut source)
                .map_err(|error| invalid(kind, error))?;
            let stored = size(decoder.dimensions());
            guard(stored)?;
            let orientation = decoder
                .orientation()
                .map_err(|error| decode_refusal(kind, stored, error))?;
            if decoder.has_animation() {
                if cancel.is_cancelled() {
                    return Err(ImageRefusal::Cancelled);
                }
                let _permit = match budget {
                    Some(budget) => Some(budget.reserve(estimated_decode_bytes(stored), cancel)?),
                    None => None,
                };
                let (image, animated) = first_frame(kind, stored, decoder.into_frames())?;
                drop(source);
                if cancel.is_cancelled() {
                    return Err(ImageRefusal::Cancelled);
                }
                return reencoded(kind, stored, orientation, image, animated);
            }
            drop(decoder);
            if let Some(image) = unchanged(&mut source, kind, stored, orientation, false)? {
                return Ok(image);
            }
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            let _permit = match budget {
                Some(budget) => Some(budget.reserve(estimated_decode_bytes(stored), cancel)?),
                None => None,
            };
            rewind(&mut source, kind)?;
            let decoder = image::codecs::webp::WebPDecoder::new(&mut source)
                .map_err(|error| invalid(kind, error))?;
            let image = DynamicImage::from_decoder(decoder)
                .map_err(|error| decode_refusal(kind, stored, error))?;
            drop(source);
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            reencoded(kind, stored, orientation, image, false)
        }
        _ => {
            rewind(&mut source, kind)?;
            let (stored, orientation) = read_header(&mut source, kind)?;
            if let Some(image) = unchanged(&mut source, kind, stored, orientation, false)? {
                return Ok(image);
            }
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            let _permit = match budget {
                Some(budget) => Some(budget.reserve(estimated_decode_bytes(stored), cancel)?),
                None => None,
            };
            rewind(&mut source, kind)?;
            let mut reader = ImageReader::with_format(&mut source, kind.format());
            reader.limits(decode_limits());
            let decoder = reader
                .into_decoder()
                .map_err(|error| decode_refusal(kind, stored, error))?;
            let image = DynamicImage::from_decoder(decoder)
                .map_err(|error| decode_refusal(kind, stored, error))?;
            drop(source);
            if cancel.is_cancelled() {
                return Err(ImageRefusal::Cancelled);
            }
            reencoded(kind, stored, orientation, image, false)
        }
    }
}

#[cfg(not(feature = "media"))]
fn scale_image_inner<R: BufRead + Seek>(
    mut source: R,
    _budget: Option<&ImageDecodeBudget>,
    cancel: &CancellationToken,
) -> Result<ScaledImage, ImageRefusal> {
    if cancel.is_cancelled() {
        return Err(ImageRefusal::Cancelled);
    }
    match sniffed(&mut source)? {
        Some(Sniffed::Image(_)) => Err(ImageRefusal::UnsupportedFormat(
            "image decoding requires the `media` feature",
        )),
        Some(Sniffed::Unsupported(name)) => Err(ImageRefusal::UnsupportedFormat(name)),
        None => Err(ImageRefusal::NotAnImage),
    }
}

#[cfg(feature = "media")]
pub fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

#[cfg(feature = "media")]
pub fn decode_refusal(
    kind: ImageKind,
    stored: ImageSize,
    error: image::ImageError,
) -> ImageRefusal {
    if matches!(
        &error,
        image::ImageError::Limits(limit)
            if limit.kind() == image::error::LimitErrorKind::InsufficientMemory
    ) {
        return ImageRefusal::TooManyPixels(stored);
    }
    invalid(kind, error)
}

#[cfg(feature = "media")]
pub fn scale_pixels(image: DynamicImage) -> Result<ScaledImage, ImageRefusal> {
    let stored = size(image.dimensions());
    guard(stored)?;
    reencoded(
        ImageKind::Png,
        stored,
        Orientation::NoTransforms,
        image,
        false,
    )
}

fn sniffed<R: BufRead + Seek>(source: &mut R) -> Result<Option<Sniffed>, ImageRefusal> {
    let mut prefix = [0u8; SNIFF_BYTES];
    let mut filled = 0;
    while filled < prefix.len() {
        match source.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Ok(None),
        }
    }
    Ok(sniff(&prefix[..filled]))
}

#[cfg(feature = "media")]
fn read_header<R: BufRead + Seek>(
    source: &mut R,
    kind: ImageKind,
) -> Result<(ImageSize, Orientation), ImageRefusal> {
    let (stored, orientation) = {
        let mut reader = ImageReader::with_format(&mut *source, kind.format());
        reader.limits(decode_limits());
        let mut decoder = reader
            .into_decoder()
            .map_err(|error| invalid(kind, error))?;
        let stored = size(decoder.dimensions());
        let orientation = decoder
            .orientation()
            .map_err(|error| decode_refusal(kind, stored, error))?;
        (stored, orientation)
    };
    guard(stored)?;
    Ok((stored, orientation))
}

#[cfg(feature = "media")]
fn check_webp_metadata<R: BufRead + Seek>(
    source: &mut R,
    kind: ImageKind,
) -> Result<(), ImageRefusal> {
    let length = source
        .seek(SeekFrom::End(0))
        .map_err(|error| invalid(kind, error))?;
    let mut position = 12u64;
    loop {
        if position + 8 > length {
            return Ok(());
        }
        source
            .seek(SeekFrom::Start(position))
            .map_err(|error| invalid(kind, error))?;
        let mut chunk = [0u8; 8];
        source
            .read_exact(&mut chunk)
            .map_err(|error| invalid(kind, error))?;
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        if &chunk[..4] == b"EXIF" && (size > MAX_DECODE_BYTES || position + 8 + size > length) {
            return Err(ImageRefusal::Invalid {
                kind,
                reason: "the EXIF metadata is larger than the memory bound or the file".into(),
            });
        }
        if position == 12 && &chunk[..4] != b"VP8X" {
            return Ok(());
        }
        position += 8 + size + (size & 1);
    }
}

#[cfg(feature = "media")]
fn first_frame(
    kind: ImageKind,
    stored: ImageSize,
    mut frames: image::Frames<'_>,
) -> Result<(DynamicImage, bool), ImageRefusal> {
    let first = frames
        .next()
        .ok_or_else(|| ImageRefusal::Invalid {
            kind,
            reason: "the animation has no frames".into(),
        })?
        .map_err(|error| decode_refusal(kind, stored, error))?;
    let animated = frames.next().is_some();
    Ok((DynamicImage::ImageRgba8(first.into_buffer()), animated))
}

#[cfg(feature = "media")]
fn unchanged<R: BufRead + Seek>(
    source: &mut R,
    kind: ImageKind,
    stored: ImageSize,
    orientation: Orientation,
    animated: bool,
) -> Result<Option<ScaledImage>, ImageRefusal> {
    let length = source
        .seek(SeekFrom::End(0))
        .map_err(|error| invalid(kind, error))?;
    let fits = !animated
        && orientation == Orientation::NoTransforms
        && stored.width <= MAX_EDGE
        && stored.height <= MAX_EDGE
        && fits_base64(length);
    if !fits {
        return Ok(None);
    }
    rewind(source, kind)?;
    let mut bytes = Vec::new();
    (&mut *source)
        .take(length + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid(kind, error))?;
    if bytes.len() as u64 > length {
        return Ok(None);
    }
    Ok(Some(ScaledImage {
        bytes,
        media_type: kind.media_type(),
        kind,
        original: stored,
        sent: stored,
        scaled: false,
        animated,
    }))
}

#[cfg(feature = "media")]
fn reencoded(
    kind: ImageKind,
    stored: ImageSize,
    orientation: Orientation,
    image: DynamicImage,
    animated: bool,
) -> Result<ScaledImage, ImageRefusal> {
    let mut fitted = fit(image);
    if orientation != Orientation::NoTransforms {
        fitted.apply_orientation(orientation);
    }
    let (bytes, media_type, sent) = encode(fitted, kind)?;
    Ok(ScaledImage {
        bytes,
        media_type,
        kind,
        original: oriented(stored, orientation),
        sent,
        scaled: true,
        animated,
    })
}

#[cfg(feature = "media")]
fn oriented(stored: ImageSize, orientation: Orientation) -> ImageSize {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => ImageSize {
            width: stored.height,
            height: stored.width,
        },
        _ => stored,
    }
}

pub fn base64_len(raw: u64) -> u64 {
    raw.div_ceil(3) * 4
}

#[cfg(feature = "media")]
fn fits_base64(raw_bytes: u64) -> bool {
    base64_len(raw_bytes) <= MAX_BASE64_BYTES
}

#[cfg(feature = "media")]
fn rewind<R: Seek>(source: &mut R, kind: ImageKind) -> Result<(), ImageRefusal> {
    source
        .seek(SeekFrom::Start(0))
        .map(|_| ())
        .map_err(|error| invalid(kind, error))
}

#[cfg(feature = "media")]
fn encode(
    mut fitted: DynamicImage,
    kind: ImageKind,
) -> Result<(Vec<u8>, &'static str, ImageSize), ImageRefusal> {
    if kind == ImageKind::Png {
        let encoded = png(&fitted).map_err(|error| invalid(kind, error))?;
        if fits_base64(encoded.len() as u64) {
            return Ok((encoded, "image/png", size(fitted.dimensions())));
        }
    }
    loop {
        let encoded = jpeg(&fitted)?;
        if fits_base64(encoded.len() as u64) {
            return Ok((encoded, "image/jpeg", size(fitted.dimensions())));
        }
        let (width, height) = fitted.dimensions();
        let next = ((width * 7 / 8).max(1), (height * 7 / 8).max(1));
        if next == (width, height) {
            return Err(ImageRefusal::Invalid {
                kind,
                reason: "the image cannot be encoded within the byte limit".into(),
            });
        }
        fitted = fitted.resize_exact(next.0, next.1, FilterType::Lanczos3);
    }
}

#[cfg(feature = "media")]
fn fit(image: DynamicImage) -> DynamicImage {
    if image.width() <= MAX_EDGE && image.height() <= MAX_EDGE {
        return image;
    }
    image.resize(MAX_EDGE, MAX_EDGE, FilterType::Lanczos3)
}

#[cfg(feature = "media")]
fn png(image: &DynamicImage) -> image::ImageResult<Vec<u8>> {
    let mut encoded = Cursor::new(Vec::new());
    image.write_to(&mut encoded, ImageFormat::Png)?;
    Ok(encoded.into_inner())
}

#[cfg(feature = "media")]
fn jpeg(image: &DynamicImage) -> Result<Vec<u8>, ImageRefusal> {
    let mut encoded = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut encoded, JPEG_QUALITY);
    match image {
        DynamicImage::ImageRgb8(rgb) => encoder.encode_image(rgb),
        DynamicImage::ImageRgba8(rgba) => encoder.encode_image(&flatten_rgba(rgba)),
        _ => encoder.encode_image(&flatten_rgba(&image.to_rgba8())),
    }
    .map_err(|error| invalid(ImageKind::Jpeg, error))?;
    Ok(encoded)
}

#[cfg(feature = "media")]
fn flatten_rgba(rgba: &image::RgbaImage) -> RgbImage {
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (out, pixel) in rgb.pixels_mut().zip(rgba.pixels()) {
        let alpha = u32::from(pixel[3]);
        let mix = |channel: u8| ((u32::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
        *out = Rgb([mix(pixel[0]), mix(pixel[1]), mix(pixel[2])]);
    }
    rgb
}

#[cfg(feature = "media")]
fn guard(stored: ImageSize) -> Result<(), ImageRefusal> {
    if stored.pixels() > MAX_PIXELS {
        return Err(ImageRefusal::TooManyPixels(stored));
    }
    Ok(())
}

#[cfg(feature = "media")]
fn size((width, height): (u32, u32)) -> ImageSize {
    ImageSize { width, height }
}

#[cfg(feature = "media")]
fn invalid(kind: ImageKind, error: impl std::fmt::Display) -> ImageRefusal {
    ImageRefusal::Invalid {
        kind,
        reason: error.to_string(),
    }
}

pub fn is_image(path: &Path) -> bool {
    if image_extension(path) {
        return true;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let Ok(file) = options.open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut bytes = Vec::new();
    file.take(32).read_to_end(&mut bytes).is_ok() && image_header(&bytes)
}

pub fn image_header(bytes: &[u8]) -> bool {
    #[cfg(feature = "media")]
    {
        matches!(
            image::guess_format(bytes),
            Ok(image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif)
        )
    }
    #[cfg(not(feature = "media"))]
    {
        matches!(sniff(bytes), Some(Sniffed::Image(_)))
    }
}

pub fn image_extension(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        #[cfg(feature = "media")]
        {
            image::ImageFormat::from_extension(extension).is_some()
                || extension.to_str().is_some_and(|s| {
                    matches!(s.to_ascii_lowercase().as_str(), "svg" | "heic" | "heif")
                })
        }
        #[cfg(not(feature = "media"))]
        {
            extension.to_str().is_some_and(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "png"
                        | "jpg"
                        | "jpeg"
                        | "webp"
                        | "gif"
                        | "bmp"
                        | "ico"
                        | "tiff"
                        | "tif"
                        | "svg"
                        | "heic"
                        | "heif"
                        | "avif"
                        | "qoi"
                        | "tga"
                        | "dds"
                        | "hdr"
                        | "exr"
                        | "ff"
                        | "pbm"
                        | "pgm"
                        | "ppm"
                        | "pnm"
                )
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(feature = "media")]
    fn solid_png(width: u32, height: u32) -> Vec<u8> {
        let image =
            DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([40, 120, 200])));
        png(&image).unwrap()
    }

    #[cfg(feature = "media")]
    fn animated_small_gif() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GIF89a");
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&[0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff]);
        for _ in 0..2 {
            bytes.extend_from_slice(&[0x21, 0xf9, 0x04, 0x00, 0x05, 0x00, 0x00, 0x00]);
            bytes.extend_from_slice(&[
                0x2c, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00, 0x00, 0x02, 0x05, 0x84, 0x8f,
                0xa9, 0xcb, 0x05, 0x00,
            ]);
        }
        bytes.push(0x3b);
        bytes
    }

    #[test]
    fn concurrent_large_reservations_never_exceed_budget_capacity() {
        let budget = Arc::new(ImageDecodeBudget::new(110_000_000, 10_000_000));
        let active = Arc::new(AtomicUsize::new(0));
        let peak_active = Arc::new(AtomicUsize::new(0));
        let peak_bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let budget = budget.clone();
            let active = active.clone();
            let peak_active = peak_active.clone();
            let peak_bytes = peak_bytes.clone();
            threads.push(std::thread::spawn(move || {
                let permit = budget
                    .reserve(46_080_000, &CancellationToken::new())
                    .unwrap();
                let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak_active.fetch_max(current, Ordering::SeqCst);
                peak_bytes.fetch_max(budget.used_bytes(), Ordering::SeqCst);
                assert!(budget.large_used_bytes() <= budget.large_capacity_bytes());
                assert!(budget.used_bytes() <= budget.capacity_bytes());
                std::thread::sleep(Duration::from_millis(20));
                active.fetch_sub(1, Ordering::SeqCst);
                drop(permit);
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(peak_active.load(Ordering::SeqCst) <= 2);
        assert!(peak_bytes.load(Ordering::SeqCst) <= budget.large_capacity_bytes());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[cfg(feature = "media")]
    #[test]
    fn concurrent_large_image_decodes_respect_shared_budget() {
        let large = Arc::new(solid_png(2100, 2100));
        let budget = Arc::new(ImageDecodeBudget::new(44_000_000, 4_000_000));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observer_budget = budget.clone();
        let observer_done = done.clone();
        let observer = std::thread::spawn(move || {
            let mut max_used = 0u64;
            while !observer_done.load(Ordering::Relaxed) {
                let used = observer_budget.used_bytes();
                assert!(
                    used <= observer_budget.capacity_bytes(),
                    "used {used} exceeded capacity {}",
                    observer_budget.capacity_bytes()
                );
                assert!(
                    observer_budget.large_used_bytes() <= observer_budget.large_capacity_bytes()
                );
                max_used = max_used.max(used);
                std::thread::yield_now();
            }
            max_used
        });
        let mut workers = Vec::new();
        for _ in 0..4 {
            let bytes = large.clone();
            let budget = budget.clone();
            workers.push(std::thread::spawn(move || {
                let scaled = scale_image_with_budget(
                    Cursor::new(bytes.as_slice()),
                    &budget,
                    &CancellationToken::new(),
                )
                .unwrap();
                assert_eq!(
                    scaled.sent,
                    ImageSize {
                        width: MAX_EDGE,
                        height: MAX_EDGE
                    }
                );
                assert!(scaled.scaled);
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        let max_used = observer.join().unwrap();
        assert!(max_used <= budget.capacity_bytes());
        assert_eq!(budget.used_bytes(), 0);
    }

    #[cfg(feature = "media")]
    #[test]
    fn single_image_above_budget_still_succeeds_and_small_images_do_not_wait() {
        let large = solid_png(2100, 2100);
        let budget = ImageDecodeBudget::new(20_000_000, 4_000_000);
        let estimated = estimated_decode_bytes(ImageSize {
            width: 2100,
            height: 2100,
        });
        assert!(estimated > budget.capacity_bytes());

        let scaled =
            scale_image_with_budget(Cursor::new(&large), &budget, &CancellationToken::new())
                .unwrap();
        assert_eq!(
            scaled.sent,
            ImageSize {
                width: MAX_EDGE,
                height: MAX_EDGE
            }
        );
        assert_eq!(budget.used_bytes(), 0);

        let held_large = budget
            .reserve(estimated, &CancellationToken::new())
            .unwrap();
        assert_eq!(budget.large_used_bytes(), budget.large_capacity_bytes());

        let small_gif = animated_small_gif();
        let small =
            scale_image_with_budget(Cursor::new(&small_gif), &budget, &CancellationToken::new())
                .unwrap();
        assert!(small.animated);
        assert!(small.scaled);
        assert_eq!(budget.small_used_bytes(), 0);

        let unchanged_png = solid_png(64, 64);
        let held_small = budget
            .reserve(budget.small_capacity_bytes(), &CancellationToken::new())
            .unwrap();
        let passthrough = scale_image_with_budget(
            Cursor::new(&unchanged_png),
            &budget,
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(!passthrough.scaled);

        drop(held_small);
        drop(held_large);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[tokio::test]
    async fn cancelled_waiter_unblocks_and_does_not_block_next_waiter() {
        let budget = Arc::new(ImageDecodeBudget::new(50_000_000, 10_000_000));
        let held = budget
            .reserve(40_000_000, &CancellationToken::new())
            .unwrap();

        let cancel_first = CancellationToken::new();
        let first_budget = budget.clone();
        let first_token = cancel_first.clone();
        let first =
            tokio::task::spawn_blocking(move || first_budget.reserve(40_000_000, &first_token));

        let second_budget = budget.clone();
        let second = tokio::task::spawn_blocking(move || {
            second_budget.reserve(40_000_000, &CancellationToken::new())
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_first.cancel();
        let first_result = tokio::time::timeout(Duration::from_secs(2), first)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first_result, Err(ImageRefusal::Cancelled)));

        drop(held);
        let second_permit = tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(second_permit);
        assert_eq!(budget.used_bytes(), 0);
    }
}
