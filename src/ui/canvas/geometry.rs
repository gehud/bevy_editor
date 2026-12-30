//! How moving and resizing a UI node changes its [`Node`].

use bevy::prelude::*;

/// What a node needs to know about its surroundings, in pixels of the game's screen.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    pub rect: Rect,
    /// The box of the parent that positions and percentages refer to.
    pub parent: Rect,
    pub screen: Vec2,
    pub em: f32,
    pub rem: f32,
}

impl Frame {
    /// How many pixels one unit of the value is. `None` for `Auto`.
    fn unit(&self, value: Val, base: f32) -> Option<f32> {
        Some(match value {
            Val::Auto => return None,
            Val::Px(_) => 1.0,
            Val::Percent(_) => base / 100.0,
            Val::Vw(_) => self.screen.x / 100.0,
            Val::Vh(_) => self.screen.y / 100.0,
            Val::VMin(_) => self.screen.min_element() / 100.0,
            Val::VMax(_) => self.screen.max_element() / 100.0,
            Val::Em(_) => self.em,
            Val::Rem(_) => self.rem,
        })
    }

    pub fn pixels(&self, value: Val, base: f32) -> Option<f32> {
        let unit = self.unit(value, base)?;
        Some(number(value) * unit)
    }

    /// A length in the same unit. `Auto` becomes pixels.
    fn length(&self, like: Val, pixels: f32, base: f32) -> Val {
        let unit = self.unit(like, base).filter(|unit| *unit > f32::EPSILON);
        let tenths = |value: f32| (value * 10.0).round() / 10.0;
        let hundredths = |value: f32| (value * 100.0).round() / 100.0;
        match (like, unit) {
            (Val::Percent(_), Some(unit)) => Val::Percent(tenths(pixels / unit)),
            (Val::Vw(_), Some(unit)) => Val::Vw(tenths(pixels / unit)),
            (Val::Vh(_), Some(unit)) => Val::Vh(tenths(pixels / unit)),
            (Val::VMin(_), Some(unit)) => Val::VMin(tenths(pixels / unit)),
            (Val::VMax(_), Some(unit)) => Val::VMax(tenths(pixels / unit)),
            (Val::Em(_), Some(unit)) => Val::Em(hundredths(pixels / unit)),
            (Val::Rem(_), Some(unit)) => Val::Rem(hundredths(pixels / unit)),
            _ => Val::Px(pixels.round()),
        }
    }

    /// Moves the edge that a position measures from the start (or from the end) of the parent.
    fn moved(&self, value: Val, by: f32, base: f32) -> Val {
        match self.pixels(value, base) {
            Some(pixels) if by != 0.0 => self.length(value, pixels + by, base),
            _ => value,
        }
    }
}

fn number(value: Val) -> f32 {
    match value {
        Val::Auto => 0.0,
        Val::Px(value)
        | Val::Percent(value)
        | Val::Vw(value)
        | Val::Vh(value)
        | Val::VMin(value)
        | Val::VMax(value)
        | Val::Em(value)
        | Val::Rem(value) => value,
    }
}

/// Gives a node another place and size. Values keep their units, and the sides that are set stay
/// the ones that are set. A node in the flow of its parent only changes its size.
pub(super) fn place(node: &Node, frame: &Frame, to: Rect) -> Node {
    let mut placed = node.clone();
    let (from, parent) = (frame.rect, frame.parent.size());
    if node.position_type == PositionType::Absolute {
        let start = to.min - from.min;
        let end = to.max - from.max;
        for (low, high, value, start, end, base) in [
            (
                &mut placed.left,
                &mut placed.right,
                from.min.x - frame.parent.min.x,
                start.x,
                end.x,
                parent.x,
            ),
            (
                &mut placed.top,
                &mut placed.bottom,
                from.min.y - frame.parent.min.y,
                start.y,
                end.y,
                parent.y,
            ),
        ] {
            if *low == Val::Auto && *high == Val::Auto {
                if start != 0.0 {
                    *low = frame.length(Val::Auto, value + start, base);
                }
                continue;
            }
            *low = frame.moved(*low, start, base);
            *high = frame.moved(*high, -end, base);
        }
    }
    let grown = to.size() - from.size();
    let stretched = |low: Val, high: Val, size: Val| {
        node.position_type == PositionType::Absolute
            && low != Val::Auto
            && high != Val::Auto
            && size == Val::Auto
    };
    if grown.x != 0.0 && !stretched(node.left, node.right, node.width) {
        placed.width = frame.length(node.width, to.width(), parent.x);
    }
    if grown.y != 0.0 && !stretched(node.top, node.bottom, node.height) {
        placed.height = frame.length(node.height, to.height(), parent.y);
    }
    placed
}

