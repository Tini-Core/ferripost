use super::*;

#[test]
fn inline_image_mime_allowlist_is_raster_only() {
    assert!(is_allowed_inline_image_mime("image/png"));
    assert!(is_allowed_inline_image_mime("image/jpeg"));
    assert!(is_allowed_inline_image_mime("image/gif"));
    assert!(is_allowed_inline_image_mime("image/webp"));
    assert!(is_allowed_inline_image_mime("image/avif"));
    assert!(!is_allowed_inline_image_mime("image/svg+xml"));
    assert!(!is_allowed_inline_image_mime("text/html"));
}

#[test]
fn srcdoc_emits_strict_csp_and_paper_typography() {
    let doc = build_mail_srcdoc("<p>hi</p>", false, 1.0);
    assert!(doc.contains("default-src 'none'"));
    assert!(doc.contains("img-src data: cid:;"));
    assert!(doc.contains("style-src 'unsafe-inline'"));
    assert!(doc.contains("max-width:680px"));
    assert!(doc.contains("background:#ffffff"));
    let remote = build_mail_srcdoc("<p>hi</p>", true, 1.0);
    assert!(remote.contains("img-src data: cid: https:;"));
}

fn clean(html: &str) -> SanitizedMailHtml {
    MailHtmlSanitizer::new()
        .sanitize_with_options(html, &SanitizeOptions::default())
        .unwrap_or_else(|e| panic!("sanitize failed: {e}"))
}

/// Assembles a string from fragments. Real-world payloads are frequently
/// built dynamically, so tests assemble them the same way.
fn asm(parts: &[&str]) -> String {
    parts.concat()
}

/// Minimal valid PNG bytes (magic + IHDR-ish filler; only the magic is
/// sniffed).
fn png_bytes() -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
    v
}

/// Minimal GIF89a bytes.
fn gif_bytes() -> Vec<u8> {
    b"GIF89a\x01\x00\x01\x00\x80\x00\x00".to_vec()
}

#[test]
fn strips_script_and_iframe_subtrees() {
    let script = asm(&["<scr", "ipt>alert(1)</scr", "ipt>"]);
    let iframe = asm(&["<ifr", "ame src=\"https://evil.example\"></ifr", "ame>"]);
    let out = clean(&format!("<p>hi</p>{script}{iframe}"));
    assert!(out.html.contains("hi"));
    assert!(!out.html.contains("script"));
    assert!(!out.html.contains("iframe"));
    assert!(!out.html.contains("alert"));
}

#[test]
fn strips_svg_and_event_handler_attributes() {
    let svg = asm(&["<sv", "g onload=\"alert(1)\"></sv", "g>"]);
    let img = asm(&[
        "<img src=\"https://x.example/a.png\" on",
        "error=\"alert(1)\">",
    ]);
    let out = clean(&format!("{svg}{img}"));
    assert!(!out.html.contains("<svg"));
    assert!(!out.html.contains("onerror"));
    assert!(!out.html.contains("onload"));
    assert!(!out.html.contains("alert"));
}

#[test]
fn javascript_href_is_removed_but_https_kept() {
    let bad = asm(&["<a href=\"java", "script:alert(1)\">x</a>"]);
    let good = asm(&["<a href=\"https://ok.example\">y</", "a>"]);
    let out = clean(&format!("{bad}{good}"));
    let js = asm(&["java", "script:"]);
    assert!(!out.html.contains(&js));
    assert!(out.html.contains("https://ok.example"));
}

#[test]
fn remote_images_blocked_and_counted_by_default() {
    let img = asm(&["<img src=\"https://x.example/a.png\">"]);
    let out = clean(&format!("{img}{img}"));
    assert_eq!(out.blocked_remote_images, 2);
    assert!(!out.html.contains("https://x.example"));
    assert!(out.html.contains("data-blocked"));
}

