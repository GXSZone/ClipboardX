//! Native Windows 10/11 OCR provider backed by WinRT `Windows.Media.Ocr` with EXIF orientation
//! normalization, aspect-preserving downscaling, and CJK-aware word joining.

use cbx_model::{OcrError, OcrOutput, OcrProvider};

#[cfg(target_os = "windows")]
const FALLBACK_MAX_OCR_DIMENSION: u32 = 2600;

/// Computes aspect-preserving scaled `(width, height)` when either side exceeds WinRT
/// `OcrEngine::MaxImageDimension()`, returning `None` when the image already fits.
#[cfg(any(target_os = "windows", test))]
fn compute_ocr_scaled_dimensions(width: u32, height: u32, max_dim: u32) -> Option<(u32, u32)> {
    let limit = max_dim.max(64);
    let longest = width.max(height);
    if width == 0 || height == 0 || longest <= limit {
        return None;
    }
    let scale = f64::from(limit) / f64::from(longest);
    let scaled_w = ((f64::from(width) * scale).floor() as u32).clamp(1, limit);
    let scaled_h = ((f64::from(height) * scale).floor() as u32).clamp(1, limit);
    Some((scaled_w, scaled_h))
}

#[cfg(any(target_os = "windows", test))]
fn is_cjk_or_fullwidth(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xFF00..=0xFFEF
    )
}

/// Joins WinRT OCR word tokens without injecting spurious spaces between adjacent CJK characters,
/// while preserving standard spaces between Latin/ASCII words and numbers.
#[cfg(any(target_os = "windows", test))]
fn join_ocr_words(words: &[String]) -> String {
    let mut out = String::new();
    let mut prev_last: Option<char> = None;
    for word in words {
        let Some(first) = word.chars().next() else {
            continue;
        };
        if let Some(prev) = prev_last
            && !(is_cjk_or_fullwidth(prev) && is_cjk_or_fullwidth(first))
        {
            out.push(' ');
        }
        out.push_str(word);
        prev_last = word.chars().last();
    }
    out
}

/// Native Windows 10/11 OCR engine backed by safe WinRT `Windows.Media.Ocr`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsNativeOcrProvider;

impl WindowsNativeOcrProvider {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod winrt_impl {
    use cbx_model::{OcrError, OcrOutput};
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode,
    };
    use windows::Media::Ocr::{OcrEngine, OcrResult};
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    use super::{FALLBACK_MAX_OCR_DIMENSION, compute_ocr_scaled_dimensions, join_ocr_words};

    pub(super) fn is_available() -> bool {
        OcrEngine::TryCreateFromUserProfileLanguages().is_ok()
    }

