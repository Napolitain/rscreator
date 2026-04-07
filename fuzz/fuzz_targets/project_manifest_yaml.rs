#![no_main]

use libfuzzer_sys::fuzz_target;
use rscreator_core::{ProjectManifest, RenderPlan, WorkspacePaths};

fuzz_target!(|data: &[u8]| {
    let candidate = String::from_utf8_lossy(data);

    if let Ok(manifest) = serde_yaml::from_str::<ProjectManifest>(candidate.as_ref()) {
        let workspace = WorkspacePaths::new("/tmp/rscreator-fuzz");
        let _ = manifest.validate();

        if manifest.validate().is_ok() {
            let _ = RenderPlan::build(&workspace, &manifest);
        }
    }
});
