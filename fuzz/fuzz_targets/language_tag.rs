#![no_main]

use libfuzzer_sys::fuzz_target;
use rscreator_core::LanguageTag;

fuzz_target!(|data: &[u8]| {
    let candidate = String::from_utf8_lossy(data);
    let _ = LanguageTag::new(candidate.as_ref());
});