    pub(super) fn recognize_png(
        provider_id: &str,
        png_bytes: &[u8],
    ) -> Result<OcrOutput, OcrError> {
        if png_bytes.is_empty() {
            return Err(OcrError::Inference("empty image buffer".to_owned()));
        }

        let stream = InMemoryRandomAccessStream::new().map_err(|err| {
            OcrError::Inference(format!("create WinRT memory stream failed: {err}"))
        })?;
        let writer = DataWriter::CreateDataWriter(&stream)
            .map_err(|err| OcrError::Inference(format!("create DataWriter failed: {err}")))?;
        writer
            .WriteBytes(png_bytes)
            .map_err(|err| OcrError::Inference(format!("write image bytes failed: {err}")))?;
        writer
            .StoreAsync()
            .map_err(|err| OcrError::Inference(format!("store WinRT buffer failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await store buffer failed: {err}")))?;
        let _ = writer.DetachStream();
        stream
            .Seek(0)
            .map_err(|err| OcrError::Inference(format!("seek stream failed: {err}")))?;

        let decoder = BitmapDecoder::CreateAsync(&stream)
            .map_err(|err| OcrError::Inference(format!("create BitmapDecoder failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await BitmapDecoder failed: {err}")))?;

        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(FALLBACK_MAX_OCR_DIMENSION);
        let raw_w = decoder.PixelWidth().unwrap_or(0);
        let raw_h = decoder.PixelHeight().unwrap_or(0);
        let transform = BitmapTransform::new()
            .map_err(|err| OcrError::Inference(format!("create BitmapTransform failed: {err}")))?;
        if let Some((scaled_w, scaled_h)) = compute_ocr_scaled_dimensions(raw_w, raw_h, max_dim) {
            let _ = transform.SetScaledWidth(scaled_w);
            let _ = transform.SetScaledHeight(scaled_h);
            let _ = transform.SetInterpolationMode(BitmapInterpolationMode::Fant);
        }

        let bitmap = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )
            .map_err(|err| OcrError::Inference(format!("decode SoftwareBitmap failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await SoftwareBitmap failed: {err}")))?;

        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|err| OcrError::Unavailable(format!("init WinRT OcrEngine failed: {err}")))?;

        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(|err| OcrError::Inference(format!("start RecognizeAsync failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await RecognizeAsync failed: {err}")))?;

        let text = extract_structured_ocr_lines(&result)?;

        Ok(OcrOutput {
            full_text: text,
            provider_id: provider_id.to_owned(),
        })
    }

    fn extract_structured_ocr_lines(result: &OcrResult) -> Result<String, OcrError> {
        let Ok(lines) = result.Lines() else {
            let fallback = result
                .Text()
                .map_err(|err| OcrError::Inference(format!("extract OCR text failed: {err}")))?;
            return Ok(fallback.to_string_lossy().trim().to_owned());
        };

        let count = lines.Size().unwrap_or(0);
        let mut formatted_lines = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let Ok(line) = lines.GetAt(idx) else {
                continue;
            };
            let line_str = if let Ok(words) = line.Words() {
                let wcount = words.Size().unwrap_or(0);
                let mut tokens = Vec::with_capacity(wcount as usize);
                for widx in 0..wcount {
                    if let Ok(word) = words.GetAt(widx)
                        && let Ok(t) = word.Text()
                    {
                        let s = t.to_string_lossy();
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            tokens.push(trimmed.to_owned());
                        }
                    }
                }
                join_ocr_words(&tokens)
            } else if let Ok(t) = line.Text() {
                t.to_string_lossy().trim().to_owned()
            } else {
                String::new()
            };
            if !line_str.is_empty() {
                formatted_lines.push(line_str);
            }
        }

        Ok(formatted_lines.join("\n"))
    }
}

impl OcrProvider for WindowsNativeOcrProvider {
    fn id(&self) -> &str {
        "native.windows.winrt"
    }

    fn display_name(&self) -> &str {
        "Windows WinRT OCR"
    }

    fn is_available(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            winrt_impl::is_available()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn recognize_png(
        &self,
        png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<OcrOutput, OcrError> {
        #[cfg(target_os = "windows")]
        {
            winrt_impl::recognize_png(self.id(), png_bytes)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = png_bytes;
            Err(OcrError::Unavailable(
                "Windows WinRT OCR is unavailable on non-Windows targets".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winrt_ocr_provider_initializes_without_panic() {
        let provider = WindowsNativeOcrProvider::new();
        assert_eq!(provider.id(), "native.windows.winrt");
        assert_eq!(provider.display_name(), "Windows WinRT OCR");
        let _available = provider.is_available();
    }

    #[test]
    fn joins_cjk_words_tightly_while_keeping_latin_spaces() {
        let cjk = vec![
            "跨".to_owned(),
            "平".to_owned(),
            "台".to_owned(),
            "Rust".to_owned(),
            "剪".to_owned(),
            "贴".to_owned(),
            "板".to_owned(),
        ];
        assert_eq!(join_ocr_words(&cjk), "跨平台 Rust 剪贴板");

        let code = vec![
            "pub".to_owned(),
            "fn".to_owned(),
            "main()".to_owned(),
            "{".to_owned(),
        ];
        assert_eq!(join_ocr_words(&code), "pub fn main() {");
    }

    #[test]
    fn scales_oversized_tall_or_4k_images_within_winrt_limit() {
        assert_eq!(compute_ocr_scaled_dimensions(1920, 1080, 2600), None);
        assert_eq!(compute_ocr_scaled_dimensions(2600, 1200, 2600), None);
        let scaled = compute_ocr_scaled_dimensions(1200, 5200, 2600);
        assert_eq!(scaled, Some((600, 2600)));
        let wide = compute_ocr_scaled_dimensions(3840, 2160, 2600);
        assert_eq!(wide, Some((2600, 1462)));
    }
}
