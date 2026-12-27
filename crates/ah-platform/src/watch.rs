// SPDX-License-Identifier: MPL-2.0
/// News being listened for. It stops when this is dropped; a call already running on the crate's thread may still
/// finish a moment later.
#[must_use = "the news stops when this is dropped"]
pub struct Watch(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Watch {
    pub(crate) fn new(stop: impl FnOnce() + Send + Sync + 'static) -> Watch {
        Watch(Some(Box::new(stop)))
    }

    /// Listen for the rest of the program's life.
    pub fn forever(self) {
        // (kept whole, never dropped: what the closure owns, a socket's other end, is what ends the listening)
        std::mem::forget(self);
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop();
        }
    }
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Watch")
    }
}
