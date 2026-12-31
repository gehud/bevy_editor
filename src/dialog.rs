//! Messages, questions and file pickers that do not block the editor.
//!
//! Each takes a function that runs with the answer. Messages and questions are drawn by the
//! editor. File pickers are the system's own, running in the background. Until the answer comes, the
//! rest of the editor accepts no input. Requests made meanwhile wait in line.

use std::{collections::VecDeque, path::PathBuf};

use bevy::{
    feathers::controls::{FeathersTextInput, FeathersTextInputContainer},
    input::keyboard::{Key, KeyboardInput},
    input_focus::{AutoFocus, FocusedInput, InputFocus, tab_navigation::TabGroup},
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    text::{EditableText, TextEdit},
    ui_widgets::{Activate, ScrollArea},
};
use rfd::AsyncFileDialog;

use crate::ui::{
    DialogButton, EditorRoot, dialog_button, dialog_layer, dialog_text, dialog_title, editor_colors,
};

type FileTask = Task<Option<Vec<PathBuf>>>;
type Then<T> = Box<dyn FnOnce(&mut World, Option<T>) + Send + Sync>;

#[derive(Resource, Default)]
pub(crate) struct Dialogs {
    waiting: VecDeque<Request>,
    question: Option<Then<usize>>,
    prompt: Option<Then<String>>,
    file: Option<(FileTask, Then<Vec<PathBuf>>)>,
    /// The node that covers the editor.
    layer: Option<Entity>,
}

enum Request {
    Question {
        title: String,
        text: String,
        buttons: Vec<String>,
        then: Then<usize>,
    },
    Prompt {
        title: String,
        value: String,
        button: String,
        then: Then<String>,
    },
    File {
        picker: AsyncFileDialog,
        kind: Pick,
        then: Then<Vec<PathBuf>>,
    },
}

enum Pick {
    File,
    Files,
    Folder,
    Folders,
    Save,
}

fn request(world: &mut World, request: Request) {
    world
        .get_resource_or_init::<Dialogs>()
        .waiting
        .push_back(request);
}

/// Shows a text with an OK button.
pub(crate) fn message(world: &mut World, title: &str, text: impl Into<String>) {
    ask(world, title, text, &["OK"], |_, _| {});
}

/// Runs `then` with the index of the chosen button, or `None` if the user pressed Escape.
pub(crate) fn ask(
    world: &mut World,
    title: &str,
    text: impl Into<String>,
    buttons: &[&str],
    then: impl FnOnce(&mut World, Option<usize>) + Send + Sync + 'static,
) {
    let question = Request::Question {
        title: title.into(),
        text: text.into(),
        buttons: buttons.iter().map(ToString::to_string).collect(),
        then: Box::new(then),
    };
    request(world, question);
}

/// Asks for a short text, which starts as `value`. Nothing happens if the user cancels or leaves it
/// empty.
pub(crate) fn prompt(
    world: &mut World,
    title: &str,
    value: impl Into<String>,
    button: &str,
    then: impl FnOnce(&mut World, String) + Send + Sync + 'static,
) {
    let prompt = Request::Prompt {
        title: title.into(),
        value: value.into(),
        button: button.into(),
        then: Box::new(|world, value| {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                then(world, value);
            }
        }),
    };
    request(world, prompt);
}

/// Runs `then` with an existing file. Nothing happens if the user cancels.
pub(crate) fn open_file(
    world: &mut World,
    picker: AsyncFileDialog,
    then: impl FnOnce(&mut World, PathBuf) + Send + Sync + 'static,
) {
    pick(world, picker, Pick::File, move |world, paths| {
        if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
            then(world, path);
        }
    });
}

/// Runs `then` with one or more existing files, or folders. Nothing happens if the user cancels.
pub(crate) fn open_many(
    world: &mut World,
    picker: AsyncFileDialog,
    folders: bool,
    then: impl FnOnce(&mut World, Vec<PathBuf>) + Send + Sync + 'static,
) {
    let kind = if folders { Pick::Folders } else { Pick::Files };
    pick(world, picker, kind, move |world, paths| {
        if let Some(paths) = paths {
            then(world, paths);
        }
    });
}

/// Runs `then` with an existing folder. Nothing happens if the user cancels.
pub(crate) fn open_folder(
    world: &mut World,
    picker: AsyncFileDialog,
    then: impl FnOnce(&mut World, PathBuf) + Send + Sync + 'static,
) {
    pick(world, picker, Pick::Folder, move |world, paths| {
        if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
            then(world, path);
        }
    });
}

/// Runs `then` with a path to write to, or `None` if the user cancels.
pub(crate) fn save_file(
    world: &mut World,
    picker: AsyncFileDialog,
    then: impl FnOnce(&mut World, Option<PathBuf>) + Send + Sync + 'static,
) {
    pick(world, picker, Pick::Save, |world, paths| {
        then(world, paths.and_then(|paths| paths.into_iter().next()));
    });
}

