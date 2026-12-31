//! Reads the state of the project's Git repository.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::project::ProjectResult;

struct Head {
    /// `None` if no branch is checked out.
    branch: Option<String>,
    /// `None` before the first commit.
    commit: Option<String>,
}

/// The branch and short commit of the repository containing `folder`, such as `main (1a2b3c4)`.
pub(crate) fn head(folder: &Path) -> Option<String> {
    let head = read_head(folder)?;
    Some(match (head.branch, head.commit) {
        (None, commit) => format!("detached ({})", short(&commit.unwrap_or_default())),
        (Some(branch), None) => branch,
        (Some(branch), Some(commit)) => format!("{branch} ({})", short(&commit)),
    })
}

/// The full ID of the commit that is checked out.
pub(crate) fn commit(folder: &Path) -> Option<String> {
    read_head(folder)?.commit
}

fn read_head(folder: &Path) -> Option<Head> {
    let marker = folder
        .ancestors()
        .map(|parent| parent.join(".git"))
        .find(|path| path.exists())?;
    // Worktrees and submodules store a pointer to the real folder in a `.git` file.
    let git = if marker.is_dir() {
        marker
    } else {
        let pointer = fs::read_to_string(&marker).ok()?;
        marker
            .parent()?
            .join(pointer.strip_prefix("gitdir:")?.trim())
    };
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let Some(reference) = head.trim().strip_prefix("ref:").map(str::trim) else {
        return Some(Head {
            branch: None,
            commit: Some(head.trim().to_owned()),
        });
    };
    // Branches of a worktree live in the main repository's folder.
    let common = fs::read_to_string(git.join("commondir"))
        .map_or_else(|_| git.clone(), |path| git.join(path.trim()));
    let branch = reference.strip_prefix("refs/heads/").unwrap_or(reference);
    let commit = fs::read_to_string(common.join(reference)).ok().or_else(|| {
        let packed = fs::read_to_string(common.join("packed-refs")).ok()?;
        packed.lines().find_map(|line| {
            let (commit, name) = line.split_once(' ')?;
            (name == reference).then(|| commit.to_owned())
        })
    });
    Some(Head {
        branch: Some(branch.to_owned()),
        commit: commit.map(|commit| commit.trim().to_owned()),
    })
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Change {
    /// Two branches changed the file, and Git could not merge it.
    Conflict,
    Modified,
    New,
    Deleted,
    Renamed,
}

/// Runs Git and returns its output.
fn git(folder: &Path, arguments: &[&str]) -> ProjectResult<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(arguments)
        // Reading must not get in the way of a commit that the user makes.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|error| format!("Could not run Git: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().into())
    }
}

/// The files in `folder` that differ from the last commit, relative to it.
pub(crate) fn changes(folder: &Path) -> ProjectResult<Vec<(PathBuf, Change)>> {
    // `status` reports paths from the top of the repository.
    let prefix = git(folder, &["rev-parse", "--show-prefix"])?;
    let prefix = String::from_utf8_lossy(&prefix).trim_end().to_owned();
    let arguments = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--",
        ".",
    ];
    let output = git(folder, &arguments)?;
    Ok(read_changes(&String::from_utf8_lossy(&output), &prefix))
}

fn read_changes(output: &str, prefix: &str) -> Vec<(PathBuf, Change)> {
    let mut entries = output.split('\0');
    let mut changes = Vec::new();
    while let Some(entry) = entries.next() {
        let Some((state, path)) = entry.split_at_checked(3) else {
            continue;
        };
        let state = &state[..2];
        let change = match state {
            "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU" => Change::Conflict,
            "??" => Change::New,
            _ if state.contains(['R', 'C']) => {
                // The former path follows.
                entries.next();
                Change::Renamed
            }
            _ if state.contains('D') => Change::Deleted,
            _ if state.contains('A') => Change::New,
            _ => Change::Modified,
        };
        if let Some(path) = path.strip_prefix(prefix) {
            changes.push((path.into(), change));
        }
    }
    changes.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    changes
}

