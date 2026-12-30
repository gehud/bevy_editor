//! Buttons that change their colors while they are hovered, pressed or disabled.

use bevy::{
    ecs::system::SystemParam,
    picking::hover::Hovered,
    prelude::*,
    ui::{InteractionDisabled, Pressed, UiSystems},
    ui_widgets::Button,
};

/// Makes a UI node a button and gives it other colors while it is hovered, pressed or disabled.
/// Otherwise it has the colors of its own components. Observe [`Activate`] to react to a click, and
/// insert [`InteractionDisabled`] to disable it.
///
/// [`Activate`]: bevy::ui_widgets::Activate
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Button, Hovered)]
pub struct StateColors {
    pub hovered: Look,
    pub pressed: Look,
    pub disabled: Look,
}

/// Colors that replace the normal ones. `None` keeps a color as it is.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct Look {
    pub background: Option<Color>,
    pub border: Option<Color>,
    /// The color of all text in the button.
    pub text: Option<Color>,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    Disabled,
}

impl StateColors {
    #[doc(hidden)]
    pub fn look(&self, state: ButtonState) -> Look {
        match state {
            ButtonState::Normal => Look::default(),
            ButtonState::Hovered => self.hovered,
            ButtonState::Pressed => self.pressed,
            ButtonState::Disabled => self.disabled,
        }
    }
}

/// The colors that a look replaced.
#[doc(hidden)]
#[derive(Component, Clone, Debug, Default)]
pub struct ReplacedColors {
    state: ButtonState,
    backgrounds: Vec<(Entity, BackgroundColor)>,
    borders: Vec<(Entity, BorderColor)>,
    texts: Vec<(Entity, TextColor)>,
}

#[doc(hidden)]
#[derive(SystemParam)]
pub struct Looks<'w, 's> {
    backgrounds: Query<'w, 's, &'static mut BackgroundColor>,
    borders: Query<'w, 's, &'static mut BorderColor>,
    texts: Query<'w, 's, &'static mut TextColor>,
    children: Query<'w, 's, &'static Children>,
}

impl Looks<'_, '_> {
    pub fn apply(&mut self, button: Entity, look: Look) -> ReplacedColors {
        let mut replaced = ReplacedColors::default();
        if let Some(color) = look.background
            && let Ok(mut background) = self.backgrounds.get_mut(button)
        {
            replaced.backgrounds.push((button, *background));
            background.0 = color;
        }
        if let Some(color) = look.border
            && let Ok(mut border) = self.borders.get_mut(button)
        {
            replaced.borders.push((button, *border));
            *border = BorderColor::all(color);
        }
        if let Some(color) = look.text {
            let inside = self.children.iter_descendants(button);
            for entity in std::iter::once(button).chain(inside) {
                if let Ok(mut text) = self.texts.get_mut(entity) {
                    replaced.texts.push((entity, *text));
                    text.0 = color;
                }
            }
        }
        replaced
    }

    pub fn restore(&mut self, replaced: ReplacedColors) {
        for (entity, color) in replaced.backgrounds {
            if let Ok(mut background) = self.backgrounds.get_mut(entity) {
                *background = color;
            }
        }
        for (entity, color) in replaced.borders {
            if let Ok(mut border) = self.borders.get_mut(entity) {
                *border = color;
            }
        }
        for (entity, color) in replaced.texts {
            if let Ok(mut text) = self.texts.get_mut(entity) {
                *text = color;
            }
        }
    }
}

type ButtonData = (
    Entity,
    &'static StateColors,
    &'static Hovered,
    Has<Pressed>,
    Has<InteractionDisabled>,
    Option<&'static mut ReplacedColors>,
);

fn show_states(mut buttons: Query<ButtonData>, mut looks: Looks, mut commands: Commands) {
    for (entity, colors, hovered, pressed, disabled, replaced) in &mut buttons {
        let state = match (disabled, pressed, hovered.get()) {
            (true, ..) => ButtonState::Disabled,
            (_, true, _) => ButtonState::Pressed,
            (.., true) => ButtonState::Hovered,
            _ => ButtonState::Normal,
        };
        let shown = replaced
            .as_ref()
            .map_or(ButtonState::Normal, |replaced| replaced.state);
        if state == shown {
            continue;
        }
        let old = replaced.map(|mut replaced| std::mem::take(&mut *replaced));
        looks.restore(old.unwrap_or_default());
        let mut replaced = looks.apply(entity, colors.look(state));
        replaced.state = state;
        commands.entity(entity).insert(replaced);
    }
}

#[doc(hidden)]
pub fn add_systems(app: &mut App) {
    app.add_systems(PostUpdate, show_states.before(UiSystems::Content));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_get_their_colors_back() {
        let mut app = App::new();
        add_systems(&mut app);
        let world = app.world_mut();
        let white = BackgroundColor(Color::WHITE);
        let look = |color: Color| Look {
            background: Some(color),
            text: Some(color),
            ..default()
        };
        let colors = StateColors {
            hovered: look(Color::BLACK),
            disabled: Look::default(),
            pressed: look(Color::srgb(1.0, 0.0, 0.0)),
        };
        let button = world.spawn((Node::default(), white, colors)).id();
        let text = world.spawn((Text::new("Play"), ChildOf(button))).id();
        let shown = |app: &App| {
            let world = app.world();
            let background = world.get::<BackgroundColor>(button).unwrap().0;
            (background, world.get::<TextColor>(text).unwrap().0)
        };
        let normal = (Color::WHITE, TextColor::default().0);
        app.update();
        assert_eq!(shown(&app), normal);
        app.world_mut().entity_mut(button).insert(Hovered(true));
        app.update();
        assert_eq!(shown(&app), (Color::BLACK, Color::BLACK));
        app.world_mut().entity_mut(button).insert(Pressed);
        app.update();
        let red = Color::srgb(1.0, 0.0, 0.0);
        assert_eq!(shown(&app), (red, red));
        app.world_mut()
            .entity_mut(button)
            .insert(InteractionDisabled);
        app.update();
        assert_eq!(shown(&app), normal);
    }
}
