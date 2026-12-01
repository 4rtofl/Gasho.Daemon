// How this gasho-daemon was installed (install.ts): built from a clone of the repository (cargo), as the npm package
// run through npx (kept in npx's cache, which npm may clear), as that package installed for good (npm install -g), or
// by `service install` in a folder of its own per version (see Layout), which Gasho can update. The commands it
// suggests and the service that keeps it running depend on it. The folders, the files beside them and the service's
// command are those of the TypeScript gasho-daemon, so that either can run from what the other set up.
use std::path::{Component, Path, PathBuf};

use crate::util::home_dir;

/// The package on GitHub Packages (npm.pkg.github.com); its scope is the repository's owner.
pub const PACKAGE_NAME: &str = "@4rtofl/gasho-daemon";

#[derive(Clone, Debug, PartialEq)]
pub enum Install {
    /// Built from a clone of the repository: the program as cargo built it.
    Repo {
        program: PathBuf,
    },
    Npx,
    /// The npm package installed for good (npm install -g): its program.
    Package {
        program: PathBuf,
    },
    /// Installed by `service install` (or by an update) in `versions/<version>` of the layout.
    Managed {
        version: String,
    },
}

/// Where `service install` and updates put gasho-daemon: each version in a folder of its own (an npm prefix:
/// versions/0.15.0/node_modules/@4rtofl/gasho-daemon), and `current`, a link to the one the service runs. Switching
/// versions changes the link alone; the service's file stays as it is.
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
}

/// The layout under GASHO_DAEMON_HOME, else under $XDG_DATA_HOME/gasho/daemon (~/.local/share/gasho/daemon).
pub fn layout_of() -> Layout {
    let root = match std::env::var("GASHO_DAEMON_HOME") {
        Ok(r) if !r.is_empty() => PathBuf::from(r),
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
    }
}

/// A version as the package registry has it, and as a folder of `versions` is named: x.y.z
/// (`/^\d{1,9}\.\d{1,9}\.\d{1,9}$/`).
pub fn is_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| (1..=9).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The folder of a version, the package inside it, and the package's cli.js.
pub fn version_dir(layout: &Layout, version: &str) -> PathBuf {
    layout.versions.join(version)
}

pub fn package_in(dir: &Path) -> PathBuf {
    PACKAGE_NAME.split('/').fold(dir.join("node_modules"), |p, s| p.join(s))
}

pub fn cli_in(dir: &Path) -> PathBuf {
    package_in(dir).join("lib").join("cli.js")
}

/// This machine as Node.js names it (`process.platform`-`process.arch`), as the package names the folders of native/.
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

/// Where a package has gasho-daemon built for this machine, from the package's folder: native/<platform>-<arch>/.
pub fn binary_path() -> String {
    format!("native/{}/gasho-daemon", machine())
}

pub fn binary_in(dir: &Path) -> PathBuf {
    package_in(dir).join(binary_path())
}

/// Whether a file may be run (`fs.accessSync(file, X_OK)`).
pub fn executable(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: access(2) with a NUL-terminated path; it only reads.
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// What runs the version installed in `dir`: its binary for this machine if it has one that may be run (as the
/// service's SERVICE_SCRIPT chooses, with `[ -x ]`), else its cli.js on Node.js; None when it has neither (not a whole
/// install, or none for this machine).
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
    if let Ok(real) = std::fs::canonicalize(&layout.versions)
        && real != layout.versions
    {
        dirs.push(real);
    }
    dirs
}

/// How the program at `program` (its real path) was installed: in a folder of `versions_dirs`, in npx's cache, in
/// node_modules, or else built from a clone (installOf in install.ts, with the binary in place of cli.js).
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
    let parts: Vec<_> = program.components().collect();
    let has = |name: &str| parts.iter().any(|c| c.as_os_str() == name);
    if has("_npx") {
        return Install::Npx;
    }
    if has("node_modules") {
        return Install::Package {
            program: program.to_path_buf(),
        };
    }
    Install::Repo {
        program: program.to_path_buf(),
    }
}

/// How this program was installed (its real path, as Node.js sees a file it runs).
pub fn this_install(layout: &Layout) -> Install {
    let program = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    install_of(&program, &versions_dirs(layout))
}

/// The command to type for gasho-daemon, in messages ("… register", "… run").
pub fn command_of(i: &Install) -> String {
    match i {
        Install::Repo { program } => program.to_string_lossy().into_owned(),
        Install::Npx | Install::Managed { .. } => format!("npx {PACKAGE_NAME}"),
        Install::Package { .. } => "gasho-daemon".into(),
    }
}

/// What the service set up by `service install` runs: /bin/sh -c SERVICE_SCRIPT gasho-daemon <node> <package>
/// BINARY_PATH run, the package being the one in `current`. It runs the package's binary for this machine if it has
/// one, else its lib/cli.js on Node.js, so that one file starts both gasho-daemon in TypeScript and in Rust, and a
/// version that goes back by switching `current` starts as it is. The values are arguments, never quoted into it;
/// the TypeScript gasho-daemon writes the same.
pub const SERVICE_SCRIPT: &str =
    r#"n=$1 d=$2 b=$2/$3; shift 3; [ -x "$b" ] && exec "$b" "$@"; exec "$n" "$d/lib/cli.js" "$@""#;

