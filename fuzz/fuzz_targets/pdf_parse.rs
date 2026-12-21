#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(doc) = lopdf::Document::load_mem(data) {
        let pages = doc.get_pages();
        let _ = doc.extract_text_chunks(&pages.keys().copied().collect::<Vec<_>>());
    }
});