/// Takes a node out of the flow of its parent without moving it, or puts it back.
pub(super) fn set_free(node: &mut Node, frame: &Frame, free: bool) {
    if free {
        node.position_type = PositionType::Absolute;
        let place = frame.rect.min - frame.parent.min;
        (node.left, node.top) = (px(place.x.round()), px(place.y.round()));
        (node.right, node.bottom) = (Val::Auto, Val::Auto);
        // Without its margin, it would be somewhere else.
        node.margin = UiRect::ZERO;
    } else {
        node.position_type = PositionType::Relative;
        (node.left, node.top) = (Val::Auto, Val::Auto);
        (node.right, node.bottom) = (Val::Auto, Val::Auto);
    }
}

/// Which edges a handle moves: -1 for left or top, 1 for right or bottom.
pub(super) const HANDLES: [IVec2; 8] = [
    IVec2::new(-1, -1),
    IVec2::new(0, -1),
    IVec2::new(1, -1),
    IVec2::new(1, 0),
    IVec2::new(1, 1),
    IVec2::new(0, 1),
    IVec2::new(-1, 1),
    IVec2::new(-1, 0),
];

/// The rectangle after dragging a handle, or all of it for a zero handle.
pub(super) fn drag(rect: Rect, handle: IVec2, by: Vec2) -> Rect {
    if handle == IVec2::ZERO {
        return Rect {
            min: rect.min + by,
            max: rect.max + by,
        };
    }
    let mut rect = rect;
    for axis in 0..2 {
        match handle[axis] {
            -1 => rect.min[axis] = (rect.min[axis] + by[axis]).min(rect.max[axis]),
            1 => rect.max[axis] = (rect.max[axis] + by[axis]).max(rect.min[axis]),
            _ => {}
        }
    }
    rect
}

/// Moves the dragged edges to the edges and centers of `others` that are nearer than `reach`.
/// Returns the lines that now match: the axis, and the place on it.
pub(super) fn snap(
    rect: Rect,
    handle: IVec2,
    others: &[Rect],
    reach: f32,
) -> (Vec2, Vec<(usize, f32)>) {
    let mut by = Vec2::ZERO;
    let mut lines = Vec::new();
    for axis in 0..2 {
        let (min, max) = (rect.min[axis], rect.max[axis]);
        let edges: &[f32] = match (handle == IVec2::ZERO, handle[axis]) {
            (true, _) => &[min, (min + max) / 2.0, max],
            (_, -1) => &[min],
            (_, 1) => &[max],
            _ => &[],
        };
        let nearest = others
            .iter()
            .flat_map(|other| {
                let (min, max) = (other.min[axis], other.max[axis]);
                [min, (min + max) / 2.0, max]
            })
            .flat_map(|line| edges.iter().map(move |edge| (line, line - edge)))
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        if let Some((line, distance)) = nearest
            && distance.abs() <= reach
        {
            by[axis] = distance;
            lines.push((axis, line));
        }
    }
    (by, lines)
}

