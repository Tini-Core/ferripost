mod page_reader;
use std::time::Instant;
#[allow(unused)]
fn bg() { #[cfg(target_os = "macos")] unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG); } }
fn main() {
    let when = std::env::args().nth(1).unwrap();
    let f = include_bytes!("../scan.pdf");
    let t = Instant::now();
    if when == "early" { bg() }
    let r = page_reader::PageReader::new();
    let load = t.elapsed();
    if when == "late" { bg() }
    let p = r.unwrap().open(f).unwrap();
    let mut s = String::new();
    for i in 0..4 { let t = Instant::now(); let n = p.read(i).map_or(0, |t| t.len()); s += &format!(" p{i}={:.1?}/{n}", t.elapsed()); }
    println!("{when}: load {load:.1?}{s} total {:.1?}", t.elapsed());
}
