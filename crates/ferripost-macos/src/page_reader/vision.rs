//! Draws a page with Core Graphics and reads the picture with Vision.

use objc2::AnyThread as _;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider,
    CGImage, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

/// Small print stays readable at this resolution. PDF counts 72 points per inch.
const SCALE: f64 = 200.0 / 72.0;
/// A page may claim any size. Larger ones, such as plans, are drawn smaller.
const MAX_SIDE: f64 = 4_000.0;

/// A page of our own with one line of text.
const SAMPLE: &[u8] = include_bytes!("sample.pdf");

pub(super) struct Pages(CFRetained<CGPDFDocument>);

/// Vision loads its models at the first use, so this reads a page of our own.
pub(super) fn load_models() -> bool {
    open(SAMPLE)
        .and_then(|sample| read(&sample, 0))
        .is_some_and(|text| !text.is_empty())
}

pub(super) fn open(content: &[u8]) -> Option<Pages> {
    let content = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(content)))?;
    // A file with an empty password is unlocked already.
    CGPDFDocument::with_provider(Some(&content)).map(Pages)
}

pub(super) fn read(pages: &Pages, page: usize) -> Option<String> {
    autoreleasepool(|_| {
        // Core Graphics counts from 1.
        let page = CGPDFDocument::page(Some(&pages.0), page.checked_add(1)?)?;
        let picture = draw(&page)?;
        recognise(&picture)
    })
}

/// The page as a gray picture, upright and on white.
fn draw(page: &CGPDFPage) -> Option<CFRetained<CGImage>> {
    let mut size = CGPDFPage::box_rect(Some(page), CGPDFBox::CropBox).size;
    if CGPDFPage::rotation_angle(Some(page)) % 180 != 0 {
        size = CGSize::new(size.height, size.width);
    }
    let scale = SCALE.min(MAX_SIDE / size.width.max(size.height));
    let pixels = CGSize::new(
        (size.width * scale).round().max(1.0),
        (size.height * scale).round().max(1.0),
    );
    let gray = CGColorSpace::new_device_gray()?;
    // SAFETY: without a buffer of ours, Core Graphics makes and owns one of
    // the right size. One gray byte for each pixel needs no further flags.
    #[allow(unsafe_code)]
    let sheet = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            pixels.width as usize,
            pixels.height as usize,
            8,
            0,
            Some(&gray),
            0,
        )
    }?;
    let sheet = Some(&*sheet);
    CGContext::set_gray_fill_color(sheet, 1.0, 1.0);
    CGContext::fill_rect(sheet, CGRect::new(CGPoint::ZERO, pixels));
    CGContext::scale_ctm(sheet, scale, scale);
    // Turns the page, but never makes it larger. That is what `scale` is for.
    let area = CGRect::new(CGPoint::ZERO, size);
    let turn = CGPDFPage::drawing_transform(Some(page), CGPDFBox::CropBox, area, 0, true);
    CGContext::concat_ctm(sheet, turn);
    CGContext::draw_pdf_page(sheet, Some(page));
    CGBitmapContextCreateImage(sheet)
}

fn recognise(picture: &CGImage) -> Option<String> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setRecognitionLanguages(&NSArray::from_retained_slice(&[
        NSString::from_str("de-DE"),
        NSString::from_str("en-US"),
    ]));
    // It would replace the unusual, such as names and the numbers of invoices.
    request.setUsesLanguageCorrection(false);
    // SAFETY: the options are empty, so none of them has a wrong type.
    #[allow(unsafe_code)]
    let handler = unsafe {
        VNImageRequestHandler::initWithCGImage_options(
            VNImageRequestHandler::alloc(),
            picture,
            &NSDictionary::new(),
        )
    };
    let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[&***request]);
    handler.performRequests_error(&requests).ok()?;
    let mut text = String::new();
    for line in &request.results()? {
        if let Some(best) = line.topCandidates(1).firstObject() {
            text.push_str(&best.string().to_string());
            text.push('\n');
        }
    }
    Some(text)
}