/// Where a dragged node goes among the nodes in the flow of a container: before the returned one,
/// or at the end. Lines of a wrapping container come one after the other.
pub(super) fn insertion(container: &Node, children: &[Rect], at: Vec2) -> usize {
    let row = match container.display {
        Display::Flex => matches!(
            container.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        ),
        Display::Grid => true,
        _ => false,
    };
    let reversed = matches!(
        container.flex_direction,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    ) && container.display == Display::Flex;
    let (main, cross) = if row { (0, 1) } else { (1, 0) };
    let after = |rect: &Rect| {
        let later = if at[cross] > rect.max[cross] {
            true
        } else if at[cross] < rect.min[cross] {
            false
        } else {
            (at[main] > rect.center()[main]) != reversed
        };
        // Without lines, only the place along the row or column matters.
        if children
            .iter()
            .any(|other| other.min[cross] >= rect.max[cross] || other.max[cross] <= rect.min[cross])
        {
            later
        } else {
            (at[main] > rect.center()[main]) != reversed
        }
    };
    children
        .iter()
        .position(|rect| !after(rect))
        .unwrap_or(children.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rect: Rect) -> Frame {
        Frame {
            rect,
            parent: Rect::new(100.0, 100.0, 500.0, 300.0),
            screen: Vec2::new(1280.0, 720.0),
            em: 20.0,
            rem: 16.0,
        }
    }

    #[test]
    fn moving_keeps_units_and_sides() {
        let rect = Rect::new(140.0, 120.0, 180.0, 160.0);
        let node = Node {
            position_type: PositionType::Absolute,
            left: percent(10),
            bottom: px(140),
            ..default()
        };
        let moved = place(
            &node,
            &frame(rect),
            drag(rect, IVec2::ZERO, vec2(20.0, 5.0)),
        );
        assert_eq!((moved.left, moved.right), (percent(15), Val::Auto));
        assert_eq!((moved.top, moved.bottom), (Val::Auto, px(135)));
        assert_eq!((moved.width, moved.height), (Val::Auto, Val::Auto));

        let unplaced = Node {
            position_type: PositionType::Absolute,
            ..default()
        };
        let moved = place(&unplaced, &frame(rect), drag(rect, IVec2::ZERO, Vec2::X));
        assert_eq!((moved.left, moved.top), (px(41), Val::Auto));
    }

    #[test]
    fn resizing_moves_only_the_dragged_side() {
        let rect = Rect::new(140.0, 120.0, 180.0, 160.0);
        let mut node = Node {
            position_type: PositionType::Absolute,
            left: px(40),
            top: px(20),
            width: percent(10),
            ..default()
        };
        let sized = |node: &Node, handle, by| place(node, &frame(rect), drag(rect, handle, by));
        let wider = sized(&node, IVec2::NEG_X, vec2(-20.0, 9.0));
        assert_eq!((wider.left, wider.width), (px(20), percent(15)));
        assert_eq!((wider.top, wider.height), (px(20), Val::Auto));
        // Between two sides, the sides decide the size.
        (node.right, node.width) = (px(320), Val::Auto);
        let wider = sized(&node, IVec2::X, vec2(20.0, 0.0));
        assert_eq!(
            (wider.left, wider.right, wider.width),
            (px(40), px(300), Val::Auto)
        );
        // In the flow, only the size changes.
        node.position_type = PositionType::Relative;
        let wider = sized(&node, IVec2::NEG_ONE, vec2(-20.0, -10.0));
        assert_eq!((wider.left, wider.right), (px(40), px(320)));
        assert_eq!((wider.width, wider.height), (px(60), px(50)));
        // A side cannot pass the other one.
        assert_eq!(drag(rect, IVec2::X, vec2(-99.0, 0.0)).width(), 0.0);
    }

    #[test]
    fn edges_snap_to_other_edges() {
        let others = [Rect::new(0.0, 0.0, 100.0, 50.0)];
        let rect = Rect::new(97.0, 80.0, 137.0, 90.0);
        let (by, lines) = snap(rect, IVec2::ZERO, &others, 5.0);
        assert_eq!((by, lines), (vec2(3.0, 0.0), vec![(0, 100.0)]));
        assert_eq!(snap(rect, IVec2::X, &others, 5.0).0, Vec2::ZERO);
    }

    #[test]
    fn dropped_nodes_find_their_place() {
        let mut container = Node::default();
        let row = [
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(20.0, 0.0, 30.0, 10.0),
        ];
        let place = |container: &Node, children: &[Rect], x, y| {
            insertion(container, children, Vec2::new(x, y))
        };
        assert_eq!(place(&container, &row, 2.0, 90.0), 0);
        assert_eq!(place(&container, &row, 12.0, 5.0), 1);
        assert_eq!(place(&container, &row, 28.0, 5.0), 2);
        container.flex_direction = FlexDirection::RowReverse;
        let reversed = [row[1], row[0]];
        assert_eq!(place(&container, &reversed, 28.0, 5.0), 0);
        assert_eq!(place(&container, &reversed, 2.0, 5.0), 2);
        container.display = Display::Grid;
        let grid = [
            row[0],
            row[1],
            Rect::new(0.0, 20.0, 10.0, 30.0),
            Rect::new(20.0, 20.0, 30.0, 30.0),
        ];
        assert_eq!(place(&container, &grid, 12.0, 25.0), 3);
        assert_eq!(place(&container, &grid, 40.0, 5.0), 2);
        assert_eq!(place(&container, &grid, 40.0, 50.0), 4);
    }
}