/// What the service set up by `service install` runs (before "run"), with `node` for a version without the binary.
pub fn managed_argv(node: &str, layout: &Layout) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        SERVICE_SCRIPT.into(),
        "gasho-daemon".into(),
        node.into(),
        package_in(&layout.current).to_string_lossy().into_owned(),
        binary_path(),
    ]
}

/// What the service runs (before "run") and in which folder. npx's cache is not a place to point at, so a service set
/// up from npx runs npx again for the same version, from its cache when it is there (--prefer-offline). One set up by
/// `service install` runs the version that `current` links to (SERVICE_SCRIPT). One built from a clone runs that
/// program (the TypeScript one runs the clone's cli.ts, in the clone).
pub fn service_command(i: &Install, node: &str, version: &str, home: &Path, layout: &Layout) -> (Vec<String>, PathBuf) {
    match i {
        Install::Repo { program } | Install::Package { program } => {
            (vec![program.to_string_lossy().into_owned()], home.to_path_buf())
        }
        Install::Npx => {
            let npx = Path::new(node).parent().unwrap_or(Path::new("")).join("npx");
            (
                vec![
                    npx.to_string_lossy().into_owned(),
                    "--yes".into(),
                    "--prefer-offline".into(),
                    format!("{PACKAGE_NAME}@{version}"),
                ],
                home.to_path_buf(),
            )
        }
        Install::Managed { .. } => (managed_argv(node, layout), home.to_path_buf()),
    }
}

#[cfg(test)]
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
    fn the_layout_is_the_typescript_ones() {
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
            binary_in(&version_dir(&l, "0.42.0")),
            Path::new(&format!(
                "/h/.local/share/gasho/daemon/versions/0.42.0/node_modules/@4rtofl/gasho-daemon/native/{}/gasho-daemon",
                machine()
            ))
        );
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
        let managed = binary_in(&version_dir(&l, "0.42.0"));
        assert_eq!(
            install_of(&managed, &dirs),
            Install::Managed {
                version: "0.42.0".into()
            }
        );
        // Through the real path of the versions folder.
        let real = binary_in(Path::new("/real/d/versions/0.42.1"));
        assert_eq!(
            install_of(&real, &dirs),
            Install::Managed {
                version: "0.42.1".into()
            }
        );
        // Not the package's binary: some other program in a version's folder.
        let other = version_dir(&l, "0.42.0").join("gasho-daemon");
        assert!(matches!(install_of(&other, &dirs), Install::Repo { .. }));
        let npx = Path::new("/h/.npm/_npx/abc/node_modules/@4rtofl/gasho-daemon/native/linux-x64/gasho-daemon");
        assert_eq!(install_of(npx, &dirs), Install::Npx);
        let global = Path::new("/usr/lib/node_modules/@4rtofl/gasho-daemon/native/linux-x64/gasho-daemon");
        assert!(matches!(install_of(global, &dirs), Install::Package { .. }));
        let built = Path::new("/src/Gasho.Daemon/target/release/gasho-daemon");
        assert!(matches!(install_of(built, &dirs), Install::Repo { .. }));
        assert_eq!(command_of(&Install::Npx), "npx @4rtofl/gasho-daemon");
        assert_eq!(
            command_of(&Install::Managed {
                version: "0.42.0".into()
            }),
            "npx @4rtofl/gasho-daemon"
        );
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
                "/h/d/current/node_modules/@4rtofl/gasho-daemon".into(),
                format!("native/{}/gasho-daemon", machine()),
            ]
        );
        let (npx, cwd) = service_command(&Install::Npx, "/opt/node/bin/node", "0.42.0", Path::new("/h"), &l);
        assert_eq!(
            npx,
            vec![
                "/opt/node/bin/npx",
                "--yes",
                "--prefer-offline",
                "@4rtofl/gasho-daemon@0.42.0"
            ]
        );
        assert_eq!(cwd, Path::new("/h"));
    }

    #[test]
    fn the_script_runs_the_binary_else_cli_js() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("pkg");
        std::fs::create_dir_all(pkg.join("lib")).unwrap();
        std::fs::write(pkg.join("lib/cli.js"), "").unwrap();
        let node = dir.path().join("node");
        std::fs::write(&node, "#!/bin/sh\necho node \"$@\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = || {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", SERVICE_SCRIPT, "gasho-daemon"])
                .arg(&node)
                .arg(&pkg)
                .args(["native/x/gasho-daemon", "run"])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(run(), format!("node {}/lib/cli.js run\n", pkg.display()));
        std::fs::create_dir_all(pkg.join("native/x")).unwrap();
        std::fs::write(pkg.join("native/x/gasho-daemon"), "#!/bin/sh\necho binary \"$@\"\n").unwrap();
        // Not runnable: still cli.js.
        assert!(run().starts_with("node "));
        std::fs::set_permissions(
            pkg.join("native/x/gasho-daemon"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(run(), "binary run\n");
    }
}
