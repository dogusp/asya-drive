//! What the user set for how programs look, through the Windows Runtime, which also says when it changes.

use std::sync::Arc;

use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{AccessibilitySettings, UISettings},
    core::Result,
};

use crate::looks::Looks;

/// Why Windows does not say it.
#[derive(Debug, thiserror::Error)]
#[error("Windows does not say how programs should look")]
pub struct NotFollowed(#[from] windows::core::Error);

/// Follows what the user set, until it is dropped.
#[derive(Debug)]
pub struct Following {
    settings: UISettings,
    /// The colours, the size of texts, the animations.
    told: [i64; 3],
}

impl Following {
    /// Calls `report` with what is set now, and again on every change, on a thread of Windows' own.
    ///
    /// # Errors
    ///
    /// [`NotFollowed`].
    pub fn start(
        report: impl Fn(Looks) + Send + Sync + 'static,
    ) -> std::result::Result<Self, NotFollowed> {
        let settings = UISettings::new()?;
        let report = Arc::new(report);
        let tell = {
            let report = Arc::clone(&report);
            move || {
                match looks() {
                    Ok(looks) => report(looks),
                    Err(error) => tracing::debug!(%error, "Windows does not say what has changed"),
                }
                Ok(())
            }
        };
        // Whatever changed, all of it is read again. A theme with high contrast changes the colours.
        let (colours, texts, motion) = (tell.clone(), tell.clone(), tell);
        let told = [
            settings.ColorValuesChanged(&TypedEventHandler::new(move |_, _| colours()))?,
            settings.TextScaleFactorChanged(&TypedEventHandler::new(move |_, _| texts()))?,
            settings.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| motion()))?,
        ];
        let following = Self { settings, told };
        report(looks()?);
        Ok(following)
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let [colours, texts, motion] = self.told;
        // They go with the settings anyway.
        let _ = self.settings.RemoveColorValuesChanged(colours);
        let _ = self.settings.RemoveTextScaleFactorChanged(texts);
        let _ = self.settings.RemoveAnimationsEnabledChanged(motion);
    }
}

fn looks() -> Result<Looks> {
    let settings = UISettings::new()?;
    Ok(Looks {
        high_contrast: AccessibilitySettings::new()?.HighContrast()?,
        reduced_motion: !settings.AnimationsEnabled()?,
        text_scale: Some(settings.TextScaleFactor()?),
    })
}