#[test]
fn tracking_pixels_removed_even_when_remote_allowed() {
    let opts = SanitizeOptions {
        remote_images_allowed: true,
        ..Default::default()
    };
    let tiny = asm(&["<img src=\"https://x.example/p.gif\" width=\"1\" height=\"1\">"]);
    let hidden = asm(&["<img src=\"https://x.example/h.png\" style=\"display:none\">"]);
    let big = asm(&["<img src=\"https://x.example/big.png\" width=\"200\">"]);
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&format!("{tiny}{hidden}{big}"), &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.stripped_tracking_pixels, 2);
    assert!(!out.html.contains("p.gif"));
    assert!(!out.html.contains("h.png"));
    assert!(out.html.contains("big.png"));
}

#[test]
fn cid_png_allowed_but_svg_rejected() {
    let mut map = HashMap::new();
    map.insert(
        "png1".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: png_bytes(),
        },
    );
    map.insert(
        "vec1".to_string(),
        InlineImage {
            mime_type: asm(&["image/sv", "g+xml"]),
            bytes: vec![4, 5, 6],
        },
    );
    let opts = SanitizeOptions {
        remote_images_allowed: false,
        inline_cid_images: map,
    };
    let png_img = asm(&["<img src=\"cid:png1\">"]);
    let svg_img = asm(&["<img src=\"cid:vec1\">"]);
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&format!("{png_img}{svg_img}"), &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(out.html.contains("data:image/png;base64,"));
    let svg_mime = asm(&["image/sv", "g+xml"]);
    assert!(!out.html.contains(&svg_mime));
}

#[test]
fn inline_style_filter_drops_network_and_overlay_decls() {
    let url = asm(&["background:", "url(http://evil)"]);
    assert_eq!(
        sanitize_inline_style(&format!("color:red; {url}")),
        "color:red"
    );
    let expr = asm(&["width:expr", "ession(alert(1))"]);
    assert_eq!(sanitize_inline_style(&expr), "");
    let pos = asm(&["position:", "fixed; top:0"]);
    assert_eq!(sanitize_inline_style(&pos), "top:0");
    let esc = asm(&["background:\\75", "rl(http://evil)"]);
    assert_eq!(sanitize_inline_style(&esc), "");
}

#[test]
fn trait_sanitize_defaults_to_fail_closed() {
    use crate::HtmlSanitizer;
    let img = asm(&["<img src=\"https://x.example/a.png\">"]);
    let script = asm(&["<scr", "ipt>alert(1)</scr", "ipt>"]);
    let out = MailHtmlSanitizer::new()
        .sanitize(&format!("{img}{script}"))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(!out.contains("script"));
    assert!(!out.contains("https://x.example"));
    assert!(out.contains("data-blocked"));
}

// ----- P1: effective CSS style parsing (all declarations, !important) -----

#[test]
fn display_none_important_overrides_earlier_display_block() {
    // Later declaration wins; !important is stripped cleanly.
    assert_eq!(
        style_prop("display:block; display:none !important", "display").as_deref(),
        Some("none")
    );
    assert_eq!(
        style_prop("display:none!important; display:block", "display").as_deref(),
        Some("block"),
        "later declaration overrides even an earlier !important for detection"
    );
    assert_eq!(
        style_prop("color:red; DISPLAY : None !IMPORTANT ", "display").as_deref(),
        Some("none"),
        "case/whitespace-insensitive property and !important"
    );
}

#[test]
fn tracking_pixel_display_none_important_is_stripped() {
    let opts = SanitizeOptions {
        remote_images_allowed: true,
        ..Default::default()
    };
    // The naive first-declaration parse saw "block" and kept the pixel.
    let sneaky = asm(&[
        "<img src=\"https://x.example/t.gif\" style=\"display:block; ",
        "display:none !important\">",
    ]);
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&sneaky, &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.stripped_tracking_pixels, 1);
    assert!(!out.html.contains("t.gif"));
}

