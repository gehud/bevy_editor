//! Runs the project's game in separate processes without the editor, and talks to them.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use bevy::{prelude::*, reflect::TypeRegistry};
use bevy_editor_runtime::{
    field::set_value,
    live::{LiveComponent, LiveEntity, parse_value},
    processing::Processing,
    session::{Report, Request, SCENE_ENV, State},
};

use crate::{
    ProjectRoot, console,
    game_runtime::{
        PROJECT_ENV,
        session::{Inspection, REPORT_PREFIX, SESSION_ENV},
    },
    project::{ProjectResult, ProjectSettings},
    scene_file::{self, SceneDocuments},
};

/// Tells each of several games which one it is, counted from 0.
const INSTANCE_ENV: &str = "BEVY_EDITOR_GAME_INSTANCE";
/// How long a game may take to exit by itself.
const EXIT_TIME: Duration = Duration::from_secs(3);

#[derive(Resource, Default)]
pub(crate) struct GameSession {
    games: Vec<Running>,
    /// The number of the game that `live` shows.
    inspected: usize,
    pub paused: bool,
    pub speed: f32,
    stopping: Option<Instant>,
    /// The scene to play when all assets are processed.
    waiting: Option<PathBuf>,
    /// The scene file that the games loaded.
    scene: PathBuf,
    watched: Option<Request>,
    /// Kept after the game ends, until the next one starts.
    pub live: Live,
}

/// What the inspected game reported last.
#[derive(Default)]
pub(crate) struct Live {
    pub inspection: Option<Inspection>,
    pub state: Option<State>,
    pub entities: Vec<LiveEntity>,
    /// Raised when `entities` changes.
    pub version: u32,
    /// The components of an entity. `None` when it does not exist.
    pub components: Option<(u64, Option<Vec<LiveComponent>>)>,
}

struct Running {
    number: usize,
    child: Child,
    input: ChildStdin,
    output: Mutex<Receiver<Output>>,
    exited: Option<(ExitStatus, Instant)>,
}

enum Output {
    Log(String),
    Report(Report),
}

impl GameSession {
    pub fn is_running(&self) -> bool {
        !self.games.is_empty()
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn label(&self) -> &'static str {
        match (self.is_running(), self.stopping.is_some(), self.paused) {
            (false, ..) if self.is_waiting() => "Processing assets…",
            (false, ..) => "Editor",
            (_, true, _) => "Stopping…",
            (_, _, true) => "Paused",
            _ => "Game running",
        }
    }

    /// The position of the inspected game and the number of games.
    pub fn inspected(&self) -> (usize, usize) {
        let position = self
            .games
            .iter()
            .position(|game| game.number == self.inspected);
        (position.unwrap_or(0), self.games.len())
    }

    /// Sends a request to the inspected game.
    pub fn send(&mut self, request: &Request) {
        let inspected = self.inspected;
        if let Some(game) = self.games.iter_mut().find(|game| game.number == inspected) {
            game.send(request);
        }
    }

    fn send_all(&mut self, request: &Request) {
        for game in &mut self.games {
            game.send(request);
        }
    }

    /// Chooses what the inspected game keeps reporting.
    pub fn watch(&mut self, entities: bool, selected: Option<u64>) {
        let request = Request::Watch { entities, selected };
        if self.is_running() && self.watched.as_ref() != Some(&request) {
            self.send(&request);
            self.watched = Some(request);
        }
    }

    fn inspect(&mut self, number: usize) {
        self.inspected = number;
        self.watched = None;
        self.live = Live {
            version: self.live.version + 1,
            ..default()
        };
    }

    /// Ends all games at once.
    fn end(&mut self) {
        self.games.clear();
        self.stopping = None;
        self.paused = false;
        self.watched = None;
        self.live.inspection = None;
        self.live.state = None;
    }

    fn receive(&mut self, world: &mut World, number: usize, report: Report) {
        if let Report::Problem(problem) = &report {
            return console::report(world, problem.clone());
        }
        if number != self.inspected {
            return;
        }
        match report {
            Report::Inspection(inspection) => self.live.inspection = Some(inspection),
            Report::State(state) => {
                self.speed = state.speed;
                self.live.state = Some(state);
            }
            Report::Entities(entities) => {
                self.live.entities = entities;
                self.live.version += 1;
            }
            Report::Components(entity, components) => {
                self.live.components = Some((entity, components));
            }
            Report::Problem(_) => {}
        }
    }
}

