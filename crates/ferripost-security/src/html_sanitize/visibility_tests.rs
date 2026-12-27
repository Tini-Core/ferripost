use super::super::*;

const URL: &str = "https://x.example/t.gif";

/// Whether the picture would load once the user lets pictures load.
fn loads(html: &str) -> bool {
    let options = SanitizeOptions {
        remote_images_allowed: true,
        ..Default::default()
    };
    let mail = MailHtmlSanitizer::new()
        .sanitize_with_options(&html.replace("URL", URL), &options)
        .expect("sanitize");
    let found = mail.html.contains(URL);
    assert_eq!(mail.stripped_tracking_pixels, usize::from(!found), "{html}");
    found
}

#[test]
fn pixels_are_found_in_every_unit_and_spelling() {
    for attributes in [
        "width=1 height=1",
        "width='1px;' height=' 1 '",
        "width=0 height=100",
        "style='width:.5pt;height:.01in'",
        "style='width:0.1em;height:calc(2px - 1px)'",
        "style='width:0%;height:0%'",
        "style='inline-size:1px;block-size:1px'",
        "width=200 height=200 style='max-width:1px;max-height:1px'",
        "style='max-height:0'",
        "width=200 height=200 style='width:1px!important;width:200px;height:1px!important;height:200px'",
        "style='display:none!important;display:block'",
        "style='visibility:collapse'",
        "style='opacity:0'",
        "style='opacity:0.1%'",
        "style='transform:scale(0)'",
        "style='position:absolute;left:-9999px'",
        "style='position:absolute;clip:rect(0, 0, 0, 0)'",
        "hidden",
    ] {
        assert!(
            !loads(&format!("<img src='URL' {attributes}>")),
            "{attributes}"
        );
    }
    for attributes in [
        "",
        "width=600",
        "width='100%'",
        "width=3 height=3",
        "style='width:100%;max-width:600px;height:auto'",
        "width=1 height=1 style='min-width:50px;min-height:50px'",
        "style='opacity:.5'",
        "style='display:block;max-width:none'",
        "style='position:relative;left:-10px'",
    ] {
        assert!(
            loads(&format!("<img src='URL' {attributes}>")),
            "{attributes}"
        );
    }
}

#[test]
fn pixels_are_found_through_style_sheets() {
    let img = "<div id=a class=b><img class=t src='URL' width=100 height=100></div>";
    for css in [
        ".t{width:1px;height:1px}",
        "#a > img{display:none}",
        ".b{display:none}",
        ".b img[src]{width:1px!important;height:1px!important}.b img.t{width:90px;height:90px}",
        "@media screen{.t{opacity:0}}",
        "@media print{.t{display:block}}.t{display:none}",
    ] {
        assert!(!loads(&format!("<style>{css}</style>{img}")), "{css}");
        assert!(!loads(&format!("{img}<style>{css}</style>")), "{css}");
    }
    for css in [
        ".other{display:none}",
        ".t{width:1px;height:1px}#a .t{width:50px;height:50px}",
        ".t:hover{display:none}",
        "@media print{.t{display:none}}",
        // Shown in one of two layouts.
        ".b{display:none}@media (max-width:480px){.b{display:block!important}}",
        "@media only screen and (max-width:600px){.b{display:none!important}}",
    ] {
        assert!(loads(&format!("<style>{css}</style>{img}")), "{css}");
    }
    // The style of the element counts more, except for important rules.
    let own = "<img class=t src='URL' style='width:50px;height:50px'>";
    assert!(loads(&format!(
        "<style>.t{{width:1px;height:1px}}</style>{own}"
    )));
    assert!(!loads(&format!(
        "<style>.t{{width:1px!important;height:1px!important}}</style>{own}"
    )));
    // A broken sheet does not hide the next one.
    assert!(!loads(&format!(
        "<style>.x{{ /*</style><style>.t{{display:none}}</style>{img}"
    )));
}

#[test]
fn pixels_are_found_inside_of_hidden_elements() {
    for around in [
        "<div style='display:none'>",
        "<div hidden><p>",
        "<div style='max-height:0;overflow:hidden'>",
        "<div style='width:1px;height:1px;overflow:hidden'><div>",
        "<span style='display:block;height:0;overflow:hidden'>",
        "<table style='visibility:hidden'><tr><td>",
        "<div style='opacity:0'>",
    ] {
        assert!(!loads(&format!("{around}<img src='URL'>")), "{around}");
    }
    for around in [
        "<div style='height:0'>",
        // Grows with its content.
        "<table width=1 style='overflow:hidden'><tr><td height=1>",
        "<span style='max-height:0;overflow:hidden'>",
        "<div style='visibility:hidden'><p style='visibility:visible'>",
        "<div style='font-size:0;line-height:0'>",
        "<div style='overflow:hidden;width:600px'>",
        // Keeps the shape of a picture.
        "<div style='height:0;padding-bottom:56%;overflow:hidden'>",
    ] {
        assert!(loads(&format!("{around}<img src='URL'>")), "{around}");
    }
}

#[test]
fn pixels_behind_the_text_are_found() {
    for html in [
        "<div style='width:1px;height:1px;background:url(URL)'></div>",
        "<div style='display:none;background-image:url(URL)'>x</div>",
        "<table><tr><td width=1 height=1 background='URL'></td></tr></table>",
        "<table background='URL' width=0><tr><td></td></tr></table>",
        "<div hidden><p style='background:url(URL)'>x</p></div>",
    ] {
        assert!(!loads(html), "{html}");
    }
    for html in [
        "<table width=600 background='URL'><tr><td>x</td></tr></table>",
        "<table><tr><td height=1 background='URL'>text</td></tr></table>",
        "<div style='height:0;padding-top:50%;background:url(URL)'></div>",
        "<div style='background:url(URL)'>x</div>",
    ] {
        assert!(loads(html), "{html}");
    }
}

#[test]
fn a_style_sheet_puts_no_picture_behind_a_pixel() {
    let options = SanitizeOptions {
        remote_images_allowed: true,
        ..Default::default()
    };
    let mail = MailHtmlSanitizer::new()
        .sanitize_with_options(
            "<style>.p{background:url(https://x.example/t.gif)}</style>\
             <div class=p style='height:1px;width:1px'></div><div class=p>text</div>",
            &options,
        )
        .expect("sanitize");
    assert_eq!(
        mail.html,
        "<div class=\"p\" style=\"height:1px; width:1px; background-image:none!important\"></div>\
         <div class=\"p\">text</div>"
    );
}

/// Rules that are slow to match end the search. Then nothing loads.
#[test]
fn a_mail_can_not_keep_the_reader_busy() {
    let css = format!("section {} .x{{width:1px}}", "div ".repeat(60)).repeat(20);
    let html = format!(
        "<style>{css}</style>{}{}<img src='URL' width=100 height=100>",
        "<div>".repeat(300),
        "<i class=x></i>".repeat(100)
    );
    let started = std::time::Instant::now();
    assert!(!loads(&html));
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}
