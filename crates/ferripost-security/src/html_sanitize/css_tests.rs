use super::*;

const LET_THROUGH: &str = "https://pictures.example/";

/// Lets pictures from one host through and notes every address it is asked for.
fn clean(css: &str) -> (String, Vec<String>) {
    let mut asked = Vec::new();
    let out = clean_style_sheet(css, &mut |url| {
        asked.push(url.to_owned());
        url.starts_with(LET_THROUGH).then(|| url.to_owned())
    });
    (out, asked)
}

#[test]
fn ordinary_rules_stay() {
    let (out, _) = clean(
        "<!-- /* Word */ p.MsoNormal, td > a[href^='x']:first-child { margin:0cm; mso-style-name:x; \
         font-family:\"Calibri\",sans-serif; color:#1F497D !important } -->",
    );
    assert_eq!(
        out,
        "p.MsoNormal, td > a[href^=\"x\"]:first-child{margin:0cm;\
         font-family:\"Calibri\",sans-serif;color:#1F497D !important}"
    );
}

#[test]
fn rules_for_narrow_views_stay_and_dark_ones_go() {
    let (out, _) = clean(
        "@media only screen and (max-width:480px){.col{display:block!important}}\
         @media (prefers-color-scheme: dark){.col{color:#fff}}\
         @supports (display:grid){.g{display:grid}}",
    );
    assert_eq!(
        out,
        "@media only screen and (max-width:480px){.col{display:block!important}}\n\
         @supports (display:grid){.g{display:grid}}"
    );
}

#[test]
fn nothing_loads_besides_allowed_pictures() {
    for css in [
        "@import 'https://evil.example/a.css';",
        "@import url(//evil.example/a.css);",
        "@font-face{font-family:x;src:url(https://evil.example/f.woff)}",
        ".a{background:image-set('https://evil.example/a.png' 1x)}",
        ".a{background:-webkit-image-set(url(https://evil.example/a.png) 1x)}",
        ".a{cursor:url(https://evil.example/a.cur),auto}",
        ".a{--x:url(https://evil.example/a.png)}",
        ".a{background:u\\72l(https://evil.example/a.png)}",
        ".a{background:\\75 rl('https://evil.example/a.png')}",
        ".a{background:/**/url(/**/https://evil.example/a.png)}",
        ".a{content:url(https://evil.example/a.png)}",
        ".a{behavior:url(https://evil.example/a.htc)}",
        ".a{width:expression(alert(1))}",
        ".a{background:url(https://evil.example/a.png",
        "@media (min-width:1px){@import url(https://evil.example/a.css);}",
        "@media url(https://evil.example/a.css){.a{color:red}}",
    ] {
        let (out, _) = clean(css);
        assert!(!out.contains("evil.example"), "{css} became {out}");
        assert!(!out.contains("alert"), "{css} became {out}");
    }
}

#[test]
fn a_blocked_picture_leaves_the_color_behind_it() {
    let (out, asked) = clean(
        ".a{background:#fff7ed url(https://evil.example/a.png) no-repeat}\
         .b{background-image:url('https://pictures.example/b.png')}",
    );
    assert_eq!(
        out,
        ".a{background:#fff7ed none no-repeat}\n\
         .b{background-image:url(\"https://pictures.example/b.png\")}"
    );
    assert_eq!(asked.len(), 2);
}

#[test]
fn pictures_cannot_report_the_mouse_or_a_printer() {
    let (out, asked) = clean(
        ".a:hover{background:url(https://pictures.example/hover.png)}\
         a:visited{background:url(https://pictures.example/seen.png)}\
         @media print{.a{background:url(https://pictures.example/paper.png)}}",
    );
    assert!(!out.contains("url("), "{out}");
    assert!(asked.is_empty());
}

#[test]
fn rules_cannot_end_their_element() {
    let (out, _) = clean(".a::after{content:\"\\3c/style><img src=x onerror=alert(1)>\"}");
    assert!(!out.contains("</"), "{out}");
    // Still the same text for a CSS parser.
    assert!(out.contains("<\\/style>"), "{out}");
}

#[test]
fn the_mail_cannot_grow_with_its_view() {
    let (out, _) = clean(
        ".a{min-height:100vh;color:red}.b{height:calc(100DVH - 1px)}.c{position:fixed;width:50vw}",
    );
    assert_eq!(out, ".a{color:red}\n.b{}\n.c{width:50vw}");
}

#[test]
fn broken_and_deep_rules_do_no_harm() {
    let (out, _) = clean(".a{color:red;;*zoom:1;:;}}.b{color:blue");
    assert!(out.contains(".a{color:red}"), "{out}");
    let deep = format!("{}.a{{color:red}}", "@media all{".repeat(20_000));
    assert!(!clean(&deep).0.contains("red"));
    let deep = format!(".a{{width:{}}}", "calc(".repeat(20_000));
    assert_eq!(clean(&deep).0, ".a{}");
}

#[test]
fn the_important_and_then_the_last_declaration_counts() {
    assert_eq!(
        property("display:block; DISPLAY : None !IMPORTANT ", "display").as_deref(),
        Some("none")
    );
    assert_eq!(
        property("display:none!important; display:block", "display").as_deref(),
        Some("none")
    );
    assert_eq!(
        property(
            "width:9px!important; width:1px ! important; width:8px",
            "width"
        )
        .as_deref(),
        Some("1px")
    );
    assert_eq!(property("w\\69 dth:1px", "width").as_deref(), Some("1px"));
    assert_eq!(property("color:red", "width"), None);
}