fn pick(
    world: &mut World,
    picker: AsyncFileDialog,
    kind: Pick,
    then: impl FnOnce(&mut World, Option<Vec<PathBuf>>) + Send + Sync + 'static,
) {
    let then = Box::new(then);
    request(world, Request::File { picker, kind, then });
}

/// Whether a dialog is open or about to open.
pub(crate) fn is_open(dialogs: Option<Res<Dialogs>>) -> bool {
    dialogs.is_some_and(|dialogs| dialogs.is_busy())
}

impl Dialogs {
    pub fn is_busy(&self) -> bool {
        !self.waiting.is_empty() || self.is_showing()
    }

    fn is_showing(&self) -> bool {
        self.question.is_some() || self.prompt.is_some() || self.file.is_some()
    }
}

/// Opens the next dialog and collects the result of a file picker.
pub(crate) fn update(world: &mut World) {
    let mut dialogs = world.get_resource_or_init::<Dialogs>();
    if let Some((task, _)) = &mut dialogs.file
        && let Some(paths) = check_ready(task)
    {
        let (_, then) = dialogs.file.take().unwrap();
        close_layer(world);
        then(world, paths);
        return;
    }
    if dialogs.is_showing() || dialogs.waiting.is_empty() {
        return;
    }
    let Ok(root) = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)
    else {
        return;
    };
    let mut dialogs = world.resource_mut::<Dialogs>();
    let layer = match dialogs.waiting.pop_front().unwrap() {
        Request::Question {
            title,
            text,
            buttons,
            then,
        } => {
            dialogs.question = Some(then);
            world
                .commands()
                .spawn(ChildOf(root))
                .apply_scene(question_scene(title, text, buttons))
                .id()
        }
        Request::Prompt {
            title,
            value,
            button,
            then,
        } => {
            dialogs.prompt = Some(then);
            world
                .commands()
                .spawn(ChildOf(root))
                .apply_scene(prompt_scene(title, value, button))
                .id()
        }
        Request::File { picker, kind, then } => {
            let task = IoTaskPool::get().spawn(async move {
                let files = match kind {
                    Pick::File => picker.pick_file().await.map(|file| vec![file]),
                    Pick::Files => picker.pick_files().await,
                    Pick::Folder => picker.pick_folder().await.map(|folder| vec![folder]),
                    Pick::Folders => picker.pick_folders().await,
                    Pick::Save => picker.save_file().await.map(|file| vec![file]),
                }?;
                let paths = files.iter().map(|file| file.path().to_owned());
                Some(paths.collect())
            });
            dialogs.file = Some((task, then));
            world
                .commands()
                .spawn(ChildOf(root))
                .apply_scene(dialog_layer(Vec::new()))
                .id()
        }
    };
    world.flush();
    world.resource_mut::<Dialogs>().layer = Some(layer);
}

fn close_layer(world: &mut World) {
    if let Some(layer) = world.resource_mut::<Dialogs>().layer.take() {
        world.despawn(layer);
    }
    if let Some(mut focus) = world.get_resource_mut::<InputFocus>() {
        focus.clear();
    }
}

/// Answers the open question.
pub(crate) fn answer(world: &mut World, choice: Option<usize>) {
    if let Some(then) = world.resource_mut::<Dialogs>().question.take() {
        close_layer(world);
        then(world, choice);
    }
}

fn answer_prompt(world: &mut World, value: Option<String>) {
    if let Some(then) = world.resource_mut::<Dialogs>().prompt.take() {
        close_layer(world);
        then(world, value);
    }
}

/// Types an answer into the next prompt, without any UI.
#[cfg(test)]
pub(crate) fn answer_prompt_with(world: &mut World, value: &str) {
    let request = world.resource_mut::<Dialogs>().waiting.pop_front();
    let Some(Request::Prompt { then, .. }) = request else {
        panic!("no prompt is waiting");
    };
    then(world, Some(value.into()));
}

/// Answers the next question by the text of its button, without any UI.
#[cfg(test)]
pub(crate) fn answer_with(world: &mut World, button: &str) {
    let Some(Request::Question { buttons, then, .. }) =
        world.resource_mut::<Dialogs>().waiting.pop_front()
    else {
        panic!("no question is waiting");
    };
    let choice = buttons.iter().position(|title| title == button);
    assert!(choice.is_some(), "{button} is not one of {buttons:?}");
    then(world, choice);
}

