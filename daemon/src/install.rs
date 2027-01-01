// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How this gasho-daemon was installed (install.ts): built from a clone of the repository (cargo), or by install.sh
// (`gasho-daemon install`) in a folder of its own per version (see Layout), which Gasho can update. The commands it
// suggests and the service that keeps it running depend on it. The folders, the files beside them and the service's
// command are shared with the TypeScript gasho-daemon (npm's 0.y.z), so that either can run from what the other set up:
// a folder of `versions` holds a release of the Rust one flat (gasho-daemon, gasho-terminal-host and claude-plugin/ side
// by side, as its tarball has them), or the npm package of the TypeScript one (node_modules/@4rtofl/gasho-daemon).
use std::path::{Component, Path, PathBuf};

use crate::util::home_dir;

/// The TypeScript gasho-daemon's npm package (0.y.z), as a folder of `versions` holds it.
pub const TS_PACKAGE: &str = "@4rtofl/gasho-daemon";

/// Where releases are downloaded from (#24): <base>/install.sh, <base>/latest.json, <base>/<version>/<file>.
pub const RELEASES_ENV: &str = "GASHO_DAEMON_RELEASES";
pub const DEFAULT_RELEASES: &str = "https://gasho.4rtofl.org/daemon";

#[derive(Clone, Debug, PartialEq)]
pub enum Install {
    /// Built from a clone of the repository (or run from where install.sh unpacked it): the program as it is.
    Repo { program: PathBuf },
    /// Installed by `gasho-daemon install` (or by an update) in `versions/<version>` of the layout.
    Managed { version: String },
}

/// Where `gasho-daemon install` and updates put gasho-daemon: each version in a folder of its own (versions/1.0.0/,
/// flat), and `current`, a link to the one the service runs. Switching versions changes the link alone; the service's
/// file stays as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub root: PathBuf,
    pub versions: PathBuf,
    /// The link to the version in use (versions/<version>).
    pub current: PathBuf,
    /// The last update: { from, to, at } (see self_update.rs).
    pub update_file: PathBuf,
    /// An update on trial: { from, to, at, starts } (see self_update.rs).
    pub trial_file: PathBuf,
    /// The last update that went back by itself: { from, to, error, at }.
    pub rollback_file: PathBuf,
    /// Why the version on trial ended: { message, at }.
    pub last_error_file: PathBuf,
    /// On macOS, the copy of current's gasho-daemon that launchd starts, at a path that stays across versions
    /// (place_service_copy, copy_start).
    pub service_copy: PathBuf,
}

/// The layout under GASHO_DAEMON_HOME, else under $XDG_DATA_HOME/gasho/daemon (~/.local/share/gasho/daemon); on Windows
/// under %LOCALAPPDATA%\\gasho\\daemon, which no other machine of the user's gets.
pub fn layout_of() -> Layout {
    let root = match std::env::var("GASHO_DAEMON_HOME") {
        Ok(r) if !r.is_empty() => PathBuf::from(r),
        _ if cfg!(windows) => std::env::var_os("LOCALAPPDATA")
            .map_or_else(|| home_dir().join("AppData").join("Local"), PathBuf::from)
            .join("gasho")
            .join("daemon"),
        _ => match std::env::var("XDG_DATA_HOME") {
            Ok(x) if !x.is_empty() => PathBuf::from(x),
            _ => home_dir().join(".local").join("share"),
        }
        .join("gasho")
        .join("daemon"),
    };
    layout_in(&root)
}

pub fn layout_in(root: &Path) -> Layout {
    let at = |name: &str| root.join(name);
    Layout {
        root: root.to_path_buf(),
        versions: at("versions"),
        current: at("current"),
        update_file: at("update.json"),
        trial_file: at("trial.json"),
        rollback_file: at("rollback.json"),
        last_error_file: at("last-error.json"),
        service_copy: at(PROGRAM),
    }
}

/// A version as a release (and the npm registry) has it, and as a folder of `versions` is named: x.y.z
/// (`/^\d{1,9}\.\d{1,9}\.\d{1,9}$/`).
pub fn is_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| (1..=9).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The folder of a version.
pub fn version_dir(layout: &Layout, version: &str) -> PathBuf {
    layout.versions.join(version)
}

