//! Paths of the editor's icons: SVGs from the design, in `assets/icons/`.
//!
//! Icons are named by what they look like, not by what they mean. Most are drawn as
//! single-color masks and tinted where used (see [`super::style::icon`]).

macro_rules! icons {
    ($($(#[$doc:meta])* $name:ident = $file:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = concat!("embedded://bevy_editor/icons/", $file);)*

        /// The files of all icons, relative to the `assets` folder.
        pub(crate) const FILES: &[(&str, &[u8])] = &[$((
            concat!("icons/", $file),
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/", $file)),
        )),*];
    };
}

icons! {
    BOX = "box.svg";
    /// A scene instance.
    BOX_FILLED = "box-filled.svg";
    /// An instance of a model file.
    BOX_MODEL = "box-model.svg";
    BOX_LARGE = "box-large.svg";
    CHEVRON_DOWN = "chevron-down.svg";
    CHEVRON_LEFT = "chevron-left.svg";
    CHEVRON_RIGHT = "chevron-right.svg";
    CIRCLE_FILLED = "circle-filled.svg";
    CIRCLE_X = "circle-x.svg";
    DOT = "dot.svg";
    ELLIPSIS = "ellipsis.svg";
    EYE = "eye.svg";
    EYE_OFF = "eye-off.svg";
    FILE = "file.svg";
    FILE_IMAGE = "file-image.svg";
    FILE_SMALL = "file-small.svg";
    FOLDER_FILLED = "folder-filled.svg";
    FUNNEL = "funnel.svg";
    GIT_PULL_REQUEST_ARROW = "git-pull-request-arrow.svg";
    GRIP_VERTICAL = "grip-vertical.svg";
    LIGHTBULB = "lightbulb.svg";
    LOCK = "lock.svg";
    LOCK_OPEN = "lock-open.svg";
    MAGNET = "magnet.svg";
    MINUS = "minus.svg";
    MOVE_3D = "move-3d.svg";
    MOVE_3D_SMALL = "move-3d-small.svg";
    PACKAGE_PLUS = "package-plus.svg";
    PAUSE = "pause.svg";
    PLAY = "play.svg";
    PLUS = "plus.svg";
    ROTATE_3D = "rotate-3d.svg";
    SCALE_3D = "scale-3d.svg";
    SEARCH = "search.svg";
    SHAPES = "shapes.svg";
    SQUARE = "square.svg";
    SQUARES_OVERLAPPING = "squares-overlapping.svg";
    STAR = "star.svg";
    TAB_CORNER = "tab-corner.svg";
    TRIANGLE_ALERT = "triangle-alert.svg";
    VIDEO = "video.svg";
    X_SMALL = "x-small.svg";
    X = "x.svg";
    /// The Bevy birds, in their own colors.
    BEVY_LOGO = "bevy-logo.svg";
    /// Select tool in its active state; full color (background and shadow included).
    SELECT_TOOL = "select-tool.svg";
}
