//! Scrollbars for everything that scrolls. They appear while the content does not fit.

use bevy::{
    ecs::template::EntityTemplate,
    feathers::controls::FeathersScrollbar,
    input_focus::AcquireFocus,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    ui::{IgnoreScroll, UiGlobalTransform, UiSystems},
    ui_widgets::{ControlOrientation, Scrollbar},
};

const THICKNESS: f32 = 6.0;
/// For strips of tabs, which have less room.
const THIN: f32 = 4.0;
const STRIP_HEIGHT: f32 = 40.0;

/// A scrollbar that this module made. It is a sibling of what it scrolls, because lists replace
/// their children.
#[derive(Component)]
struct AutoScrollbar;

/// Something that scrolls and has no scrollbar of its own.
#[derive(Component)]
struct Scrolled;

pub(super) struct ScrollbarsPlugin;

impl Plugin for ScrollbarsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (find_scrolled, place_scrollbars)
                .chain()
                .after(UiSystems::Layout),
        );
    }
}

type NewNodes = (Changed<Node>, Without<Scrolled>);

fn find_scrolled(
    nodes: Query<(Entity, &Node), NewNodes>,
    scrollbars: Query<&Scrollbar>,
    mut commands: Commands,
) {
    for (entity, node) in &nodes {
        let scrolls = [node.overflow.x, node.overflow.y].contains(&OverflowAxis::Scroll);
        if scrolls && scrollbars.iter().all(|bar| bar.target != entity) {
            commands.entity(entity).insert(Scrolled);
        }
    }
}

/// Where the scrollbar of a node is in its parent, in logical pixels, if it needs one.
/// `start` is the corner of the node.
fn bar_rect(
    vertical: bool,
    start: Vec2,
    size: Vec2,
    content: Vec2,
    scrolls: BVec2,
) -> Option<Rect> {
    // Rounding can make the content a little larger than its place.
    let overflows = scrolls & content.cmpgt(size + 1.0);
    let needed = if vertical { overflows.y } else { overflows.x };
    if !needed || size.min_element() <= 0.0 {
        return None;
    }
    let end = start + size;
    Some(if vertical {
        // The corner belongs to the other one.
        let bottom = if overflows.x { THICKNESS } else { 0.0 };
        Rect::from_corners(
            Vec2::new(end.x - THICKNESS, start.y),
            Vec2::new(end.x, end.y - bottom),
        )
    } else {
        let height = if size.y < STRIP_HEIGHT {
            THIN
        } else {
            THICKNESS
        };
        Rect::from_corners(Vec2::new(start.x, end.y - height), end)
    })
}

type Area<'a> = (
    Entity,
    &'a mut Node,
    &'a ComputedNode,
    &'a UiGlobalTransform,
    &'a ChildOf,
    Option<&'a GlobalZIndex>,
);

