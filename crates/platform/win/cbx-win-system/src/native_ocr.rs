//! Windows native WinRT OCR bridge (background-only probe & recognition).

use std::sync::Arc;

use cbx_model::{NativeOcrAvailability, OcrError};

#[cfg(windows)]
pub fn probe() -> NativeOcrAvailability {
    if windows::Media::Ocr::OcrEngine::TryCreateFromUserProfileLanguages().is_ok() {
        NativeOcrAvailability::Available {
            short_name: Arc::from("Windows WinRT OCR"),
        }
    } else {
        NativeOcrAvailability::Unsupported {
            reason: Arc::from("Windows OCR language pack not installed"),
        }
    }
}

#[cfg(not(windows))]
pub fn probe() -> NativeOcrAvailability {
    NativeOcrAvailability::Unsupported {
        reason: Arc::from("not Windows"),
    }
}

#[cfg(windows)]
pub fn recognize_png(png_bytes: &[u8], _lang_hint: Option<&str>) -> Result<String, OcrError> {
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode,
    };
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    if png_bytes.is_empty() {
        return Err(OcrError::Inference("empty image buffer".to_owned()));
    }
    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| OcrError::Inference(format!("create stream failed: {e}")))?;
    let writer = DataWriter::CreateDataWriter(&stream)
        .map_err(|e| OcrError::Inference(format!("create DataWriter failed: {e}")))?;
    writer
        .WriteBytes(png_bytes)
        .map_err(|e| OcrError::Inference(format!("write bytes failed: {e}")))?;
    writer
        .StoreAsync()
        .map_err(|e| OcrError::Inference(format!("store async failed: {e}")))?
        .join()
        .map_err(|e| OcrError::Inference(format!("store join failed: {e}")))?;
    let _ = writer.DetachStream();
    stream
        .Seek(0)
        .map_err(|e| OcrError::Inference(format!("seek stream failed: {e}")))?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| OcrError::Inference(format!("create decoder failed: {e}")))?
        .join()
        .map_err(|e| OcrError::Inference(format!("await decoder failed: {e}")))?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(64);
    let raw_w = decoder.PixelWidth().unwrap_or(0);
    let raw_h = decoder.PixelHeight().unwrap_or(0);
    let transform = BitmapTransform::new()
        .map_err(|e| OcrError::Inference(format!("create transform failed: {e}")))?;
    let longest = raw_w.max(raw_h);
    if raw_w > 0 && raw_h > 0 && longest > max_dim {
        let scale = f64::from(max_dim) / f64::from(longest);
        let sw = ((f64::from(raw_w) * scale).floor() as u32).clamp(1, max_dim);
        let sh = ((f64::from(raw_h) * scale).floor() as u32).clamp(1, max_dim);
        let _ = transform.SetScaledWidth(sw);
        let _ = transform.SetScaledHeight(sh);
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
        .map_err(|e| OcrError::Inference(format!("decode bitmap failed: {e}")))?
        .join()
        .map_err(|e| OcrError::Inference(format!("await bitmap failed: {e}")))?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| OcrError::Unavailable(format!("init WinRT OCR failed: {e}")))?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| OcrError::Inference(format!("start OCR failed: {e}")))?
        .join()
        .map_err(|e| OcrError::Inference(format!("await OCR failed: {e}")))?;
    let text = result
        .Text()
        .map_err(|e| OcrError::Inference(format!("read OCR text failed: {e}")))?;
    Ok(text.to_string_lossy().trim().to_owned())
}

#[cfg(not(windows))]
pub fn recognize_png(_: &[u8], _: Option<&str>) -> Result<String, OcrError> {
    Err(OcrError::Unavailable("not Windows".to_owned()))
}