/// The TypeScript gasho-daemon's package in a folder of `versions`, and its cli.js.
pub fn ts_package_in(dir: &Path) -> PathBuf {
    TS_PACKAGE.split('/').fold(dir.join("node_modules"), |p, s| p.join(s))
}

pub fn cli_in(dir: &Path) -> PathBuf {
    ts_package_in(dir).join("lib").join("cli.js")
}

/// This machine as Node.js names it (`process.platform`-`process.arch`), as a release names its tarballs.
pub fn machine() -> String {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    format!("{platform}-{arch}")
}

/// The program of a release (and, beside it, gasho-terminal-host and claude-plugin/).
pub const PROGRAM: &str = "gasho-daemon";

/// gasho-daemon in a folder of `versions` (or wherever a release is unpacked).
pub fn binary_in(dir: &Path) -> PathBuf {
    dir.join(gasho_os::fs::program_file(PROGRAM))
}

/// Whether a file may be run (`fs.accessSync(file, X_OK)`).
pub fn executable(file: &Path) -> bool {
    gasho_os::fs::can_run(file)
}

/// What runs the version installed in `dir`: its gasho-daemon if it may be run (as the service's SERVICE_SCRIPT
/// chooses, with `[ -x ]`), else the TypeScript one's cli.js on Node.js; None when it has neither (not a whole
/// install).
pub fn program_in(dir: &Path, node: &str) -> Option<Vec<String>> {
    let binary = binary_in(dir);
    if executable(&binary) {
        return Some(vec![binary.to_string_lossy().into_owned()]);
    }
    let cli = cli_in(dir);
    cli.exists()
        .then(|| vec![node.to_string(), cli.to_string_lossy().into_owned()])
}

/// The layout's versions folder, as configured and as its real path (they differ when a folder above it is a link).
pub fn versions_dirs(layout: &Layout) -> Vec<PathBuf> {
    let mut dirs = vec![layout.versions.clone()];
    if let Ok(real) = gasho_os::fs::real_path(&layout.versions)
        && real != layout.versions
    {
        dirs.push(real);
    }
    dirs
}

/// How the program at `program` (its real path) was installed: as the gasho-daemon of a folder of `versions_dirs`, or
/// else built from a clone (or run from anywhere else, such as where install.sh unpacked it).
pub fn install_of(program: &Path, versions_dirs: &[PathBuf]) -> Install {
    for dir in versions_dirs {
        let Ok(rel) = program.strip_prefix(dir) else { continue };
        let Some(Component::Normal(version)) = rel.components().next() else {
            continue;
        };
        let version = version.to_string_lossy();
        if is_version(&version) && binary_in(&dir.join(&*version)) == program {
            return Install::Managed {
                version: version.into_owned(),
            };
        }
    }
    Install::Repo {
        program: program.to_path_buf(),
    }
}

/// This program's real path (through ~/.local/bin/gasho-daemon and `current`).
pub fn this_program() -> PathBuf {
    std::env::current_exe()
        .and_then(gasho_os::fs::real_path)
        .unwrap_or_default()
}

/// How this program was installed. The service's copy (place_service_copy) is the version it was copied from: this
/// one.
pub fn this_install(layout: &Layout) -> Install {
    let program = this_program();
    if is_service_copy(&program, layout) {
        return Install::Managed {
            version: crate::daemon::DAEMON_VERSION.into(),
        };
    }
    install_of(&program, &versions_dirs(layout))
}

/// Whether the program at `program` (its real path) is the service's copy of the layout.
pub fn is_service_copy(program: &Path, layout: &Layout) -> bool {
    program == layout.service_copy || gasho_os::fs::real_path(&layout.service_copy).is_ok_and(|c| c == program)
}

/// The gasho-daemon whose folder has this program's gasho-terminal-host and claude-plugin/: this program's real path,
/// or for the service's copy, which has nothing beside it, its version's in `versions` (a session's terminal runs from
/// there, and Updater::prune keeps the versions processes run from).
pub fn this_release_program() -> PathBuf {
    let program = std::env::current_exe()
        .map(|e| gasho_os::fs::real_path(&e).unwrap_or(e))
        .unwrap_or_default();
    let layout = layout_of();
    if !is_service_copy(&program, &layout) {
        return program;
    }
    let binary = binary_in(&version_dir(&layout, crate::daemon::DAEMON_VERSION));
    gasho_os::fs::real_path(&binary).unwrap_or(binary)
}