fn question_scene(title: String, text: String, buttons: Vec<String>) -> impl Scene {
    let buttons: Vec<Box<dyn Scene>> = buttons
        .into_iter()
        .enumerate()
        .map(|(index, title)| -> Box<dyn Scene> {
            let button = DialogButton(index);
            // The first button is the default.
            let focus = (index == 0).then_some(bsn! { AutoFocus });
            Box::new(bsn! {
                @dialog_button(title)
                button
                @{focus}
                on(press_button)
            })
        })
        .collect();
    let content: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
        TabGroup { modal: true }
        Node {
            width: px(460),
            max_width: percent(95),
            max_height: percent(80),
            flex_direction: FlexDirection::Column,
            row_gap: px(12),
            padding: UiRect::all(px(18)),
            border_radius: BorderRadius::all(px(8)),
        }
        BackgroundColor(editor_colors::PANE_BG)
        on(cancel_with_escape)
        Children [
            @dialog_title(title)
            --
            Node { min_height: px(0), flex_direction: FlexDirection::Column, overflow: Overflow::scroll_y() }
            ScrollArea
            Children [ @dialog_text(text) ]
            --
            Node { column_gap: px(8), justify_content: JustifyContent::End, flex_shrink: 0.0 }
            Children [ {buttons} ]
        ]
    })];
    dialog_layer(content)
}

/// The text field of a prompt, with the text it starts with.
#[derive(Component, Clone, Default)]
pub(crate) struct PromptField(String);

fn prompt_scene(title: String, value: String, button: String) -> impl Scene {
    let field = PromptField(value);
    let content: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
        TabGroup { modal: true }
        Node {
            width: px(400),
            max_width: percent(95),
            flex_direction: FlexDirection::Column,
            row_gap: px(12),
            padding: UiRect::all(px(18)),
            border_radius: BorderRadius::all(px(8)),
        }
        BackgroundColor(editor_colors::PANE_BG)
        on(prompt_keys)
        Children [
            @dialog_title(title)
            --
            @FeathersTextInputContainer
            Node { height: px(28), padding: UiRect::horizontal(px(8)), flex_grow: 0.0 }
            Children [
                @FeathersTextInput
                field
                AutoFocus
            ]
            --
            Node { column_gap: px(8), justify_content: JustifyContent::End, flex_shrink: 0.0 }
            Children [
                @dialog_button(button)
                on(accept_prompt)
                --
                @dialog_button("Cancel".to_owned())
                on(cancel_prompt)
            ]
        ]
    })];
    dialog_layer(content)
}

/// Fills the text field and selects its text.
pub(crate) fn init_prompt(
    mut fields: Query<(&PromptField, &mut EditableText), Added<PromptField>>,
) {
    for (field, mut text) in &mut fields {
        text.editor_mut().set_text(&field.0);
        text.queue_edit(TextEdit::SelectAll);
    }
}

fn accept(world: &mut World) {
    let mut fields = world.query_filtered::<&EditableText, With<PromptField>>();
    let value = fields
        .iter(world)
        .next()
        .map(|text| text.value().to_string());
    answer_prompt(world, value.map(|value| value.trim().to_owned()));
}

fn accept_prompt(_: On<Activate>, mut commands: Commands) {
    commands.queue(accept);
}

fn cancel_prompt(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| answer_prompt(world, None));
}

fn prompt_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    fields: Query<(), With<PromptField>>,
    mut commands: Commands,
) {
    if !key.input.state.is_pressed() {
        return;
    }
    match key.input.logical_key {
        Key::Escape => commands.queue(|world: &mut World| answer_prompt(world, None)),
        // On a button, Enter presses the button.
        Key::Enter if fields.contains(key.focused_entity) => commands.queue(accept),
        _ => return,
    }
    key.propagate(false);
}

fn press_button(event: On<Activate>, buttons: Query<&DialogButton>, mut commands: Commands) {
    if let Ok(&DialogButton(index)) = buttons.get(event.entity) {
        commands.queue(move |world: &mut World| answer(world, Some(index)));
    }
}

fn cancel_with_escape(mut key: On<FocusedInput<KeyboardInput>>, mut commands: Commands) {
    if key.input.state.is_pressed() && key.input.logical_key == Key::Escape {
        key.propagate(false);
        commands.queue(|world: &mut World| answer(world, None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_wait_in_line_and_can_ask_another() {
        #[derive(Resource, Default)]
        struct Log(Vec<&'static str>);
        let mut world = World::new();
        world.init_resource::<Log>();
        ask(&mut world, "", "", &["Yes", "No"], |world, choice| {
            assert_eq!(choice, Some(1));
            world.resource_mut::<Log>().0.push("first");
            ask(world, "", "", &["Yes"], |world, _| {
                world.resource_mut::<Log>().0.push("third");
            });
        });
        ask(&mut world, "", "", &["Yes"], |world, _| {
            world.resource_mut::<Log>().0.push("second");
        });
        // Without the editor's window, dialogs stay in line.
        update(&mut world);
        answer_with(&mut world, "No");
        answer_with(&mut world, "Yes");
        assert!(world.resource::<Dialogs>().is_busy());
        answer_with(&mut world, "Yes");
        assert!(!world.resource::<Dialogs>().is_busy());
        assert_eq!(world.resource::<Log>().0, ["first", "second", "third"]);
    }
}