impl Running {
    fn send(&mut self, request: &Request) {
        if let Ok(json) = serde_json::to_string(request) {
            // A game that has just ended does not read any more. `poll` notices that.
            let _ = writeln!(self.input, "{json}").and_then(|()| self.input.flush());
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Plays the startup scene, or resumes a paused game.
pub(crate) fn play(world: &mut World) {
    let session = world.resource::<GameSession>();
    if session.is_running() {
        if session.paused {
            toggle_pause(world);
        }
        return;
    }
    let scene = startup_scene(world);
    begin(world, scene);
}

/// Plays the scene in the active tab.
pub(crate) fn play_open_scene(world: &mut World) {
    if world.resource::<GameSession>().is_running() {
        return;
    }
    let documents = world.resource::<SceneDocuments>();
    let scene = documents
        .current_path()
        .map(Path::to_owned)
        .ok_or_else(|| "Save this scene before playing it".into());
    begin(world, scene);
}

fn startup_scene(world: &World) -> ProjectResult<PathBuf> {
    let root = &world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0;
    let settings = ProjectSettings::load(root)?;
    let startup = settings
        .startup_scene
        .as_ref()
        .ok_or("Set a startup scene in Project Settings")?;
    let scene = root.join(startup);
    if !scene.is_file() {
        return Err(format!(
            "The startup scene {} does not exist. Save it before playing.",
            scene.display()
        )
        .into());
    }
    Ok(scene)
}

fn begin(world: &mut World, scene: ProjectResult<PathBuf>) {
    let scene = match scene {
        Ok(scene) => scene,
        Err(error) => return report_play_error(world, error.as_ref()),
    };
    scene_file::confirm_play(world, &scene.clone(), move |world| {
        // The game reads what the editor makes from the assets.
        if let Some(processing) = world.get_resource::<Processing>().cloned() {
            processing.find_changes();
            if processing.is_busy() {
                console::append_log(world, "Processing assets before playing…");
                world.resource_mut::<GameSession>().waiting = Some(scene);
                return;
            }
        }
        start_games(world, scene);
    });
}

fn start_games(world: &mut World, scene: PathBuf) {
    console::append_log(world, &format!("Playing {}…", scene.display()));
    match launch(world, &scene) {
        Ok(games) => {
            let mut session = world.resource_mut::<GameSession>();
            let version = session.live.version + 1;
            *session = GameSession {
                games,
                live: Live {
                    version,
                    ..default()
                },
                speed: 1.0,
                scene: scene.canonicalize().unwrap_or(scene),
                ..default()
            };
            console::append_log(world, "Game launched.");
        }
        Err(error) => report_play_error(world, error.as_ref()),
    }
}

fn report_play_error(world: &mut World, error: &dyn std::error::Error) {
    console::report(world, format!("Could not play: {error}"));
    crate::ui::project_menu::show_console(world);
}

/// Asks the games to exit. A second call ends them at once.
pub(crate) fn stop(world: &mut World) {
    let mut session = world.resource_mut::<GameSession>();
    session.waiting = None;
    if !session.is_running() {
        return;
    }
    if session.stopping.is_some() {
        return stop_now(world);
    }
    session.stopping = Some(Instant::now());
    session.send_all(&Request::Exit);
}

/// Ends the games without asking them.
pub(crate) fn stop_now(world: &mut World) {
    let mut session = world.resource_mut::<GameSession>();
    if session.is_running() {
        session.end();
        console::append_log(world, "Game stopped.");
    }
}

pub(crate) fn toggle_pause(world: &mut World) {
    let mut session = world.resource_mut::<GameSession>();
    if session.is_running() {
        session.paused = !session.paused;
        let paused = session.paused;
        session.send_all(&Request::Pause(paused));
    }
}

/// Runs one frame, and pauses the game first if necessary.
pub(crate) fn step(world: &mut World) {
    if !world.resource::<GameSession>().paused {
        return toggle_pause(world);
    }
    world.resource_mut::<GameSession>().send_all(&Request::Step);
}

/// Changes how fast time passes in the games.
pub(crate) fn set_speed(world: &mut World, speed: f32) {
    let mut session = world.resource_mut::<GameSession>();
    session.speed = speed;
    session.send_all(&Request::Speed(speed));
}

pub(crate) fn inspect_next(world: &mut World) {
    let mut session = world.resource_mut::<GameSession>();
    let (position, count) = session.inspected();
    if count > 1 {
        let number = session.games[(position + 1) % count].number;
        session.inspect(number);
    }
}

fn launch(world: &World, scene: &Path) -> ProjectResult<Vec<Running>> {
    let root = &world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0;
    let settings = ProjectSettings::load(root)?;
    (0..usize::from(settings.game_instances))
        .map(|number| {
            let mut command = Command::new(crate::rebuild::program()?);
            command
                .args(&settings.launch_arguments)
                .current_dir(root)
                .env(PROJECT_ENV, root)
                .env(SCENE_ENV, std::path::absolute(scene)?)
                .env(INSTANCE_ENV, number.to_string())
                .env(SESSION_ENV, "1");
            if std::env::var_os("RUST_BACKTRACE").is_none() {
                command.env("RUST_BACKTRACE", "1");
            }
            start(command, number)
        })
        .collect()
}

fn start(mut command: Command, number: usize) -> ProjectResult<Running> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (output, received) = mpsc::sync_channel(512);
    read_output(child.stdout.take().unwrap(), output.clone(), true);
    read_output(child.stderr.take().unwrap(), output, false);
    Ok(Running {
        number,
        input: child.stdin.take().unwrap(),
        child,
        exited: None,
        output: Mutex::new(received),
    })
}

fn read_output(stream: impl Read + Send + 'static, output: SyncSender<Output>, protocol: bool) {
    thread::spawn(move || {
        let mut stream = BufReader::new(stream);
        let mut bytes = Vec::new();
        while stream
            .read_until(b'\n', &mut bytes)
            .is_ok_and(|count| count != 0)
        {
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim_end_matches(['\r', '\n']);
            let message = if protocol
                && let Some(json) = line.strip_prefix(REPORT_PREFIX)
                && let Ok(report) = serde_json::from_str(json)
            {
                Output::Report(report)
            } else {
                Output::Log(line.into())
            };
            if output.send(message).is_err() {
                break;
            }
            bytes.clear();
        }
    });
}

pub(crate) fn poll(world: &mut World) {
    if world.resource::<GameSession>().is_waiting()
        && !(world.get_resource::<Processing>()).is_some_and(Processing::is_busy)
        && let Some(scene) = world.resource_mut::<GameSession>().waiting.take()
    {
        start_games(world, scene);
    }
    if !world.resource::<GameSession>().is_running() {
        return;
    }
    world.resource_scope(|world, mut session: Mut<GameSession>| {
        // Panels are updated only when something arrived.
        let mut changed = false;
        let session_mut = session.bypass_change_detection();
        let mut games = std::mem::take(&mut session_mut.games);
        let count = games.len();
        games.retain_mut(|game| {
            let (received, runs) = poll_game(world, session_mut, game, count);
            changed |= received || !runs;
            runs
        });
        session_mut.games = games;

        if let Some(since) = session_mut.stopping {
            if session_mut.games.is_empty() {
                console::append_log(world, "Game stopped.");
            } else if since.elapsed() > EXIT_TIME {
                session_mut.games.clear();
                console::append_log(world, "The game did not exit by itself and was ended.");
                changed = true;
            }
        }
        if session_mut.games.is_empty() {
            session_mut.end();
        } else if !(session_mut.games.iter()).any(|game| game.number == session_mut.inspected) {
            let number = session_mut.games[0].number;
            session_mut.inspect(number);
        }
        if changed {
            session.set_changed();
        }
    });
}

/// Returns whether something was received and whether the game still runs.
fn poll_game(
    world: &mut World,
    session: &mut GameSession,
    game: &mut Running,
    count: usize,
) -> (bool, bool) {
    let prefix = if count > 1 || game.number > 0 {
        format!("[{}] ", game.number + 1)
    } else {
        String::new()
    };
    let mut received = false;
    let mut drained = false;
    for _ in 0..512 {
        match game.output.get_mut().unwrap().try_recv() {
            Ok(Output::Log(line)) => console::append_log_from(world, &prefix, &line),
            Ok(Output::Report(report)) => session.receive(world, game.number, report),
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => {
                drained = true;
                break;
            }
        }
        received = true;
    }
    let exit = game
        .exited
        .map_or_else(|| game.child.try_wait(), |(status, _)| Ok(Some(status)));
    match exit {
        Ok(None) => (received, true),
        Ok(Some(status))
            if !drained
                && game.exited.is_none_or(|(_, observed)| {
                    observed.elapsed() < Duration::from_millis(250)
                }) =>
        {
            // Let the readers forward the final lines. A descendant can keep a pipe
            // open after the game exits, so stop waiting after a short grace period.
            game.exited.get_or_insert_with(|| (status, Instant::now()));
            (received, true)
        }
        Ok(Some(status)) => {
            if session.stopping.is_none() || !status.success() {
                console::append_log_from(world, &prefix, &format!("Game exited ({status})."));
            }
            if session.stopping.is_none() && !status.success() {
                crate::ui::project_menu::show_console(world);
            }
            (true, false)
        }
        Err(error) => {
            console::report(world, format!("Could not monitor game: {error}"));
            (true, false)
        }
    }
}

/// Gives a component in the scene the values it has in the running game, as one undo step.
pub(crate) fn copy_to_scene(
    world: &mut World,
    scene_id: u64,
    component: &LiveComponent,
) -> Result<(), String> {
    let scene = world.resource::<GameSession>().scene.clone();
    if world.resource::<SceneDocuments>().current_path() != Some(scene.as_path()) {
        return Err(format!("Open {} first.", scene.display()));
    }
    let entity = scene_file::entity_with_file_id(world, scene_id)
        .ok_or("The entity is no longer in the scene.")?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry
        .get_with_type_path(&component.type_path)
        .ok_or("The component is not registered in the editor.")?;
    let mut value = registration
        .data::<ReflectComponent>()
        .and_then(|reflect| reflect.reflect(world.entity(entity)))
        .ok_or("The entity in the scene does not have this component.")?
        .reflect_clone()
        .map_err(|error| error.to_string())?;
    apply_fields(value.as_partial_reflect_mut(), component, &registry)?;
    let type_id = registration.type_id();
    crate::scene_edit::replace_component(world, &[entity], type_id, &*value);
    Ok(())
}

fn apply_fields(
    value: &mut dyn PartialReflect,
    component: &LiveComponent,
    registry: &TypeRegistry,
) -> Result<(), String> {
    for field in component.fields.iter().flatten() {
        if !field.editable {
            continue;
        }
        let new = parse_value(registry, value, &field.path, &field.value)
            .map_err(|error| format!("Cannot copy {}: {error}", field.path))?;
        if !set_value(value, &[], &field.path, &*new, registry) {
            return Err(format!("Cannot copy {}.", field.path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod copy_tests {
    use super::*;
    use crate::{scene_edit::step_history, scene_file::save_tab};

    #[test]
    fn values_of_the_game_are_copied_as_one_undo_step() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            crate::scene_file::SceneFilePlugin,
        ))
        .init_resource::<WorldInstanceSpawner>()
        .init_resource::<crate::editing::Selection>()
        .register_type::<Transform>()
        .init_resource::<GameSession>()
        .init_resource::<console::ConsoleLog>();
        let world = app.world_mut();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.bsn");
        let entity = world.spawn((Name::new("Box"), Transform::default())).id();
        save_tab(world, &path).unwrap();
        let id = scene_file::file_id(world.entity(entity)).unwrap();

        // The game has its own world with the same types.
        let moved = Transform::from_xyz(1.0, 2.0, 3.0).with_scale(Vec3::splat(2.0));
        let game = world.spawn(moved).id();
        let components = bevy_editor_runtime::live::components(world, game.to_bits()).unwrap();
        world.despawn(game);
        let transform = components
            .iter()
            .find(|component| component.type_path == Transform::type_path())
            .unwrap();

        assert!(copy_to_scene(world, id, transform).is_err());
        world.resource_mut::<GameSession>().scene = path.canonicalize().unwrap();
        copy_to_scene(world, id, transform).unwrap();
        assert_eq!(world.get::<Transform>(entity), Some(&moved));
        step_history(world, false);
        assert_eq!(world.get::<Transform>(entity), Some(&Transform::default()));
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::{
        console::ConsoleLog,
        ui::panels::{Panels, default_layout},
    };

    /// A session with shell scripts in place of games.
    pub(crate) fn session(scripts: &[&str]) -> GameSession {
        let games = scripts
            .iter()
            .enumerate()
            .map(|(number, script)| {
                let mut command = Command::new("sh");
                command.args(["-c", script]);
                start(command, number).unwrap()
            })
            .collect();
        GameSession { games, ..default() }
    }

    fn world(scripts: &[&str]) -> World {
        let mut world = World::new();
        let panels = Panels::default();
        world.insert_resource(default_layout(&panels));
        world.insert_resource(panels);
        world.init_resource::<ConsoleLog>();
        world.insert_resource(session(scripts));
        world
    }

    pub(crate) fn poll_until(world: &mut World, done: impl Fn(&World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(world) {
            assert!(Instant::now() < deadline, "the game did not respond");
            poll(world);
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn ended(world: &World) -> bool {
        !world.resource::<GameSession>().is_running()
    }

    #[test]
    fn game_output_reports_and_exit_status_reach_the_editor() {
        let mut world = world(&[&format!(
            "echo hello; echo oops >&2; \
             echo '{REPORT_PREFIX}{{\"Inspection\":{{\"resources\":\"Score\",\"systems\":\"walk\"}}}}'; \
             sleep 0.2; exit 3"
        )]);
        poll_until(&mut world, |world| {
            world.resource::<GameSession>().live.inspection.is_some()
        });
        let session = world.resource::<GameSession>();
        assert_eq!(session.label(), "Game running");
        let inspection = session.live.inspection.as_ref().unwrap();
        assert_eq!(inspection.resources, "Score");

        poll_until(&mut world, ended);
        let text = world.resource::<ConsoleLog>().text();
        assert!(text.contains("hello\n") && text.contains("oops\n"));
        assert!(!text.contains(REPORT_PREFIX));
        assert!(text.contains("Game exited (exit status: 3)."));
        assert!(world.resource::<GameSession>().live.inspection.is_none());
    }

    #[test]
    fn requests_reach_the_game_and_it_exits_by_itself() {
        let mut world = world(&[
            "read a; read b; echo \"got $a $b\"; exit 0",
            "read a; exit 0",
        ]);
        toggle_pause(&mut world);
        assert_eq!(world.resource::<GameSession>().label(), "Paused");
        stop(&mut world);
        assert_eq!(world.resource::<GameSession>().label(), "Stopping…");
        poll_until(&mut world, ended);
        let text = world.resource::<ConsoleLog>().text();
        assert_eq!(text, "[1] got {\"Pause\":true} \"Exit\"\nGame stopped.\n");
    }

    #[test]
    fn a_game_that_does_not_exit_is_ended() {
        let mut world = world(&["exec sleep 60"]);
        stop(&mut world);
        // The second Stop does not wait.
        let started = Instant::now();
        stop(&mut world);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(ended(&world));
        stop(&mut world);
        assert_eq!(world.resource::<ConsoleLog>().text(), "Game stopped.\n");
    }

    #[test]
    fn another_game_is_inspected_when_one_ends() {
        let mut world = world(&["exit 0", "exec sleep 60"]);
        assert_eq!(world.resource::<GameSession>().inspected(), (0, 2));
        poll_until(&mut world, |world| {
            world.resource::<GameSession>().games.len() == 1
        });
        let session = world.resource::<GameSession>();
        assert_eq!((session.inspected, session.inspected()), (1, (0, 1)));
    }
}
