//! The preview worker rasterizes one requested page with Windows.Data.Pdf.
//! No WinRT objects, file handles or decoded bitmaps live in the tab.
use anyhow::{Context, Result, bail, ensure};
use std::{
    future::IntoFuture,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Foundation::Size,
    Graphics::{Display::DisplayProperties, Imaging::BitmapEncoder},
    Storage::{
        FileAccessMode, StorageOpenOptions,
        Streams::{
            DataReader, FileOpenDisposition, FileRandomAccessStream, InMemoryRandomAccessStream,
        },
    },
    UI::Color,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::HSTRING,
};

const MAX_PIXELS: u32 = 4 * 1024 * 1024;
const INVALID_PAGE: &str = "PDF 页面无效";

fn dimensions(size: Size, requested: u32) -> Result<(u32, u32)> {
    let ratio = f64::from(size.Height) / f64::from(size.Width);
    ensure!(
        size.Width > 0. && size.Height > 0. && ratio.is_finite() && ratio > 0.,
        INVALID_PAGE
    );
    // Bound both axes and the decoded RGBA allocation, even for very tall sheets.
    let width = f64::from(requested.clamp(1, 2560))
        .min(4096. / ratio)
        .min((f64::from(MAX_PIXELS) / ratio).sqrt());
    Ok(((width as u32).max(1), ((width * ratio) as u32).max(1)))
}

struct Worker(thread::Thread);

impl Wake for Worker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

// WinRT wakes the worker on completion. Also notice tab changes while the
// system is still decoding, without a polling loop on the application thread.
fn wait<T>(
    op: impl IntoFuture<Output = windows::core::Result<T>>,
    cancel: &AtomicBool,
    stop: impl FnOnce() -> windows::core::Result<()>,
) -> Result<T> {
    let wake = Waker::from(Arc::new(Worker(thread::current())));
    let mut cx = std::task::Context::from_waker(&wake);
    let mut task = std::pin::pin!(op.into_future());
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = stop();
            bail!("已取消");
        }
        if start.elapsed() >= Duration::from_secs(30) {
            let _ = stop();
            bail!("PDF 预览超时");
        }
        if let Poll::Ready(result) = task.as_mut().poll(&mut cx) {
            return Ok(result?);
        }
        thread::park_timeout(Duration::from_millis(25));
    }
}

