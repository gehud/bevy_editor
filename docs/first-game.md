# Your first game

In this tutorial you make a small game: the player collects coins, and a text counts them. You need to
know some Rust, and what entities, components and systems are in Bevy.

## 1. Create the project

[Install the editor](../README.md#make-a-game) and start it. Choose the **3D** template, enter the name
`coins`, and click **Create Project**. The first build takes several minutes.

The editor shows a scene with a camera, the sun, a ground, a player and two objects. Press **F5** to
play. W, A, S and D move the player. Close the game's window, or press **Shift+F5**.

## 2. Look around

- Hold the right mouse button over the large viewport. The mouse now looks around, and W, A, S, D, Q and
  E fly.
- Click the player in the viewport, and press **F**. The view moves to it.
- The Inspector on the right shows the components of the player. Change **Speed** to 8, by typing or by
  dragging on the number.
- Press **Ctrl+Z** to undo, and **Ctrl+Shift+Z** to do it again.

## 3. Write a component

Open `src/game.rs` in your code editor. Add this at the end of the file:

```rust
/// Turns, and disappears when a player touches it.
#[derive(Component, Reflect)]
#[reflect(Component, Default)]
pub struct Coin {
    pub value: u32,
}

impl Default for Coin {
    fn default() -> Self {
        Self { value: 1 }
    }
}

/// The text that shows the number of coins.
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
pub struct CoinCounter;

#[derive(Resource, Default)]
struct Collected(u32);

fn collect_coins(
    time: Res<Time>,
    players: Query<&GlobalTransform, With<Player>>,
    mut coins: Query<(Entity, &Coin, &GlobalTransform, &mut Transform), Without<Player>>,
    mut counters: Query<&mut Text, With<CoinCounter>>,
    mut collected: ResMut<Collected>,
    mut commands: Commands,
) {
    for (entity, coin, position, mut transform) in &mut coins {
        transform.rotate_y(2.0 * time.delta_secs());
        let touched = players
            .iter()
            .any(|player| player.translation().distance(position.translation()) < 1.2);
        if touched {
            collected.0 += coin.value;
            commands.entity(entity).despawn();
        }
    }
    for mut text in &mut counters {
        text.0 = format!("Coins: {}", collected.0);
    }
}
```

The editor has to know the two components, and the game has to run the system. Change the two `build`
functions at the top of the file:

```rust
impl Plugin for SharedPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Player>()
            .register_type::<Coin>()
            .register_type::<CoinCounter>();
    }
}
```

```rust
impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        // These systems stop while the editor pauses the game.
        app.init_resource::<Collected>()
            .add_systems(GameUpdate, (move_players, collect_coins));
    }
}
```

Go back to the editor and press **Ctrl+B**. It builds the project and starts again where you were. If
the code has an error, the Console shows it. Click the error to open the file.

## 4. Make a coin

1. Press **Ctrl+E** and choose **Cylinder**. The new object is selected. Press **F2** and name it
   `Coin`.
2. In the Inspector, set its scale to 0.6, 0.05, 0.6 and its rotation around X to 90. It stands upright
   now. Set its position to 3, 0.6, 2.
3. Click **New Asset…** in the Assets panel, choose **StandardMaterial**, and name it `gold`. In the
   Inspector, make its base color yellow, and set **Metallic** to 0.8 and **Perceptual Roughness** to 0.3.
4. Drag the material from the Assets panel onto the coin.
5. Select the coin again, press **Ctrl+Shift+E**, and add the component **Coin**.

Press **F5** and walk into the coin.

## 5. Turn the coin into a linked scene

You want many coins that you can change at once.

1. Select the coin, and use **Entity → Make Linked Scene…**. Name the scene `coin`. The coin in the tree
   turns blue: it is now a link to that scene.
2. Drag `coin.bsn` from the Assets panel into the viewport to place more of them. Press
   **G** to place them in steps.
3. The arrow at the right of a coin in the Scene Tree opens its scene. Changes there appear in all coins
   when you save. A value that you change on one coin belongs to that coin only. Set the **Value** of one
   to 5, for example.

## 6. Show the score

1. Press **Ctrl+E** and choose **UI Text**. It appears in the corner of the screen.
2. Add the component **CoinCounter** to it.
3. **View → UI Canvas** shows the interface as the player sees it. Drag the text where you want it.

Save with **Ctrl+S**, and press **F5**. While the game runs, the Game panel shows its entities and their
live values.

## 7. Give it to somebody

Use **Project → Export Game…** and click **Export**. The first export compiles Bevy again. The Console
then shows the zip file, in the `export` folder of the project. It contains the game for your platform
and only the assets it uses. **Project Settings → Export** can put the assets into one file, or into the
program.

## Go on

- [Use the editor](manual.md) describes the whole editor.
- [Animation](project-integration.md#animation), [2D scenes](project-integration.md#2d-scenes) and
  [game UI](project-integration.md#game-ui) have their own chapters.
- [examples/physics_project](../examples/physics_project) shows how to use a physics engine.