/// macOS keeps what the user allowed gasho-daemon (the Documents folder and the like: TCC) by the path of the program
/// launchd started first for the service (the responsible process's: a later exec does not change it) and by its
/// designated requirement. A release's requirement is the same in every version (the identifier and Developer ID's
/// team, scripts/sign.ts), but each version lies in a folder of its own, so launchd starts a copy at a path that stays
/// (Layout::service_copy, copy_argv), which becomes current's version as it starts (copy_start, main.rs). An agent of
/// the form before (SERVICE_SCRIPT on current), until launchd loads it again, starts current's gasho-daemon, which puts
/// a copy of itself there and runs it. Returns the copy to run, None when `program` (its real path) is the copy already.
pub fn place_service_copy(program: &Path, layout: &Layout) -> std::io::Result<Option<PathBuf>> {
    if is_service_copy(program, layout) {
        return Ok(None);
    }
    let copy = &layout.service_copy;
    let mut tmp = copy.clone().into_os_string();
    tmp.push(format!(".{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    // A new file renamed over the old one: macOS kills a process whose program is written over in place.
    std::fs::copy(program, &tmp)
        .and_then(|_| std::fs::rename(&tmp, copy))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
    Ok(Some(copy.clone()))
}

/// What the copy launchd started as the service does first (main.rs), by the version `current` links to.
#[derive(Debug, PartialEq)]
pub enum CopyStart {
    /// The copy is of that version (or `current` links to none, or to a folder with nothing to run): it runs as it is.
    Run,
    /// That version's gasho-daemon (its real path): it is put at the copy's path and run from there, whoever switched
    /// `current` (an update, a version on trial that went back, the TypeScript one, by hand).
    Replace(PathBuf),
    /// The TypeScript gasho-daemon's lib/cli.js in `current`: Node.js runs it, as SERVICE_SCRIPT does. The copy stays
    /// as it is, for when `current` goes on to a 1.x again.
    TypeScript(PathBuf),
}

pub fn copy_start(layout: &Layout, version: &str) -> CopyStart {
    if crate::self_update::current_version(layout).is_none_or(|c| c == version) {
        return CopyStart::Run;
    }
    let binary = binary_in(&layout.current);
    if executable(&binary) {
        return CopyStart::Replace(gasho_os::fs::real_path(&binary).unwrap_or(binary));
    }
    let cli = cli_in(&layout.current);
    if cli.exists() {
        return CopyStart::TypeScript(cli);
    }
    CopyStart::Run
}

/// The command to type for gasho-daemon, in messages ("… register", "… run"): the link `gasho-daemon install` puts in
/// ~/.local/bin, or the program built from a clone.
pub fn command_of(i: &Install) -> String {
    match i {
        Install::Repo { program } => program.to_string_lossy().into_owned(),
        Install::Managed { .. } => PROGRAM.into(),
    }
}

/// The path to run gasho-daemon by in a command kept across updates (the hooks' in Claude Code's settings): `current`'s
/// gasho-daemon for an installed version, whose own folder an update removes; the program itself, built from a clone.
pub fn lasting_program(i: &Install, layout: &Layout) -> PathBuf {
    match i {
        Install::Repo { program } => program.clone(),
        Install::Managed { .. } => binary_in(&layout.current),
    }
}

/// Where releases are downloaded from: GASHO_DAEMON_RELEASES, else gasho.4rtofl.org/daemon (#24).
pub fn releases_base() -> String {
    match std::env::var(RELEASES_ENV) {
        Ok(b) if !b.is_empty() => b.trim_end_matches('/').to_string(),
        _ => DEFAULT_RELEASES.into(),
    }
}

/// What runs on the working server to install gasho-daemon, to switch from the TypeScript one, or to set it up again.
pub fn install_command() -> String {
    if cfg!(windows) {
        return format!("irm {}/install.ps1 | iex", releases_base());
    }
    format!("curl -fsSL {}/install.sh | sh", releases_base())
}

/// What the service set up by `gasho-daemon install` runs on Linux, and on macOS until launchd loads the agent of the
/// copy (copy_argv): /bin/sh -c SERVICE_SCRIPT gasho-daemon <node> <current> run. It runs current's gasho-daemon if it
/// has one, else the TypeScript gasho-daemon's lib/cli.js on Node.js, so that a version that goes back by switching
/// `current` starts as it is, whichever of the two it is. The values are arguments, never quoted into it.
pub const SERVICE_SCRIPT: &str = r#"n=$1 c=$2; shift 2; [ -x "$c/gasho-daemon" ] && exec "$c/gasho-daemon" "$@"; exec "$n" "$c/node_modules/@4rtofl/gasho-daemon/lib/cli.js" "$@""#;

/// The script the TypeScript gasho-daemon's `service install` writes (0.41.0, 4rtofl/Gasho.Legacy#386), on current's
/// package: /bin/sh -c TS_SERVICE_SCRIPT gasho-daemon <node> <package> native/<machine>/gasho-daemon run. A release of
/// the Rust one, which is flat, it starts only through the link installer::ts_program_link() (not there in 1.0.9 and
/// older).
pub const TS_SERVICE_SCRIPT: &str =
    r#"n=$1 d=$2 b=$2/$3; shift 3; [ -x "$b" ] && exec "$b" "$@"; exec "$n" "$d/lib/cli.js" "$@""#;

/// What the service set up by `gasho-daemon install` runs (before "run") through SERVICE_SCRIPT, with `node` for a
/// version without gasho-daemon (the TypeScript one).
pub fn managed_argv(node: &str, layout: &Layout) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        SERVICE_SCRIPT.into(),
        PROGRAM.into(),
        node.into(),
        layout.current.to_string_lossy().into_owned(),
    ]
}

