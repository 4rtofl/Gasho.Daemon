// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::os::unix::fs::symlink;

use super::*;

/// A home folder with a repository `repo` (a worktree and a submodule of it beside it, their git folders in its own),
/// and a file outside of it.
struct Home {
    dir: tempfile::TempDir,
    files: Files,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A git folder, as `git init` makes one.
fn git_folder(git: &Path) {
    write(&git.join("HEAD"), "ref: refs/heads/main\n");
    std::fs::create_dir_all(git.join("objects")).unwrap();
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        let repo = home.join("repo");
        git_folder(&repo.join(".git"));
        write(&repo.join("src/a.txt"), "こんにちは");
        let of_worktree = repo.join(".git/worktrees/w");
        write(&of_worktree.join("HEAD"), "ref: refs/heads/w\n");
        write(&of_worktree.join("commondir"), "../..\n");
        write(&home.join("w/.git"), &format!("gitdir: {}\n", of_worktree.display()));
        write(&home.join("w/b.txt"), "worktree");
        git_folder(&repo.join(".git/modules/m"));
        write(&repo.join("m/.git"), "gitdir: ../.git/modules/m\n");
        write(&repo.join("m/c.txt"), "submodule");
        write(&home.join("secret.txt"), "secret");
        write(&home.join("private/key"), "key");
        let files = Files::new(&home);
        Home { dir, files }
    }

    fn path(&self, p: &str) -> String {
        let home = self.dir.path().canonicalize().unwrap().join("home");
        home.join(p).to_string_lossy().into_owned()
    }

    /// That `p` is refused in every way, with words that say nothing of it.
    fn refused(&self, p: &str) {
        let p = self.path(p);
        assert_eq!(self.files.read_text(&p).unwrap_err(), OUTSIDE, "{p}");
        assert_eq!(self.files.read_folder(&p).unwrap_err(), OUTSIDE, "{p}");
        assert_eq!(self.files.real_path(&p).unwrap_err(), OUTSIDE, "{p}");
    }
}

#[test]
fn the_files_of_a_repository_a_worktree_a_submodule_and_their_git_folders_are_read() {
    let h = Home::new();
    for (p, text) in [
        ("repo/src/a.txt", "こんにちは"),
        ("w/b.txt", "worktree"),
        ("repo/m/c.txt", "submodule"),
        ("repo/.git/HEAD", "ref: refs/heads/main\n"),
        ("repo/.git/worktrees/w/HEAD", "ref: refs/heads/w\n"),
        ("repo/.git/modules/m/HEAD", "ref: refs/heads/main\n"),
    ] {
        assert_eq!(h.files.read_text(&h.path(p)).unwrap(), text, "{p}");
        let info = h.files.stat(&h.path(p)).unwrap().unwrap();
        assert_eq!(info.kind, FileKind::File);
        assert_eq!(info.size, text.len() as u64);
        assert!(info.modified > 1_600_000_000_000, "ms since the epoch");
    }
    let listed: Vec<_> = h
        .files
        .read_folder(&h.path("repo"))
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.kind))
        .collect();
    assert_eq!(
        listed,
        [
            (".git".to_string(), FileKind::Folder),
            ("m".to_string(), FileKind::Folder),
            ("src".to_string(), FileKind::Folder),
        ]
    );
    assert_eq!(h.files.stat(&h.path("repo")).unwrap().unwrap().kind, FileKind::Folder);
    // ".." is followed as the system follows it.
    assert_eq!(
        h.files.real_path(&h.path("repo/src/../m/c.txt")).unwrap(),
        h.path("repo/m/c.txt")
    );
}

#[test]
fn nothing_is_told_of_the_files_outside_but_whether_they_are_there() {
    let h = Home::new();
    for p in ["secret.txt", "private", "private/key", "repo/../secret.txt", "."] {
        h.refused(p);
        assert_eq!(h.files.stat(&h.path(p)).unwrap_err(), OUTSIDE, "{p}");
    }
    // Where nothing is: none, in a repository or not.
    for p in ["none", "private/none/x", "repo/none", "repo/src/a.txt/x"] {
        assert!(h.files.stat(&h.path(p)).unwrap().is_none(), "{p}");
        assert_eq!(h.files.read_text(&h.path(p)).unwrap_err(), NOTHING, "{p}");
    }
    assert_eq!(h.files.read_text("repo/src/a.txt").unwrap_err(), NOT_ABSOLUTE);
    assert_eq!(h.files.stat("").unwrap_err(), NOT_ABSOLUTE);
}

