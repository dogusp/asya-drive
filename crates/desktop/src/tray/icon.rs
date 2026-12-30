//! The tray icon as pixels: for Windows and macOS, and for trays that do not find our icons in the icon theme.
//!
//! The same shapes as the symbolic icons in `icons/`, which the packages install and trays
//! prefer, because the desktop colours those to match its panel. Pixels cannot follow the panel,
//! so they are a middle grey that stands out on light and dark ones alike.

use super::TrayIcon;

/// Width, height, and the pixels as ARGB in network byte order, row by row.
pub(crate) type Pixmap = (i32, i32, Vec<u8>);

/// The sizes drawn: panels of 16 to 48 pixels, at their usual scales.
#[cfg(any(test, target_os = "linux"))]
const SIZES: [u8; 5] = [16, 22, 24, 32, 48];
/// #808080: at least 3.9:1 on white and 5:1 on black.
const GREY: u8 = 0x80;
/// Each pixel is looked at in this many places across and down.
const SAMPLES: u8 = 4;

/// The circles of the cloud (x, y, radius), on a grid of 16 by 16.
const CLOUD: [(f32, f32, f32); 3] = [(5.4, 9.9, 2.1), (7.93, 8.5, 3.1), (10.3, 9.77, 2.25)];
/// How round the folder's corners are.
const CORNER: f32 = 1.5;

/// The icon in every size.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn pixmaps(icon: TrayIcon) -> Vec<Pixmap> {
    SIZES.iter().map(|&size| draw(icon, size)).collect()
}

/// The icon, `size` pixels wide and high.
pub(crate) fn draw(icon: TrayIcon, size: u8) -> Pixmap {
    let mut pixels = Vec::with_capacity(usize::from(size) * usize::from(size) * 4);
    let step = 16.0 / f32::from(size);
    let place = |pixel: u8, sample: u8| {
        (f32::from(pixel) + (f32::from(sample) + 0.5) / f32::from(SAMPLES)) * step
    };
    for row in 0..size {
        for column in 0..size {
            let mut covered = 0_u16;
            for down in 0..SAMPLES {
                for across in 0..SAMPLES {
                    let (x, y) = (place(column, across), place(row, down));
                    covered += u16::from(on_folder(x, y) && !in_cloud(x, y) || on_mark(icon, x, y));
                }
            }
            let all = u16::from(SAMPLES) * u16::from(SAMPLES);
            let opacity = u8::try_from(covered * 255 / all).unwrap_or(u8::MAX);
            pixels.extend([opacity, GREY, GREY, GREY]);
        }
    }
    (i32::from(size), i32::from(size), pixels)
}

/// Whether the point is on the folder: its body, or the tab at its upper left with a slanted end.
fn on_folder(x: f32, y: f32) -> bool {
    let rounded = |left: f32, top: f32, right: f32, bottom: f32| {
        let across = (left + CORNER - x).max(x - right + CORNER).max(0.0);
        let down = (top + CORNER - y).max(y - bottom + CORNER).max(0.0);
        across.hypot(down) <= CORNER
    };
    let on_tab = rounded(1.0, 2.0, 9.0, 8.0) && x <= 4.0 + y;
    on_tab || rounded(1.0, 3.5, 15.0, 14.0)
}

/// Whether the point is in the cloud, which is cut out of the folder.
fn in_cloud(x: f32, y: f32) -> bool {
    let between = (5.4..10.6).contains(&x) && (8.5..12.0).contains(&y);
    let mut circles = CLOUD.iter();
    between || circles.any(|&(cx, cy, radius)| (x - cx).hypot(y - cy) <= radius)
}

/// Whether the point is on the mark inside the cloud.
fn on_mark(icon: TrayIcon, x: f32, y: f32) -> bool {
    let within = |left: f32, top: f32, right: f32, bottom: f32| {
        (left..right).contains(&x) && (top..bottom).contains(&y)
    };
    match icon {
        TrayIcon::Idle => false,
        TrayIcon::Syncing => {
            let head = (7.0..9.5).contains(&y) && (x - 8.0).abs() <= y - 7.0;
            head || within(7.0, 9.5, 9.0, 11.0)
        }
        TrayIcon::Paused => within(6.0, 8.0, 7.0, 11.0) || within(9.0, 8.0, 10.0, 11.0),
        TrayIcon::Attention => within(7.0, 7.0, 9.0, 9.0) || within(7.0, 10.0, 9.0, 11.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [TrayIcon; 4] = [
        TrayIcon::Idle,
        TrayIcon::Syncing,
        TrayIcon::Paused,
        TrayIcon::Attention,
    ];

    /// The opacity of each pixel of the smallest size, as rows of `.`, `+` and `#`.
    fn rows(icon: TrayIcon) -> Vec<String> {
        let (width, _, pixels) = draw(icon, 16);
        pixels
            .chunks(usize::try_from(width).unwrap() * 4)
            .map(|row| {
                row.chunks(4)
                    .map(|pixel| match pixel[0] {
                        0..=63 => '.',
                        64..=191 => '+',
                        _ => '#',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_size_is_whole_and_leaves_the_corners_empty() {
        for icon in ALL {
            for (width, height, pixels) in pixmaps(icon) {
                let side = usize::try_from(width).unwrap();
                assert_eq!(width, height);
                assert_eq!(pixels.len(), side * side * 4);
                assert_eq!(pixels[0], 0);
                assert_eq!(pixels[pixels.len() - 4], 0);
            }
        }
    }

    #[test]
    fn the_marks_differ() {
        let drawn: Vec<_> = ALL.iter().map(|&icon| rows(icon)).collect();
        for (index, one) in drawn.iter().enumerate() {
            for other in &drawn[index + 1..] {
                assert_ne!(one, other);
            }
        }
    }

    #[test]
    fn the_pause_mark_is_two_bars_in_a_cloud_cut_out_of_a_folder() {
        let rows = rows(TrayIcon::Paused);
        assert_eq!(rows[9], ".##+..#..#..+##.");
        // The folder under the cloud, and nothing under it.
        assert_eq!(&rows[12][2..14], "#".repeat(12));
        assert_eq!(rows[14], ".".repeat(16));
        // The tab is at the left only.
        assert_eq!(&rows[2][3..6], "###");
        assert_eq!(&rows[2][8..], "........");
    }
}