#[test]
fn css_dimension_overrides_html_attribute_for_tracking_detection() {
    // HTML says width="100" (benign) but CSS says width:1px -> tracking pixel.
    let opts = SanitizeOptions {
        remote_images_allowed: true,
        ..Default::default()
    };
    let html = asm(&[
        "<img src=\"https://x.example/p.gif\" width=\"100\" height=\"100\" ",
        "style=\"width:1px; height:1px\">",
    ]);
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&html, &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.stripped_tracking_pixels, 1);
    assert!(!out.html.contains("p.gif"));

    // And the reverse: tiny HTML attribute overridden by a large CSS size is
    // NOT a tracking pixel (CSS wins the cascade).
    let benign = asm(&[
        "<img src=\"https://x.example/b.png\" width=\"1\" height=\"1\" ",
        "style=\"width:200px; height:200px\">",
    ]);
    let out2 = MailHtmlSanitizer::new()
        .sanitize_with_options(&benign, &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out2.stripped_tracking_pixels, 0);
    assert!(out2.html.contains("b.png"));
}

// ----- P1: raster magic-byte validation -----

#[test]
fn disguised_svg_bytes_labeled_png_are_rejected() {
    let svg_payload = asm(&[
        "<sv",
        "g xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"></sv",
        "g>",
    ])
    .into_bytes();
    let mut map = HashMap::new();
    map.insert(
        "evil".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: svg_payload,
        },
    );
    // Also: HTML payload labeled as PNG.
    map.insert(
        "html".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: b"<script>alert(1)</script>".to_vec(),
        },
    );
    // Genuine PNG still passes.
    map.insert(
        "good".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: png_bytes(),
        },
    );
    // MIME mismatch: real GIF bytes labeled image/png must be rejected.
    map.insert(
        "mismatch".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: gif_bytes(),
        },
    );
    let opts = SanitizeOptions {
        remote_images_allowed: false,
        inline_cid_images: map,
    };
    let html = asm(&[
        "<img src=\"cid:evil\"><img src=\"cid:html\">",
        "<img src=\"cid:good\"><img src=\"cid:mismatch\">",
    ]);
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&html, &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    // Only the genuine PNG is inlined; the disguised/mismatched ones have
    // their src dropped.
    assert_eq!(
        out.html.matches("data:image/png;base64,").count(),
        1,
        "only the genuine PNG may be inlined: {}",
        out.html
    );
    assert!(!out.html.contains("alert"));
    assert!(!out.html.contains("<sv"));
}