fn place_scrollbars(
    mut areas: Query<Area, (With<Scrolled>, Without<AutoScrollbar>)>,
    parents: Query<(&ComputedNode, &UiGlobalTransform)>,
    mut bars: Query<
        (Entity, &Scrollbar, &ChildOf, &mut Node, &mut Visibility),
        With<AutoScrollbar>,
    >,
    mut commands: Commands,
) {
    let mut wanted = HashMap::new();
    let mut known = HashSet::new();
    for (area, mut node, computed, transform, parent, z) in &mut areas {
        let Ok((parent_node, parent_transform)) = parents.get(parent.parent()) else {
            continue;
        };
        let corner = |node: &ComputedNode, transform: &UiGlobalTransform| {
            transform.translation - node.size() / 2.0
        };
        let scale = computed.inverse_scale_factor;
        let start = corner(computed, transform)
            - corner(parent_node, parent_transform)
            - parent_node.border.min_inset;
        let scrolls = BVec2::new(
            node.overflow.x == OverflowAxis::Scroll,
            node.overflow.y == OverflowAxis::Scroll,
        );
        let size = computed.size() * scale;
        // Room that was made for a scrollbar is not for the content.
        let content = (computed.content_size() + computed.scrollbar_size) * scale;
        for vertical in [false, true] {
            let rect = bar_rect(vertical, start * scale, size, content, scrolls);
            // Most views have some space at the side, where the scrollbar fits.
            let covers = computed.padding.max_inset.x * scale < THICKNESS;
            if vertical && !scrolls.x && covers {
                let room = if rect.is_some() { THICKNESS + 2.0 } else { 0.0 };
                if node.scrollbar_width != room {
                    node.scrollbar_width = room;
                }
            }
            known.insert((area, parent.parent(), vertical));
            if let Some(rect) = rect {
                wanted.insert((area, vertical), (rect, parent.parent(), z.copied()));
            }
        }
    }

    for (bar, scrollbar, parent, mut node, mut visibility) in &mut bars {
        let vertical = scrollbar.orientation == ControlOrientation::Vertical;
        if !known.contains(&(scrollbar.target, parent.parent(), vertical)) {
            commands.entity(bar).despawn();
            continue;
        }
        let shown = match wanted.remove(&(scrollbar.target, vertical)) {
            Some((rect, ..)) => {
                let placed = place(rect);
                if *node != placed {
                    *node = placed;
                }
                Visibility::Inherited
            }
            None => Visibility::Hidden,
        };
        visibility.set_if_neq(shown);
    }

    for ((area, vertical), (rect, parent, z)) in wanted {
        let orientation = if vertical {
            ControlOrientation::Vertical
        } else {
            ControlOrientation::Horizontal
        };
        let node = place(rect);
        let mut bar = commands.spawn((AutoScrollbar, ChildOf(parent)));
        bar.apply_scene(bsn! {
            @FeathersScrollbar { @target: {EntityTemplate::from(area)}, @orientation: orientation, @auto_hide: false }
            IgnoreScroll(BVec2::TRUE)
            ZIndex(1)
        })
        .insert(node)
        .observe(scroll_target)
        .observe(|mut click: On<PointerClick>| click.propagate(false))
        // Scrolling takes the focus from nothing. Menus would close without it.
        .observe(|mut focus: On<AcquireFocus>| focus.propagate(false));
        // A popup is above its siblings, and so is its scrollbar.
        if let Some(z) = z {
            bar.insert((z, bevy::ui::OverrideClip));
        }
    }
}

fn place(rect: Rect) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: px(rect.min.x),
        top: px(rect.min.y),
        width: px(rect.width()),
        height: px(rect.height()),
        border_radius: BorderRadius::all(px(3)),
        ..default()
    }
}

/// The wheel works above the scrollbar too.
fn scroll_target(mut scroll: On<PointerScroll>, bars: Query<&Scrollbar>, mut commands: Commands) {
    if let Ok(bar) = bars.get(scroll.entity) {
        scroll.propagate(false);
        let mut event = scroll.event().clone();
        event.entity = bar.target;
        commands.trigger(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_appear_where_content_does_not_fit() {
        let start = Vec2::new(10.0, 20.0);
        let size = Vec2::new(100.0, 200.0);
        let bar = |vertical, content, scrolls| bar_rect(vertical, start, size, content, scrolls);
        let tall = Vec2::new(100.5, 500.0);
        assert_eq!(bar(true, size, BVec2::TRUE), None);
        assert_eq!(
            bar(true, tall, BVec2::TRUE),
            Some(Rect::new(104.0, 20.0, 110.0, 220.0))
        );
        assert_eq!(bar(false, tall, BVec2::TRUE), None);
        assert_eq!(bar(true, tall, BVec2::new(true, false)), None);
        // Two bars do not overlap.
        let both = Vec2::splat(500.0);
        let (right, bottom) = (bar(true, both, BVec2::TRUE), bar(false, both, BVec2::TRUE));
        assert!(right.unwrap().intersect(bottom.unwrap()).is_empty());
    }
}
