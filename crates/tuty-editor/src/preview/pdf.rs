//! Core Graphics objects stay on the rasterizing thread.
use anyhow::{Context, Result, ensure};
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use objc2_core_foundation::{CFURL, CGPoint, CGRect};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGPDFBox, CGPDFDocument, CGPDFPage,
};
use std::path::Path;

pub(super) fn render(path: &Path, number: usize) -> Result<(RenderImage, usize)> {
    let url = CFURL::from_file_path(path).context("Invalid PDF path")?;
    let document = CGPDFDocument::with_url(Some(&url)).context("Cannot open PDF")?;
    ensure!(
        CGPDFDocument::is_unlocked(Some(&document)),
        "This PDF requires a password"
    );
    let count = CGPDFDocument::number_of_pages(Some(&document));
    ensure!((1..=count).contains(&number), "Page unavailable");
    let page = CGPDFDocument::page(Some(&document), number).context("Unreadable PDF page")?;
    let mut size = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox).size;
    if CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90 {
        std::mem::swap(&mut size.width, &mut size.height);
    }
    ensure!(
        size.width.is_finite() && size.height.is_finite() && size.width > 0. && size.height > 0.,
        "Invalid PDF page size"
    );
    // A single page stays below 24 MiB even for very large media boxes.
    let scale = (2400. / size.width.max(size.height)).min(4.);
    let width = (size.width * scale).ceil().max(1.) as usize;
    let height = (size.height * scale).ceil().max(1.) as usize;
    let rect = CGRect::new(CGPoint::new(0., 0.), size);
    let space = CGColorSpace::new_device_rgb().context("Create RGB color space")?;
    let mut pixels = vec![255u8; width * height * 4];
    // SAFETY: The tightly packed BGRA allocation has exactly height rows of
    // width * 4 bytes, stays live and is exclusively used by the context until drop.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )
    }
    .context("Create PDF raster")?;
    let transform = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, rect, 0, true);
    CGContext::scale_ctm(Some(&context), scale, scale);
    CGContext::concat_ctm(Some(&context), transform);
    CGContext::draw_pdf_page(Some(&context), Some(&page));
    drop(context);
    let frame =
        RgbaImage::from_raw(width as u32, height as u32, pixels).context("Read PDF raster")?;
    Ok((RenderImage::new([Frame::new(frame)]), count))
}