#[test]
fn a_link_that_leads_out_of_the_repository_is_refused_and_told_as_a_link() {
    let h = Home::new();
    symlink(h.path("secret.txt"), h.path("repo/out")).unwrap();
    symlink(h.path("private"), h.path("repo/out-folder")).unwrap();
    symlink("src/a.txt", h.path("repo/in")).unwrap();
    symlink(h.path("repo"), h.path("to-repo")).unwrap();
    symlink("nowhere", h.path("repo/broken")).unwrap();
    h.refused("repo/out");
    h.refused("repo/out-folder");
    h.refused("repo/out-folder/key");
    assert_eq!(h.files.stat(&h.path("repo/out-folder/key")).unwrap_err(), OUTSIDE);
    // The link itself is in the repository.
    for p in ["repo/out", "repo/out-folder", "repo/in", "repo/broken"] {
        assert_eq!(h.files.stat(&h.path(p)).unwrap().unwrap().kind, FileKind::Link, "{p}");
    }
    assert_eq!(h.files.read_text(&h.path("repo/in")).unwrap(), "こんにちは");
    assert_eq!(h.files.real_path(&h.path("repo/in")).unwrap(), h.path("repo/src/a.txt"));
    // From outside into it: what it leads to counts, but the link itself is outside.
    assert_eq!(h.files.read_text(&h.path("to-repo/src/a.txt")).unwrap(), "こんにちは");
    assert_eq!(h.files.stat(&h.path("to-repo")).unwrap_err(), OUTSIDE);
}

#[test]
fn a_repository_as_wide_as_the_home_folder_gives_only_its_git_folder() {
    let h = Home::new();
    git_folder(Path::new(&h.path(".git")));
    h.refused("secret.txt");
    h.refused("private/key");
    assert_eq!(
        h.files.read_text(&h.path(".git/HEAD")).unwrap(),
        "ref: refs/heads/main\n"
    );
    assert_eq!(h.files.read_text(&h.path("repo/src/a.txt")).unwrap(), "こんにちは");
    // One above it.
    git_folder(&Path::new(&h.path("")).parent().unwrap().join(".git"));
    h.refused("secret.txt");
}

#[test]
fn a_folder_named_git_that_is_no_git_folder_makes_no_repository() {
    let h = Home::new();
    std::fs::create_dir_all(h.path("private/.git")).unwrap();
    h.refused("private/key");
    std::fs::remove_dir(h.path("private/.git")).unwrap();
    write(Path::new(&h.path("private/.git")), "not a git file");
    h.refused("private/key");
}

#[test]
fn a_file_larger_than_1_mb_and_what_is_no_file_are_not_read() {
    let h = Home::new();
    write(Path::new(&h.path("repo/most")), &"a".repeat(1 << 20));
    write(Path::new(&h.path("repo/more")), &"a".repeat((1 << 20) + 1));
    assert_eq!(h.files.read_text(&h.path("repo/most")).unwrap().len(), 1 << 20);
    assert_eq!(h.files.read_text(&h.path("repo/more")).unwrap_err(), TOO_LARGE);
    assert_eq!(h.files.read_text(&h.path("repo/src")).unwrap_err(), NOT_A_FILE);
    assert_eq!(h.files.read_folder(&h.path("repo/most")).unwrap_err(), NOT_A_FOLDER);
    // One that would wait for a writer.
    let pipe = std::ffi::CString::new(h.path("repo/pipe")).unwrap();
    // SAFETY: mkfifo(3) with a path that ends with NUL.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    assert_eq!(h.files.read_text(&h.path("repo/pipe")).unwrap_err(), NOT_A_FILE);
    assert_eq!(
        h.files.stat(&h.path("repo/pipe")).unwrap().unwrap().kind,
        FileKind::Other
    );
}

#[test]
fn a_file_written_anew_or_replaced_has_another_stamp() {
    let h = Home::new();
    let p = h.path("repo/src/a.txt");
    let stamp = || h.files.stat(&p).unwrap().unwrap().stamp;
    let first = stamp();
    assert_eq!(stamp(), first);
    write(Path::new(&p), "another text");
    let second = stamp();
    assert_ne!(second, first);
    write(Path::new(&h.path("repo/new")), "another text");
    std::fs::rename(h.path("repo/new"), &p).unwrap();
    assert_ne!(stamp(), second);
}
