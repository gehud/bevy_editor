//! Fits the text of input fields to their size.
//!
//! The line of a `FeathersNumberInput` is as high as a row of `bevy_feathers`. In the lower fields
//! of the editor it does not fit, so the text would be too low, and scroll up when it gets focus.

use bevy::{
    feathers::controls::{FeathersNumberInput, FeathersTextInput, FeathersTextInputPlaceholder},
    prelude::*,
    text::{EditableText, LineHeight, TextCursorStyle},
};

use super::style::ink;

/// The line height of all input fields, in pixels.
const LINE: f32 = 16.0;
/// The font size of all input fields, in pixels. The width of the cursor is relative to it.
const FONT: f32 = 13.0;

type Input = (
    &'static ComputedNode,
    &'static ChildOf,
    &'static mut Node,
    &'static mut EditableText,
    &'static mut LineHeight,
    &'static mut TextCursorStyle,
);

pub(super) fn fit(
    mut inputs: Query<Input, (With<FeathersTextInput>, Changed<ComputedNode>)>,
    numbers: Query<(), With<FeathersNumberInput>>,
    placeholders: Query<&Children, Added<FeathersTextInputPlaceholder>>,
    mut labels: Query<&mut LineHeight, Without<FeathersTextInput>>,
    containers: Query<&Children>,
    mut axes: Query<&mut Node, Without<FeathersTextInput>>,
) {
    for (computed, parent, mut node, mut text, mut line, mut cursor) in &mut inputs {
        line.set_if_neq(LineHeight::Px(LINE));
        // The blue of the theme is too dark for a thin cursor.
        if cursor.color != ink::F2F2 {
            cursor.color = ink::F2F2;
        }
        // One pixel of the interface, but always whole pixels of the display.
        let pixels = (1.0 / computed.inverse_scale_factor).round().max(1.0);
        let width = pixels / FONT;
        if text.cursor_width != width {
            text.cursor_width = width;
        }
        // Number fields fill their container, so that all of it can be dragged.
        if numbers.contains(parent.parent()) {
            // The letter of an axis leaves more room for the digits.
            let axis = containers.get(parent.parent()).ok();
            if let Some(mut axis) = axis.and_then(|all| axes.get_mut(all[0]).ok())
                && axis.padding == UiRect::horizontal(px(6))
            {
                axis.padding = UiRect::horizontal(px(3));
            }
            let height = computed.size.y * computed.inverse_scale_factor;
            let space = ((height - LINE) / 2.0).max(0.0);
            let padding = UiRect::vertical(px(space));
            if height > 0.0 && node.padding != padding {
                node.padding = padding;
            }
        }
    }
    for children in &placeholders {
        for &child in children {
            if let Ok(mut line) = labels.get_mut(child) {
                line.set_if_neq(LineHeight::Px(LINE));
            }
        }
    }
}