/// The versions of a file in conflict: the common one, that of the current branch, and the other.
pub(crate) fn versions(folder: &Path, file: &Path) -> ProjectResult<[Vec<u8>; 3]> {
    let path = file.to_string_lossy().replace('\\', "/");
    let read = |stage: u8| git(folder, &["show", &format!(":{stage}:./{path}")]);
    // A file that both branches added has no common version.
    let base = read(1).unwrap_or_default();
    let missing = |_| "The file was deleted on one of the branches. Decide with Git.";
    Ok([base, read(2).map_err(missing)?, read(3).map_err(missing)?])
}

/// Tells Git that the conflict in a file is solved.
pub(crate) fn mark_solved(folder: &Path, file: &Path) -> ProjectResult<()> {
    git(folder, &["add", "--", &file.to_string_lossy()]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_loose_packed_detached_and_worktree_heads() {
        let files = tempfile::tempdir().unwrap();
        let project = files.path().join("repo/examples/game");
        let git = files.path().join("repo/.git");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(git.join("refs/heads/feature")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        assert_eq!(head(&project).as_deref(), Some("feature/x"));

        fs::write(
            git.join("packed-refs"),
            "# pack-refs with: peeled\naaaaaaaaaaaa refs/heads/feature/x\n",
        )
        .unwrap();
        assert_eq!(head(&project).as_deref(), Some("feature/x (aaaaaaa)"));

        fs::write(git.join("refs/heads/feature/x"), "bbbbbbbbbbbb\n").unwrap();
        assert_eq!(head(&project).as_deref(), Some("feature/x (bbbbbbb)"));

        let worktree = files.path().join("other");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(git.join("worktrees/other")).unwrap();
        fs::write(
            worktree.join(".git"),
            "gitdir: ../repo/.git/worktrees/other\n",
        )
        .unwrap();
        fs::write(git.join("worktrees/other/commondir"), "../..\n").unwrap();
        fs::write(
            git.join("worktrees/other/HEAD"),
            "ref: refs/heads/feature/x\n",
        )
        .unwrap();
        assert_eq!(head(&worktree).as_deref(), Some("feature/x (bbbbbbb)"));

        fs::write(git.join("HEAD"), "cccccccccccc\n").unwrap();
        assert_eq!(head(&project).as_deref(), Some("detached (ccccccc)"));
    }

    #[test]
    fn changes_are_read_relative_to_the_project() {
        let output = " M game/a.txt\0?? game/new file.txt\0R  game/to.txt\0game/from.txt\0\
                      UU game/b.txt\0 D game/c.txt\0A  game/d.txt\0 M other.txt\0";
        let changes = read_changes(output, "game/");
        let expected = [
            ("b.txt", Change::Conflict),
            ("a.txt", Change::Modified),
            ("d.txt", Change::New),
            ("new file.txt", Change::New),
            ("c.txt", Change::Deleted),
            ("to.txt", Change::Renamed),
        ];
        assert_eq!(
            changes,
            expected.map(|(path, change)| (path.into(), change))
        );
    }

    #[test]
    fn conflicts_give_all_versions_until_they_are_solved() {
        let files = tempfile::tempdir().unwrap();
        let folder = files.path();
        let run = |arguments: &[&str]| {
            let settings = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
            git(folder, &[&settings, arguments].concat())
        };
        let commit = |text: &str| {
            fs::write(folder.join("game/a.txt"), text).unwrap();
            run(&["add", "."]).unwrap();
            run(&["commit", "-m", text]).unwrap();
        };
        run(&["init", "-b", "main"]).unwrap();
        fs::create_dir(folder.join("game")).unwrap();
        commit("base");
        run(&["checkout", "-b", "other"]).unwrap();
        commit("theirs");
        run(&["checkout", "main"]).unwrap();
        commit("ours");
        assert!(run(&["merge", "other"]).is_err());

        let game = folder.join("game");
        let file = Path::new("a.txt");
        assert_eq!(changes(&game).unwrap(), [(file.into(), Change::Conflict)]);
        let versions = versions(&game, file).unwrap();
        assert_eq!(
            versions,
            ["base", "ours", "theirs"].map(|text| text.as_bytes().to_vec())
        );
        fs::write(game.join(file), "both").unwrap();
        mark_solved(&game, file).unwrap();
        assert_eq!(changes(&game).unwrap(), [(file.into(), Change::Modified)]);
        assert!(super::versions(&game, file).is_err());
    }
}