pub fn render(
    path: &Path,
    page: usize,
    width: u32,
    cancel: &AtomicBool,
) -> Result<(usize, Vec<u8>)> {
    ensure!(!cancel.load(Ordering::Acquire), "已取消");
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: constructed only after successful RoInitialize on this thread.
            unsafe { RoUninitialize() };
        }
    }
    // SAFETY: the synchronous preview worker stays on this OS thread, and
    // the guard outlives all WinRT values including on early returns.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }?;
    let _apartment = Apartment;
    let path = std::path::absolute(path)?;
    let open = FileRandomAccessStream::OpenWithOptionsAsync(
        &HSTRING::from(dunce::simplified(&path)),
        FileAccessMode::Read,
        StorageOpenOptions::AllowReadersAndWriters,
        FileOpenDisposition::OpenExisting,
    )?;
    let file = wait(open.clone(), cancel, || open.Cancel()).context("无法读取原文件")?;
    let load = PdfDocument::LoadFromStreamAsync(&file)?;
    let document = wait(load.clone(), cancel, || load.Cancel()).map_err(|err| {
        if let Some(e) = err.downcast_ref::<windows::core::Error>() {
            return match e.code().0 as u32 {
                0x8007052B | 0x80070056 => err.context("PDF 需要密码，无法预览"),
                _ => err.context("无法预览此 PDF，文件可能已损坏或加密"),
            };
        }
        err
    })?;
    let total = document.PageCount()? as usize;
    ensure!(page < total, INVALID_PAGE);
    let page = document.GetPage(page as u32)?;
    let (width, height) = dimensions(page.Size()?, width)?;
    // The WinRT encoder applies its own display scale to these lengths. That
    // may differ from the editor's per-monitor DPI or the worker's system DPI.
    let scale = DisplayProperties::ResolutionScale()?.0.max(100) as u32;
    let dips = |pixels: u32| (pixels * 100 / scale).max(1);
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(dips(width))?;
    options.SetDestinationHeight(dips(height))?;
    options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
    options.SetBackgroundColor(Color {
        A: 255,
        R: 255,
        G: 255,
        B: 255,
    })?;
    let output = InMemoryRandomAccessStream::new()?;
    let paint = page.RenderWithOptionsToStreamAsync(&output, &options)?;
    wait(paint.clone(), cancel, || paint.Cancel())?;
    page.Close()?;
    let len = output.Size()?;
    ensure!((1..=20 * 1024 * 1024).contains(&len), INVALID_PAGE);
    let reader = DataReader::CreateDataReader(&output.GetInputStreamAt(0)?)?;
    let read = reader.LoadAsync(len as u32)?;
    ensure!(
        wait(read.clone(), cancel, || read.Cancel())? == len as u32,
        INVALID_PAGE
    );
    let mut bytes = vec![0; len as usize];
    reader.ReadBytes(&mut bytes)?;
    // Reject an unexpectedly large PNG before it reaches the UI decoder.
    ensure!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24,
        INVALID_PAGE
    );
    let w = u32::from_be_bytes(bytes[16..20].try_into()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into()?);
    ensure!(
        (1..=2560).contains(&w) && (1..=4096).contains(&h) && w * h <= MAX_PIXELS,
        INVALID_PAGE
    );
    Ok((total, bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fmt::Write;

    pub(crate) fn sample() -> String {
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = String::new();
        for (index, object) in [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /Resources << >> >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 6 0 R >>",
            "<< /Length 25 >>\nstream\n1 0 0 rg 0 0 200 100 re f\nendstream",
            "<< /Length 25 >>\nstream\n0 0 1 rg 0 0 100 200 re f\nendstream",
        ]
        .iter()
        .enumerate()
        {
            writeln!(offsets, "{:010} 00000 n ", pdf.len()).unwrap();
            writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
        }
        let xref = pdf.len();
        writeln!(pdf, "xref\n0 7\n0000000000 65535 f \n{offsets}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF").unwrap();
        pdf
    }

    #[test]
    fn renders_requested_page_without_modifying_or_locking_the_pdf() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("预览 资料.pdf");
        let pdf = sample();
        std::fs::write(&file, &pdf)?;
        let cancel = AtomicBool::new(false);
        for (index, height, channel) in [(0, 160, 0), (1, 640, 2)] {
            let (total, bytes) = render(&file, index, 320, &cancel)?;
            assert_eq!(total, 2);
            let image =
                image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?.to_rgb8();
            assert!(image.width().abs_diff(320) <= 5 && image.height().abs_diff(height) <= 5);
            assert!(image.get_pixel(160, height / 2)[channel] > 220);
            assert!(image.get_pixel(160, height / 2)[1] < 35);
        }
        assert!(render(&file, usize::MAX, 320, &cancel).is_err());
        assert_eq!(std::fs::read_to_string(&file)?, pdf);
        std::fs::write(&file, b"%PDF-1.7\ntruncated")?;
        assert!(render(&file, 0, 320, &cancel).is_err());
        std::fs::remove_file(&file)?;
        assert_eq!(
            render(&file, 0, 320, &AtomicBool::new(true))
                .unwrap_err()
                .to_string(),
            "已取消"
        );
        Ok(())
    }

    #[test]
    fn limits_extreme_page_sizes() {
        for h in [0.01, 1., 1.42, 10., 100_000.] {
            let (w, h) = dimensions(
                Size {
                    Width: 1.,
                    Height: h,
                },
                u32::MAX,
            )
            .unwrap();
            assert!(w > 0 && h > 0 && w <= 2560 && h <= 4096 && w * h <= MAX_PIXELS);
        }
        assert!(
            dimensions(
                Size {
                    Width: 0.,
                    Height: 100.
                },
                256
            )
            .is_err()
        );
    }
}
