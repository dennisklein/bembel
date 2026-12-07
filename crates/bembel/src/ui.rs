//! The UI build in the binary. A build without `ui/dist` holds no files.

use bembel_server::{UiFile, UiFiles};

#[derive(rust_embed::RustEmbed)]
#[folder = "../../ui/dist"]
#[allow_missing = true]
struct Dist;

/// The embedded UI files.
#[derive(Debug, Default, Clone, Copy)]
pub struct Embedded;

impl UiFiles for Embedded {
    fn get(&self, path: &str) -> Option<UiFile> {
        let file = Dist::get(path)?;
        Some(UiFile {
            media: file.metadata.mimetype().to_owned(),
            bytes: file.data,
        })
    }
}
