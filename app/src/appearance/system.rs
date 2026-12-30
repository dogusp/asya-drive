//! How the window should look on Windows and a Mac, as the system says and says again when it changes. Light or dark is
//! Qt's to follow there.

use asya_drive_desktop::looks::{Following, Looks, NotFollowed};
use tracing::debug;

use super::{Appearance, Scheme, clamp_text_scale};

/// Follows the system. Dropping it stops following.
#[derive(Debug)]
pub struct Watch {
    _following: Following,
}

impl Watch {
    /// Calls `report` with how the window should look, now and on every change, on any thread.
    ///
    /// # Errors
    ///
    /// When the system does not say it; the window keeps [`Appearance::default`] then.
    pub fn start<F>(report: F) -> Result<Self, NotFollowed>
    where
        F: Fn(Appearance) + Send + Sync + 'static,
    {
        let following = Following::start(move |looks| {
            let appearance = appearance(looks);
            debug!(?appearance, "appearance from the system");
            report(appearance);
        })?;
        Ok(Self {
            _following: following,
        })
    }
}

fn appearance(looks: Looks) -> Appearance {
    Appearance {
        scheme: Scheme::Unknown,
        high_contrast: looks.high_contrast,
        reduced_motion: looks.reduced_motion,
        text_scale: clamp_text_scale(looks.text_scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_never_smaller_than_ours_nor_twice_as_large() {
        for (scale, shown) in [
            (None, 1.0),
            (Some(0.5), 1.0),
            (Some(1.25), 1.25),
            (Some(2.25), 2.0),
        ] {
            let looks = Looks {
                text_scale: scale,
                ..Looks::default()
            };
            let appearance = appearance(looks);
            assert!(
                (appearance.text_scale - shown).abs() < f64::EPSILON,
                "{scale:?}"
            );
            assert_eq!(appearance.scheme, Scheme::Unknown);
        }
    }

    #[test]
    fn the_system_says_it_at_once() {
        let (told, telling) = std::sync::mpsc::channel();
        let _watch = Watch::start(move |appearance| {
            let _ = told.send(appearance);
        })
        .unwrap();
        let limit = std::time::Duration::from_secs(20);
        let appearance = telling.recv_timeout(limit).unwrap();
        assert!((1.0..=2.0).contains(&appearance.text_scale));
    }
}
