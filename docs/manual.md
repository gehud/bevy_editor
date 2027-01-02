# Use the editor

New to the editor? Start with [Your first game](first-game.md).

## Contents

| Topic | Where |
| --- | --- |
| The window, viewports, selecting and editing | This page |
| Use without a mouse, and screen readers | [Keyboard](#keyboard) |
| Create a project, or add the editor to a game | [Create a project](project-integration.md#create-a-project) |
| Assets, materials and your own asset files | [Organize assets](project-integration.md#organize-assets) |
| Reuse parts of scenes | [Linked scenes](project-integration.md#linked-scenes) |
| 2D, sprite sheets and tilemaps | [2D scenes](project-integration.md#2d-scenes) |
| Sky, fog and post-processing | [Sky, fog and post-processing](project-integration.md#sky-fog-and-post-processing) |
| Interfaces of games | [Game UI](project-integration.md#game-ui) |
| Clips and animators | [Animation](project-integration.md#animation) |
| Run, pause and inspect the game | [Play and inspect](project-integration.md#play-and-inspect) |
| Rename and change components | [Change Rust code](project-integration.md#change-rust-code) |
| Git and merging | [Work with Git](project-integration.md#work-with-git) |
| Make a version for players | [Export the game](project-integration.md#export-the-game) |
| Panels, commands and importers of your own | [Extend the editor](extensions.md) |

## The window

The window consists of panels. Drag a tab to move its panel next to another one or into another stack, and
drag the gaps between panels to resize them. **+** next to the tabs opens more panels. **View → Reset Dock
Layout** brings back the first arrangement. The layout is stored for each project.

Each open scene has a tab in the title bar. A star means unsaved changes. The status bar shows the Git
branch, and the number of errors and warnings. Click them to open the Console.

**Help → Command Palette…** (Ctrl+Shift+P) finds every command by its name. On macOS, use Cmd where this
manual says Ctrl.

## Viewports

| Input | Does |
| --- | --- |
| Hold the right button | Look around, and fly with W, A, S, D, Q and E. Shift is faster, and scrolling changes the speed. |
| Hold the middle button | Move sideways |
| Alt and the left button | Turn around the selection |
| Scroll | Move forward and back |
| F | Show the selection |
| 2 | Switch between 3D and 2D |
| Z | Show the edges of meshes |

The menu at the top right of a viewport has the views from the sides, and from the cameras of the scene.

## Select and change objects

Click an object in a viewport or in the Scene Tree. Ctrl+click adds objects. Shift+click selects a range
in the tree, and dragging in a viewport selects an area.

Q, W, E and R choose the tools to select, move, rotate and scale. **G** turns snapping on or off, with the
step next to it. **L** switches between the axes of the world and of the object.

The Inspector shows the components that all selected objects have, and changes them on all of them.
Drag on a number to change it, or type one and press Enter. **Mixed values** means that
the objects differ. The menu of a component, also with a right click on its title, resets, copies or
removes it.

At the top are the name and a checkbox that shows or hides the objects. The lock keeps what the
Inspector shows while you select something else. The options at the right of its tab filter the
components by name, and switch to **Debug**, which also shows the components that the engine computes.

The Inspector also shows files that you select in the Assets panel. For images and models, it has import
settings, which change the asset after **Apply**. A preview is at the bottom. Drag in it to turn a model,
and use the wheel to zoom. Drag its title bar to resize it, or click the bar to fold it. To rename, move or
delete files, use their right-click menu in the Assets panel.

Drag rows in the Scene Tree to change the order or the parent. The object stays where it is in the world.
The filter finds objects by name, and `has:light` finds objects with a component.

Everything can be undone, up to 1,000 steps for each scene. **View → Show Undo History** lists them.

## Unsaved work

The editor stores unsaved scenes every 15 seconds outside of your project. After a crash, the next start
offers to recover them. **File → Recover Scene…** opens older ones.

## Keyboard

Everything except drawing and dragging in viewports works without a mouse.

| Keys | Do |
| --- | --- |
| Tab, Shift+Tab | Go to the next or previous control |
| Ctrl+F6, Ctrl+Shift+F6 | Go to the next or previous panel. Enter on a tab shows its panel. |
| Ctrl+F10 | Go to the menu bar. The arrow keys move in menus. |
| Enter, Space | Press a button, or open what a double-click opens |
| Menu key, Shift+F10 | Open the right-click menu |
| Arrow keys in the Scene Tree | Select the row above or below, and open or close rows. Shift selects several. |
| Escape | Close a menu or a dialog |

Objects are moved, rotated and scaled by typing numbers in the Inspector. **Help → Keyboard Shortcuts**
shows and changes the keys of all commands.

**View → Larger Interface** (Ctrl+=) and **Smaller Interface** (Ctrl+-) change the size of everything.

Controls have names for screen readers. This was checked with the accessibility interface of Linux, not yet
with the screen readers of Windows and macOS. The viewports and the timeline cannot be read aloud.

## Problems

- **The editor does not start.** It needs a graphics card with Vulkan, DirectX 12 or Metal. Start it from a
  terminal to see the reason.
- **A component is shown as missing.** The program does not have it, or cannot read its values. The editor
  keeps the data. See [Change Rust code](project-integration.md#change-rust-code).
- **A model or texture does not appear.** The Console shows why it could not be loaded.
  **Project → Check All Scenes** finds missing files.
