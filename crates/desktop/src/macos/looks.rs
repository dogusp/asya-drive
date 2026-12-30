//! What the user set for how programs look, as macOS' workspace says it.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::{
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification};
use objc2_foundation::NSNotification;

use crate::looks::Looks;

/// Why macOS does not say it: it always does.
#[derive(Debug, thiserror::Error)]
#[error("macOS does not say how programs should look")]
pub struct NotFollowed;

/// Follows what the user set, until it is dropped.
#[derive(Debug)]
pub struct Following {
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Following {
    /// Calls `report` with what is set now, and again on every change, on the thread that macOS tells it on.
    ///
    /// # Errors
    ///
    /// None; Windows can fail.
    pub fn start(report: impl Fn(Looks) + Send + Sync + 'static) -> Result<Self, NotFollowed> {
        report(looks());
        let block = RcBlock::new(move |_: NonNull<NSNotification>| report(looks()));
        let centre = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the name is Apple's, no object is asked for, and the block may be called on any thread.
        let observer = unsafe {
            centre.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                None,
                &block,
            )
        };
        Ok(Self { observer })
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let centre = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: it is the one that this centre gave.
        unsafe { centre.removeObserver(self.observer.as_ref()) };
    }
}

fn looks() -> Looks {
    let workspace = NSWorkspace::sharedWorkspace();
    Looks {
        high_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
        reduced_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        text_scale: None,
    }
}