/// What launchd starts (before "run") on macOS for a version `gasho-daemon install` set up: the copy itself, at the
/// path macOS keeps what the user allowed by (place_service_copy). It needs no Node.js: for the TypeScript one it runs
/// the first `node` on the service's PATH, which has Node.js's folder first (service_path).
pub fn copy_argv(layout: &Layout) -> Vec<String> {
    vec![layout.service_copy.to_string_lossy().into_owned()]
}

/// What the service runs (before "run") and in which folder: the version that `current` links to (on macOS through
/// the copy, elsewhere through SERVICE_SCRIPT), or the program built from a clone.
pub fn service_command(i: &Install, node: &str, home: &Path, layout: &Layout) -> (Vec<String>, PathBuf) {
    service_command_on(std::env::consts::OS, i, node, home, layout)
}

/// service_command on the system `os` names (std::env::consts::OS).
pub fn service_command_on(os: &str, i: &Install, node: &str, home: &Path, layout: &Layout) -> (Vec<String>, PathBuf) {
    match i {
        Install::Repo { program } => (vec![program.to_string_lossy().into_owned()], home.to_path_buf()),
        Install::Managed { .. } if os == "macos" => (copy_argv(layout), home.to_path_buf()),
        Install::Managed { .. } if os == "windows" => (
            vec![binary_in(&layout.current).to_string_lossy().into_owned()],
            home.to_path_buf(),
        ),
        Install::Managed { .. } => (managed_argv(node, layout), home.to_path_buf()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn versions_as_version_re() {
        assert!(is_version("0.41.0"));
        assert!(is_version("123456789.0.1"));
        assert!(!is_version("1234567890.0.1"));
        assert!(!is_version("0.41"));
        assert!(!is_version("0.41.0-rc.1"));
        assert!(!is_version("a.b.c"));
        assert!(!is_version(".1.2"));
    }

    #[test]
    fn the_layout_is_the_typescript_ones_and_a_release_lies_flat_in_its_folder() {
        let l = layout_in(Path::new("/h/.local/share/gasho/daemon"));
        assert_eq!(l.current, Path::new("/h/.local/share/gasho/daemon/current"));
        assert_eq!(l.trial_file, Path::new("/h/.local/share/gasho/daemon/trial.json"));
        assert_eq!(
            l.last_error_file,
            Path::new("/h/.local/share/gasho/daemon/last-error.json")
        );
        assert_eq!(
            cli_in(&version_dir(&l, "0.41.0")),
            Path::new("/h/.local/share/gasho/daemon/versions/0.41.0/node_modules/@4rtofl/gasho-daemon/lib/cli.js")
        );
        assert_eq!(
            binary_in(&version_dir(&l, "1.0.0")),
            Path::new("/h/.local/share/gasho/daemon/versions/1.0.0/gasho-daemon")
        );
        assert_eq!(l.service_copy, Path::new("/h/.local/share/gasho/daemon/gasho-daemon"));
    }

    #[test]
    fn the_services_copy_is_told_by_its_real_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        // GASHO_DAEMON_HOME through a link: the program's path is the real one.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let l = layout_in(&link);
        let version = binary_in(&version_dir(&l, "1.54.0"));
        std::fs::create_dir_all(version.parent().unwrap()).unwrap();
        std::fs::write(&version, "#!/bin/sh\n").unwrap();
        let version = std::fs::canonicalize(&version).unwrap();
        let copy = place_service_copy(&version, &l).unwrap().unwrap();
        assert!(is_service_copy(&std::fs::canonicalize(&copy).unwrap(), &l));
        assert!(is_service_copy(&l.service_copy, &l));
        assert!(!is_service_copy(&version, &l));
    }

    #[test]
    fn this_machine_is_named_as_node_names_it() {
        let m = machine();
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(m, "linux-x64");
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(m, "darwin-arm64");
        assert!(!m.is_empty());
    }

    #[test]
    fn how_it_was_installed_from_where_it_runs() {
        let l = layout_in(Path::new("/h/d"));
        let dirs = vec![l.versions.clone(), PathBuf::from("/real/d/versions")];
        let managed = binary_in(&version_dir(&l, "1.0.0"));
        assert_eq!(
            install_of(&managed, &dirs),
            Install::Managed {
                version: "1.0.0".into()
            }
        );
        // Through the real path of the versions folder.
        let real = Path::new("/real/d/versions/1.0.1/gasho-daemon");
        assert_eq!(
            install_of(real, &dirs),
            Install::Managed {
                version: "1.0.1".into()
            }
        );
        // Not the release's gasho-daemon: some other program in a version's folder, or one deeper in it.
        for other in [
            version_dir(&l, "1.0.0").join("gasho-terminal-host"),
            version_dir(&l, "1.0.0").join("node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon"),
            l.versions.join(".1.0.0-12-abc/gasho-daemon"),
        ] {
            assert!(matches!(install_of(&other, &dirs), Install::Repo { .. }), "{other:?}");
        }
        // Where install.sh unpacked it, and built from a clone.
        let unpacked = Path::new("/tmp/gasho-daemon.XXXX/gasho-daemon");
        assert!(matches!(install_of(unpacked, &dirs), Install::Repo { .. }));
        let built = Path::new("/src/Gasho.Daemon/target/release/gasho-daemon");
        assert_eq!(command_of(&install_of(built, &dirs)), built.to_string_lossy());
        assert_eq!(
            command_of(&Install::Managed {
                version: "1.0.0".into()
            }),
            "gasho-daemon"
        );
        // The hooks' command outlives the version's folder: an update removes it.
        assert_eq!(
            lasting_program(&install_of(&managed, &dirs), &l),
            Path::new("/h/d/current/gasho-daemon")
        );
        assert_eq!(lasting_program(&install_of(built, &dirs), &l), built);
    }

    #[test]
    fn the_service_runs_current_through_the_script() {
        let l = layout_in(Path::new("/h/d"));
        let argv = managed_argv("/usr/bin/node", &l);
        assert_eq!(
            argv,
            vec![
                "/bin/sh".to_string(),
                "-c".into(),
                SERVICE_SCRIPT.into(),
                "gasho-daemon".into(),
                "/usr/bin/node".into(),
                "/h/d/current".into(),
            ]
        );
        let built = Install::Repo {
            program: "/src/target/release/gasho-daemon".into(),
        };
        let (argv, cwd) = service_command(&built, "/opt/node/bin/node", Path::new("/h"), &l);
        assert_eq!(argv, vec!["/src/target/release/gasho-daemon"]);
        assert_eq!(cwd, Path::new("/h"));
    }

    #[test]
    fn on_macos_the_service_starts_the_copy_and_elsewhere_current_through_the_script() {
        let l = layout_in(Path::new("/h/d"));
        let managed = Install::Managed {
            version: "1.0.0".into(),
        };
        let (argv, cwd) = service_command_on("macos", &managed, "/usr/bin/node", Path::new("/h"), &l);
        assert_eq!(argv, vec!["/h/d/gasho-daemon".to_string()]);
        assert_eq!(argv, copy_argv(&l));
        assert_eq!(cwd, Path::new("/h"));
        let (argv, _) = service_command_on("linux", &managed, "/usr/bin/node", Path::new("/h"), &l);
        assert_eq!(argv, managed_argv("/usr/bin/node", &l));
        // Built from a clone: the program itself, on either.
        let built = Install::Repo {
            program: "/src/target/release/gasho-daemon".into(),
        };
        for os in ["macos", "linux"] {
            let (argv, _) = service_command_on(os, &built, "/usr/bin/node", Path::new("/h"), &l);
            assert_eq!(argv, vec!["/src/target/release/gasho-daemon"], "{os}");
        }
    }

    #[test]
    fn the_copy_launchd_starts_runs_as_it_is_only_when_it_is_of_the_version_current_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let l = layout_in(dir.path());
        // Nothing installed yet (no `current`): as it is.
        assert_eq!(copy_start(&l, "1.2.0"), CopyStart::Run);
        let program = |v: &str| {
            let b = binary_in(&version_dir(&l, v));
            std::fs::create_dir_all(b.parent().unwrap()).unwrap();
            crate::util::write_program(&b, "#!/bin/sh\n");
            std::fs::canonicalize(&b).unwrap()
        };
        let (before, after) = (program("1.1.0"), program("1.2.0"));
        let link = |v: &str| {
            let _ = std::fs::remove_file(&l.current);
            std::os::unix::fs::symlink(Path::new("versions").join(v), &l.current).unwrap();
        };
        link("1.2.0");
        assert_eq!(copy_start(&l, "1.2.0"), CopyStart::Run);
        // An update switched `current` and ended: the copy, still the version before, is replaced with the new one.
        assert_eq!(copy_start(&l, "1.1.0"), CopyStart::Replace(after));
        // Its trial went back: the copy, now the new version, is replaced with the version before.
        link("1.1.0");
        assert_eq!(copy_start(&l, "1.2.0"), CopyStart::Replace(before));
        // The TypeScript gasho-daemon in `current` (gone back to it): Node.js on its lib/cli.js, as SERVICE_SCRIPT ran it.
        let cli = cli_in(&version_dir(&l, "0.41.0"));
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "").unwrap();
        link("0.41.0");
        assert_eq!(copy_start(&l, "1.2.0"), CopyStart::TypeScript(cli_in(&l.current)));
        // A version's folder with neither: as it is.
        std::fs::create_dir_all(version_dir(&l, "1.3.0")).unwrap();
        link("1.3.0");
        assert_eq!(copy_start(&l, "1.2.0"), CopyStart::Run);
    }

    #[test]
    fn the_script_runs_current_s_gasho_daemon_else_the_typescript_cli_js() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        let cli = cli_in(&current);
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "").unwrap();
        let node = dir.path().join("node");
        crate::util::write_program(&node, "#!/bin/sh\necho node \"$@\"\n");
        let run = || {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", SERVICE_SCRIPT, "gasho-daemon"])
                .arg(&node)
                .arg(&current)
                .arg("run")
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(run(), format!("node {} run\n", cli.display()));
        let binary = binary_in(&current);
        crate::util::write_program(&binary, "#!/bin/sh\necho binary \"$@\"\n");
        // Not runnable: still cli.js.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(run().starts_with("node "));
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(run(), "binary run\n");
    }

    #[test]
    fn releases_come_from_gasho_4rtofl_org_unless_told_otherwise() {
        // Only reads the variable; the tests do not set it.
        if std::env::var_os(RELEASES_ENV).is_none() {
            assert_eq!(releases_base(), "https://gasho.4rtofl.org/daemon");
            assert_eq!(
                install_command(),
                "curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh"
            );
        }
    }
}
