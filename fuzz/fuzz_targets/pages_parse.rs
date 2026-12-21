#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(spec) = std::str::from_utf8(data) {
        let page_count = (data.len() as u32 % 64) + 1;
        let _ = gotenberg_rs::engines::pdf::pages::parse(spec, page_count);
    }
});
