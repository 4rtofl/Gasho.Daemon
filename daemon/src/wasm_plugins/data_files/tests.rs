// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn given(data_dir: &Path, arg: &str) -> Result<(String, String, PathBuf), String> {
    let start = arg.find('/').unwrap_or(arg.len());
    let args = ["comment".to_string(), arg.to_string()];
    let (args, copies) = copied(data_dir, &args, &[gh_args::File { index: 1, start }])?;
    assert_eq!(args[0], "comment");
    let copy = copies.0[0].clone();
    let text = std::fs::read_to_string(&args[1][start..]).unwrap();
    drop(copies);
    assert!(!copy.exists(), "{}", copy.display());
    Ok((args[1][..start].to_string(), text, copy))
}

// 完了の条件 6: a body in a file of the data-dir goes to gh, as a copy.
#[test]
fn a_file_of_the_data_dir_is_given_as_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("tmp")).unwrap();
    std::fs::write(data.join("tmp/body.md"), "本文").unwrap();
    for before in ["", "--body-file=", "body=@"] {
        let (kept, text, copy) = given(&data, &format!("{before}{}/tmp/body.md", data.display())).unwrap();
        assert_eq!((kept.as_str(), text.as_str()), (before, "本文"));
        assert!(!copy.starts_with(&data));
    }
}

// 4rtofl/Gasho.Epic#1338: no file outside the data-dir, whatever the component calls it.
#[test]
fn nothing_outside_the_data_dir_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("folder")).unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, "secret").unwrap();
    std::os::unix::fs::symlink(&secret, data.join("link")).unwrap();
    std::os::unix::fs::symlink(dir.path(), data.join("up")).unwrap();
    std::fs::write(data.join("large"), vec![b'a'; MAX_TEXT as usize + 1]).unwrap();
    let fifo = std::ffi::CString::new(data.join("fifo").to_str().unwrap()).unwrap();
    // SAFETY: mkfifo(3) with a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let data_dir = data.display();
    for arg in [
        secret.display().to_string(),
        format!("{data_dir}/../secret"),
        format!("{data_dir}/link"),
        format!("{data_dir}/up/secret"),
        format!("{data_dir}/folder"),
        format!("{data_dir}/fifo"),
        format!("{data_dir}/none"),
        format!("{data_dir}/large"),
        format!("{data_dir}2/secret"),
        data_dir.to_string(),
        "-".into(),
        "body.md".into(),
    ] {
        assert!(given(&data, &arg).is_err(), "{arg}");
    }
}