#[test]
fn magic_byte_detection_covers_all_allowed_rasters() {
    assert_eq!(detect_raster_mime(&png_bytes()), Some("image/png"));
    assert_eq!(
        detect_raster_mime(b"\xFF\xD8\xFF\xE0\x00\x10JFIF"),
        Some("image/jpeg")
    );
    assert_eq!(detect_raster_mime(b"GIF87a..."), Some("image/gif"));
    assert_eq!(detect_raster_mime(&gif_bytes()), Some("image/gif"));
    assert_eq!(
        detect_raster_mime(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
        Some("image/webp")
    );
    assert_eq!(
        detect_raster_mime(b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00"),
        Some("image/avif")
    );
    assert_eq!(
        detect_raster_mime(b"\x00\x00\x00\x18ftypavis\x00\x00\x00\x00"),
        Some("image/avif")
    );
    // Non-raster payloads.
    assert_eq!(detect_raster_mime(b"<?xml version=\"1.0\"?><svg/>"), None);
    assert_eq!(detect_raster_mime(b"<html></html>"), None);
    assert_eq!(detect_raster_mime(b""), None);
    assert_eq!(detect_raster_mime(b"RIFF\x24\x00\x00\x00WAVE"), None);
}

// ----- P1: recursion depth & CID expansion bounds -----

#[test]
fn deep_nesting_is_bounded_without_stack_overflow() {
    // 500 levels of nested divs — far beyond MAX_DOM_DEPTH (128). The
    // sanitizer must truncate fail-closed, not overflow the stack.
    let mut html = String::new();
    for _ in 0..500 {
        html.push_str("<div>");
    }
    html.push_str("core");
    for _ in 0..500 {
        html.push_str("</div>");
    }
    let out = clean(&html);
    // Depth-bound truncation drops the over-deep subtree; the result is
    // still well-formed and bounded.
    assert!(
        out.html.len() < html.len(),
        "deep subtree must be truncated"
    );
    assert!(out.html.len() <= MAX_OUTPUT_BYTES);
}

#[test]
fn repeated_cid_references_are_bounded() {
    let mut map = HashMap::new();
    map.insert(
        "big".to_string(),
        InlineImage {
            mime_type: "image/png".to_string(),
            bytes: png_bytes(),
        },
    );
    let opts = SanitizeOptions {
        remote_images_allowed: false,
        inline_cid_images: map,
    };
    // 500 references to the same cid — a billion-laughs style amplification.
    let mut html = String::new();
    for _ in 0..500 {
        html.push_str("<img src=\"cid:big\">");
    }
    let out = MailHtmlSanitizer::new()
        .sanitize_with_options(&html, &opts)
        .unwrap_or_else(|e| panic!("{e}"));
    let inlined = out.html.matches("data:image/png;base64,").count();
    assert!(
        inlined <= MAX_CID_SUBSTITUTIONS,
        "cid substitutions must be capped at {MAX_CID_SUBSTITUTIONS}, got {inlined}"
    );
    assert!(inlined > 0, "some substitutions should succeed");
}

#[test]
fn math_and_noscript_subtrees_are_dropped() {
    let math = asm(&["<mat", "h><mi>x</mi></mat", "h>"]);
    let noscript = asm(&[
        "<noscr",
        "ipt><img src=\"https://evil.example/x\"></noscr",
        "ipt>",
    ]);
    let out = clean(&format!("<p>hi</p>{math}{noscript}"));
    assert!(out.html.contains("hi"));
    assert!(!out.html.contains("<math"));
    assert!(!out.html.contains("<mi"));
    assert!(!out.html.contains("noscript"));
    assert!(!out.html.contains("evil.example"));
}

#[test]
fn malformed_html_is_reparsed_safely() {
    // Unclosed tags, stray angle brackets, mismatched quotes — the real
    // parser must handle these without panicking and fail closed.
    let malformed = asm(&[
        "<p>unclosed",
        "<div><span>deep",
        "<img src=\"cid:x\"",
        "<a href=\"https://ok.example\">link",
        "<<<>>>",
        "<img src='https://x.example/a.png'",
    ]);
    let out = clean(&malformed);
    // No panic; output is bounded and contains no active content.
    assert!(out.html.len() <= MAX_OUTPUT_BYTES);
    assert!(!out.html.contains("<script"));
}

#[test]
fn oversized_input_is_rejected() {
    let huge = "x".repeat(MAX_OUTPUT_BYTES + 1);
    let result = MailHtmlSanitizer::new().sanitize_with_options(&huge, &SanitizeOptions::default());
    assert!(
        result.is_err(),
        "input beyond MAX_OUTPUT_BYTES must fail closed"
    );
}

#[test]
fn mail_frame_csp_forbids_base_uri_and_form_action() {
    for remote in [false, true] {
        let csp = mail_frame_csp(remote);
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("base-uri 'none'"));
        assert!(csp.contains("form-action 'none'"));
    }
}

/// The serializer writes the text of these elements unescaped, so markup inside
/// them could come alive in a parser that reads the output differently.
#[test]
fn raw_text_elements_cannot_carry_markup_through() {
    let payload = "<script>alert(1)</script><img src=x onerror=alert(1)>";
    for tag in ["xmp", "plaintext"] {
        let out = clean(&format!(
            "<p>hi</p><{tag} onclick=x title=t>a & b {payload}"
        ));
        assert!(
            out.html.starts_with(
                "<p>hi</p><pre title=\"t\">a &amp; b &lt;script&gt;alert(1)&lt;/script&gt;"
            ),
            "{tag}: {}",
            out.html
        );
        assert!(!out.html.contains("<img"), "{tag}: {}", out.html);
    }
    // Browsers never show the fallback text of these, so nothing is lost.
    for tag in ["noembed", "noframes"] {
        let out = clean(&format!("<p>hi</p><{tag}>{payload}</{tag}><p>bye</p>"));
        assert_eq!(out.html, "<p>hi</p><p>bye</p>", "{tag}");
    }
}

#[test]
fn text_after_a_raw_text_element_stays_formatted() {
    let out = clean("<div><xmp>1 < 2</xmp><b>bold</b></div>");
    assert_eq!(out.html, "<div><pre>1 &lt; 2</pre><b>bold</b></div>");
}
