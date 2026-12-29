//! Compares the editor window with a reference image. It needs a display and a GPU, so it only
//! runs on request:
//!
//! ```sh
//! cargo test -p sample_project --test editor_screenshot -- --ignored
//! ```
//!
//! After an intended change, set `UPDATE_SCREENSHOT=1` to replace the reference, and look at it.

use std::{path::Path, process::Command};

/// The status bar shows the current commit.
const STATUS_BAR: u32 = 28;
/// Largest difference of a color channel that counts as equal.
const TOLERANCE: u8 = 24;
/// Share of the pixels that may differ, for edges drawn differently by another GPU.
const ALLOWED: f64 = 0.005;

#[test]
#[ignore = "needs a display and a GPU"]
fn editor_window_matches_the_reference() {
    let state = tempfile::tempdir().unwrap();
    let actual = state.path().join("editor.png");
    let status = Command::new(env!("CARGO_BIN_EXE_sample_project"))
        .arg("--editor")
        .env("BEVY_EDITOR_SCREENSHOT", &actual)
        .env("BEVY_EDITOR_STATE_DIR", state.path())
        .status()
        .unwrap();
    assert!(status.success());

    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/editor.png");
    if std::env::var_os("UPDATE_SCREENSHOT").is_some() {
        std::fs::copy(&actual, &reference).unwrap();
        return;
    }
    let expected = image::open(&reference).unwrap().into_rgb8();
    let shown = image::open(&actual).unwrap().into_rgb8();
    assert_eq!(shown.dimensions(), expected.dimensions(), "window size");
    let height = expected.height() - STATUS_BAR;
    let different = expected
        .enumerate_pixels()
        .filter(|(x, y, pixel)| {
            let other = shown.get_pixel(*x, *y);
            *y < height && (0..3).any(|i| pixel[i].abs_diff(other[i]) > TOLERANCE)
        })
        .count();
    let share = different as f64 / f64::from(expected.width() * height);
    if share > ALLOWED {
        let kept = std::env::temp_dir().join("bevy-editor-screenshot.png");
        std::fs::copy(&actual, &kept).unwrap();
        panic!(
            "{:.2}% of the pixels differ. Compare {} with {}",
            share * 100.0,
            kept.display(),
            reference.display()
        );
    }
}
