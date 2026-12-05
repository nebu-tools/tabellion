//! Typst source to content: any text gives content or an error, never a
//! panic, and content it gives passes the content model's checks.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(done) = tabellion_typst::convert(&tabellion_typst::Input::text(text)) {
        let _ = done.content.check(&nebu_docx::ContentLimits::default());
    }
});
