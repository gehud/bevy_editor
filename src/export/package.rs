//! The files around an exported game on each platform, and the zip file.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::project::{ProjectResult, is_other_project};

pub(super) struct Platform {
    /// Such as `linux-x86_64`.
    pub name: String,
    system: System,
}

#[derive(Clone, Copy, PartialEq)]
enum System {
    Windows,
    MacOs,
    Other,
}

/// Where files go, relative to the exported folder.
pub(super) struct Layout {
    pub program: PathBuf,
    /// The folder of the settings and assets.
    pub data: PathBuf,
    pub files: Vec<(PathBuf, String)>,
}

impl Platform {
    /// The platform of a Rust target, or this one.
    pub fn new(target: Option<&str>) -> Self {
        let (arch, system) = match target {
            None => (env::consts::ARCH, env::consts::OS),
            Some(target) => {
                let arch = target.split('-').next().unwrap_or(target);
                let systems = ["windows", "linux", "darwin", "freebsd"];
                let system = systems.into_iter().find(|name| target.contains(name));
                (arch, system.unwrap_or("other"))
            }
        };
        let (name, system) = match system {
            "windows" => ("windows", System::Windows),
            "macos" | "darwin" => ("macos", System::MacOs),
            name => (name, System::Other),
        };
        Self {
            name: format!("{name}-{arch}"),
            system,
        }
    }

    pub fn layout(&self, name: &str, program: &str) -> Layout {
        match self.system {
            System::Windows => Layout {
                program: format!("{name}.exe").into(),
                data: PathBuf::new(),
                files: Vec::new(),
            },
            System::Other => Layout {
                program: name.into(),
                data: PathBuf::new(),
                files: Vec::new(),
            },
            System::MacOs => {
                let contents = PathBuf::from(format!("{name}.app/Contents"));
                Layout {
                    program: contents.join("MacOS").join(program),
                    data: contents.join("Resources"),
                    files: vec![(contents.join("Info.plist"), info_plist(name, program))],
                }
            }
        }
    }
}

fn info_plist(name: &str, program: &str) -> String {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;");
    let identifier: String = name
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let (name, program) = (escape(name), escape(program));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>{name}</string>
    <key>CFBundleExecutable</key>
    <string>{program}</string>
    <key>CFBundleIdentifier</key>
    <string>game.{identifier}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
"#
    )
}

/// Whether a folder is a game that was exported before.
fn is_export(folder: &Path) -> bool {
    is_other_project(folder)
        || fs::read_dir(folder).is_ok_and(|mut entries| {
            entries.any(|entry| {
                entry.is_ok_and(|entry| is_other_project(&entry.path().join("Contents/Resources")))
            })
        })
}

/// Moves the new files to their place. Only replaces a game that was exported before.
/// `program` is relative to the folder.
pub(super) fn replace_folder(from: &Path, to: &Path, program: &Path) -> ProjectResult<()> {
    if to.exists() {
        // With packed or embedded assets, there are no settings to recognize a game by.
        if !is_export(to) && !to.join(program).is_file() {
            return Err(format!("{} exists and is not an exported game", to.display()).into());
        }
        fs::remove_dir_all(to)?;
    }
    // The temporary folder itself is private to the user.
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        fs::rename(entry.path(), to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Packs a folder. `program` is relative to it, and can be started after unpacking.
pub(super) fn zip(folder: &Path, archive: &Path, program: &Path) -> ProjectResult<()> {
    let parent = folder.parent().ok_or("The folder has no parent")?;
    let mut writer = ZipWriter::new(tempfile::NamedTempFile::new_in(parent)?);
    let mut waiting = vec![folder.to_owned()];
    let mut files = Vec::new();
    while let Some(folder) = waiting.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                waiting.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    files.sort_unstable();
    for file in files {
        let name = file.strip_prefix(parent)?.to_string_lossy();
        let mode = if file == folder.join(program) {
            0o755
        } else {
            0o644
        };
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(file.metadata()?.len() > u64::from(u32::MAX))
            // Otherwise, a zip file made on Windows does not store the permissions.
            .system(zip::System::Unix)
            .unix_permissions(mode);
        writer.start_file(name.replace('\\', "/"), options)?;
        io::copy(&mut fs::File::open(&file)?, &mut writer)?;
    }
    let file = writer.finish()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Temporary files are private to the user.
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o644))?;
    }
    file.persist(archive)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platforms_have_names_and_layouts() {
        for (target, name, program) in [
            ("x86_64-pc-windows-msvc", "windows-x86_64", "My Game.exe"),
            ("x86_64-unknown-linux-gnu", "linux-x86_64", "My Game"),
            (
                "aarch64-apple-darwin",
                "macos-aarch64",
                "My Game.app/Contents/MacOS/my_game",
            ),
        ] {
            let platform = Platform::new(Some(target));
            assert_eq!(platform.name, name);
            let layout = platform.layout("My Game", "my_game");
            assert_eq!(layout.program, Path::new(program));
        }
        let here = Platform::new(None).name;
        assert!(here.starts_with(env::consts::OS) && here.ends_with(env::consts::ARCH));
    }

    #[test]
    fn exports_replace_only_exports() {
        let files = tempfile::tempdir().unwrap();
        let (from, to) = (files.path().join("from"), files.path().join("to"));
        let make = |text: &str| {
            fs::create_dir_all(from.join("assets")).unwrap();
            fs::write(from.join("bevy-editor.ron"), "()").unwrap();
            fs::write(from.join("assets/a.txt"), text).unwrap();
        };
        make("one");
        let program = Path::new("game");
        replace_folder(&from, &to, program).unwrap();
        make("two");
        replace_folder(&from, &to, program).unwrap();
        assert_eq!(fs::read_to_string(to.join("assets/a.txt")).unwrap(), "two");
        make("three");
        fs::remove_file(to.join("bevy-editor.ron")).unwrap();
        assert!(replace_folder(&from, &to, program).is_err());
        assert!(to.join("assets/a.txt").exists());
        fs::write(to.join("game"), "program").unwrap();
        replace_folder(&from, &to, program).unwrap();
    }

    #[test]
    fn archives_hold_one_folder_and_a_program_that_starts() {
        let files = tempfile::tempdir().unwrap();
        let folder = files.path().join("game-linux");
        fs::create_dir_all(folder.join("assets/deep")).unwrap();
        fs::write(folder.join("game"), "program").unwrap();
        fs::write(folder.join("assets/deep/a.txt"), "text").unwrap();
        let archive = files.path().join("game.zip");
        zip(&folder, &archive, Path::new("game")).unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
        let mode = |archive: &mut zip::ZipArchive<fs::File>, name: &str| {
            archive.by_name(name).unwrap().unix_mode().unwrap() & 0o777
        };
        assert_eq!(archive.len(), 2);
        assert_eq!(mode(&mut archive, "game-linux/game"), 0o755);
        assert_eq!(mode(&mut archive, "game-linux/assets/deep/a.txt"), 0o644);
    }
}
