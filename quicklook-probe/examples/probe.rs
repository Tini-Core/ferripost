use qlchk::quick_look::{PreviewPanel, QuickLook};
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::process::Command;
fn pass(s: f64) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let end = NSDate::dateWithTimeIntervalSinceNow(s);
    while let Some(e) = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&end), unsafe { NSDefaultRunLoopMode }, true) { app.sendEvent(&e); }
}
fn state() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let p = unsafe { objc2_quick_look_ui::QLPreviewPanel::sharedPreviewPanel(mtm) }.unwrap();
    println!("   active {} main {} controller {} source {}", app.isActive(), app.mainWindow().is_some(), unsafe { p.currentController() }.is_some(), unsafe { p.dataSource() }.is_some());
}
fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.finishLaunching();
    let w = unsafe { let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), NSRect::new(NSPoint::new(50.,50.), NSSize::new(900.,600.)), NSWindowStyleMask::Titled, NSBackingStoreType::Buffered, false); w.setReleasedWhenClosed(false); w };
    w.makeKeyAndOrderFront(None);
    #[allow(deprecated)] app.activateIgnoringOtherApps(true);
    pass(1.);
    let mut files: Vec<_> = std::env::args().skip(1).collect(); files.sort();
    for f in files {
        let p = std::path::PathBuf::from(&f);
        let name = p.file_name().unwrap().to_str().unwrap().to_owned();
        let _ = Command::new("logger").arg(format!("PROBE {name}")).status();
        println!("{name}: {:?}", QuickLook.show(&p)); pass(5.);
        println!("   shows {}", QuickLook.shows(&p)); state();
        let _ = Command::new("screencapture").args(["-x","-t","jpg",&format!("out/{name}.jpg")]).status();
    }
    QuickLook.close(); pass(1.); state();
}
