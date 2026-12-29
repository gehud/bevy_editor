//! Reads the checked-out Git branch without running Git.

use std::{fs, path::Path};

/// The branch and short commit of the repository containing `folder`, such as `main (1a2b3c4)`.
pub(crate) fn head(folder: &Path) -> Option<String> {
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
        return Some(format!("detached ({})", short(head.trim())));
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
    Some(commit.map_or_else(
        || branch.to_owned(),
        |commit| format!("{branch} ({})", short(commit.trim())),
    ))
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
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
}
