// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::read::{FILES, LINK, NONE, NOT_HTML, PAGES, c_name, open_in, read_file};
use super::*;

struct Place {
    store: Store,
    /// Has the session's folder "work", and what is outside of it.
    dir: tempfile::TempDir,
}

impl Place {
    fn new() -> Place {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("work")).unwrap();
        Place {
            store: Store::new(dir.path().join("tickets")),
            dir,
        }
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    /// `file` is from the folder that has "work".
    fn write(&self, file: &str, text: impl AsRef<[u8]>) {
        let file = self.dir.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn put(&self, asked: &str) -> Result<Arc<Bundle>, String> {
        self.store.put("s", &self.work(), asked)
    }

    fn kept(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("tickets"))
            .into_iter()
            .flatten()
            .count()
    }
}

fn listed(b: &Bundle) -> Vec<(&str, &str, &str)> {
    b.pages
        .iter()
        .map(|p| (p.id.as_str(), p.title.as_str(), p.file.as_str()))
        .collect()
}

#[test]
fn a_file_is_a_page_and_nothing_beside_it_comes_along() {
    let p = Place::new();
    p.write("work/out/plan.html", "<title> 返済の\n計算 </title>");
    p.write("work/out/secret.txt", "x");
    let b = p.put("out/plan.html").unwrap();
    assert!(text::is_ticket(&b.ticket));
    assert_eq!(listed(&b), [("p1", "返済の 計算", "plan.html")]);
    assert_eq!((b.path.as_str(), b.is_folder()), ("out/plan.html", false));
    assert!(!b.has("secret.txt"));
    let whole = p.work().join("out/../out/plan.html");
    assert_eq!(p.put(whole.to_str().unwrap()).unwrap().path, "out/plan.html");
    // Without a title it goes by its name.
    p.write("work/a.htm", "x");
    assert_eq!(listed(&p.put("./a.htm").unwrap()), [("p1", "a.htm", "a.htm")]);
    for (asked, why) in [
        ("out/secret.txt", NOT_HTML),
        ("none.html", NONE),
        ("a.htm/b.html", NONE),
    ] {
        let e = p.put(asked).err().unwrap();
        assert!(e.starts_with(why) && e.ends_with(asked), "{e}");
    }
}

// 2
#[test]
fn a_folder_has_the_pages_that_its_list_names() {
    let p = Place::new();
    p.write("work/b/index.html", "<title>frame</title>");
    p.write("work/b/views/01.html", "<title>t1</title>");
    p.write("work/b/views/02.html", "<title>t2</title>");
    p.write("work/b/other.html", "<title>o</title>");
    p.write("work/b/a/b.css", "p{}");
    p.write("work/b/.git/config", "x");
    let list = r#"[{ "file": "02.html", "label": "二" }, { "file": "views/01.html" }, { "file": "./other.html" },
        { "file": "02.html" }]"#;
    for text in [list.to_string(), format!(r#"{{ "views": {list} }}"#)] {
        p.write("work/b/views.json", text);
        let b = p.put("b").unwrap();
        assert_eq!(
            listed(&b),
            [
                ("p1", "二", "views/02.html"),
                ("p2", "t1", "views/01.html"),
                ("p3", "o", "other.html")
            ]
        );
        assert_eq!((b.path.as_str(), b.is_folder()), ("b/", true));
        assert_eq!(b.read("a/b.css").unwrap(), b"p{}");
        assert!(!b.has(".git/config"));
    }
    std::fs::remove_file(p.work().join("b/views.json")).unwrap();
    p.write("work/b/a.html", "<title>a</title>");
    let titles: Vec<_> = p.put("b/").unwrap().pages.iter().map(|p| p.title.clone()).collect();
    assert_eq!(titles, ["frame", "a", "o"]);
}

// 9
#[test]
fn a_list_names_no_file_outside_of_its_folder() {
    let p = Place::new();
    p.write("work/out.html", "x");
    let whole = p.work().join("out.html").to_str().unwrap().to_string();
    for file in ["../out.html", "views/../../out.html", &whole, "none.html", ""] {
        p.write(
            "work/b/views.json",
            serde_json::json!({ "views": [{ "file": file }] }).to_string(),
        );
        let e = p.put("b").err().unwrap();
        assert!(e.contains("フォルダーの中にありません"), "{file}: {e}");
    }
    p.write("work/b/views.json", "{");
    assert!(p.put("b").err().unwrap().contains("views.json を読めませんでした"));
    p.write("work/b/views.json", r#"{ "views": [] }"#);
    assert!(p.put("b").err().unwrap().starts_with(NOT_HTML));
    assert_eq!(p.kept(), 0);
}

// 9
#[test]
fn what_is_outside_of_the_sessions_folder_is_refused() {
    let p = Place::new();
    p.write("out.html", "x");
    p.write("work2/a.html", "x");
    p.write("work/a.html", "x");
    let whole = |f: &str| p.dir.path().join(f).to_str().unwrap().to_string();
    for asked in [
        "../out.html",
        "x/../../out.html",
        "../work2/a.html",
        "..",
        "/",
        "",
        "a\0.html",
        &whole("out.html"),
        &whole("work2/a.html"),
        &whole("work/../out.html"),
    ] {
        let e = p.put(asked).err().unwrap();
        assert!(
            e.contains("セッションのフォルダーの中にある HTML だけ"),
            "{asked:?}: {e}"
        );
    }
    assert_eq!(p.kept(), 0);
}

// 9
#[test]
fn a_link_is_followed_nowhere() {
    let p = Place::new();
    p.write("out/a.html", "outside");
    p.write("work/b/index.html", "x");
    symlink(p.dir.path().join("out/a.html"), p.work().join("link.html")).unwrap();
    symlink(p.dir.path().join("out"), p.work().join("out")).unwrap();
    symlink(p.dir.path().join("out/a.html"), p.work().join("b/a.html")).unwrap();
    symlink(p.dir.path().join("out"), p.work().join("b/out")).unwrap();
    symlink("index.html", p.work().join("b/inner.html")).unwrap();
    for asked in ["link.html", "out", "out/a.html"] {
        let e = p.put(asked).err().unwrap();
        assert!(e.starts_with(LINK), "{asked}: {e}");
    }
    // In a folder they are left out.
    let b = p.put("b").unwrap();
    assert_eq!(b.files.keys().collect::<Vec<_>>(), ["index.html"]);
    // Neither a file that turns into a link after it was looked at.
    let work = File::open(p.work()).unwrap();
    assert!(read_file(&work, OsStr::new("link.html"), 100).is_err());
    assert!(open_in(&work, OsStr::new("out"), true).is_err());
    // The session's folder may be one itself.
    symlink(p.work(), p.dir.path().join("w")).unwrap();
    let through = p.dir.path().join("w");
    for asked in [
        "b/index.html".into(),
        p.work().join("b/index.html"),
        through.join("b/index.html"),
    ] {
        assert_eq!(
            p.store.put("s", &through, asked.to_str().unwrap()).unwrap().path,
            "b/index.html"
        );
    }
}

// 9
#[test]
fn the_sessions_folder_is_known_by_its_other_names() {
    let p = Place::new();
    p.write("work/b/index.html", "x");
    p.write("out/a.html", "outside");
    // As /tmp of macOS leads to /private/tmp, where the session tells that it is.
    symlink(p.dir.path(), p.dir.path().join("up")).unwrap();
    let real = p.work().canonicalize().unwrap();
    let by = |f: &str| p.dir.path().join("up").join(f).to_str().unwrap().to_string();
    assert_eq!(
        p.store.put("s", &real, &by("work/b/index.html")).unwrap().path,
        "b/index.html"
    );
    assert_eq!(p.store.put("s", &real, &by("work/b")).unwrap().path, "b/");
    for asked in ["out/a.html", "work/../out/a.html"] {
        let put = p.store.put("s", &real, &by(asked));
        assert!(put.is_err(), "{asked}");
    }
}

#[test]
fn a_pipe_does_not_hold_it_up() {
    let p = Place::new();
    p.write("work/b/index.html", "x");
    for at in ["b/pipe.html", "pipe.html"] {
        let at = c_name(p.work().join(at).as_os_str()).unwrap();
        // SAFETY: the name ends with a NUL.
        assert_eq!(unsafe { libc::mkfifo(at.as_ptr(), 0o600) }, 0);
    }
    assert!(p.put("pipe.html").is_err());
    assert_eq!(p.put("b").unwrap().files.len(), 1);
}

// 14
#[test]
fn what_is_too_large_is_refused_with_why() {
    let p = Place::new();
    let mb = |n: usize| vec![b' '; n * 1024 * 1024];
    p.write("work/a.html", mb(10));
    assert!(p.put("a.html").is_ok());
    p.write("work/a.html", [mb(10), vec![b' ']].concat());
    assert!(p.put("a.html").err().unwrap().contains("10MB まで"));
    p.write("work/b/index.html", "x");
    p.write("work/b/a.bin", mb(30));
    p.write("work/b/b.bin", mb(20));
    assert!(p.put("b").err().unwrap().contains("50MB まで"));
    for n in 0..PAGES + 1 {
        p.write(&format!("work/c/{n}.html"), "x");
    }
    assert!(p.put("c").err().unwrap().contains("50 まで"));
    for n in 0..FILES + 1 {
        p.write(&format!("work/d/{n}.css"), "x");
    }
    assert!(p.put("d").err().unwrap().contains("500 まで"));
    assert_eq!(p.kept(), 1);
}

// 11
#[test]
fn the_copy_stays_as_it_was() {
    let p = Place::new();
    p.write("work/b/index.html", "<title>one</title>");
    p.write("work/b/a.css", "one");
    let b = p.put("b").unwrap();
    p.write("work/b/index.html", "<title>two</title>");
    std::fs::remove_file(p.work().join("b/a.css")).unwrap();
    let again = p.put("b").unwrap();
    assert_ne!(b.ticket, again.ticket);
    std::fs::remove_dir_all(p.work()).unwrap();
    // Also once gasho-daemon starts anew.
    for store in [&p.store, &Store::new(p.dir.path().join("tickets"))] {
        let b = store.get("s", &b.ticket).unwrap();
        assert_eq!(listed(&b), [("p1", "one", "index.html")]);
        assert_eq!(b.read("index.html").unwrap(), b"<title>one</title>");
        assert_eq!(b.read("a.css").unwrap(), b"one");
        assert_eq!(store.get("s", &again.ticket).unwrap().pages[0].title, "two");
    }
}

#[test]
fn only_this_user_may_read_the_copy() {
    let p = Place::new();
    p.write("work/a.html", "x");
    let b = p.put("a.html").unwrap();
    let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&p.dir.path().join("tickets")), 0o700);
    assert_eq!(mode(&b.dir), 0o700);
    for f in std::fs::read_dir(&b.dir).unwrap().flatten() {
        assert_eq!(mode(&f.path()), 0o600, "{:?}", f.path());
    }
}

// 9, 15
#[test]
fn a_ticket_is_its_sessions_and_goes_with_the_last_that_has_it() {
    let p = Place::new();
    p.write("work/a.html", "<title>a</title>");
    let b = p.put("a.html").unwrap();
    let line = text::line_of(&b.ticket);
    assert!(p.store.get("other", &b.ticket).is_none());
    assert!(p.store.told("other", &line).is_none());
    assert_eq!(p.store.told("s", &line).unwrap(), [b.told()]);
    assert!(p.store.told("s", "[html:000000000000]").is_none());

    p.store.fork("s", "fork");
    p.store.rekey("s", "new");
    // What the one it was forked from puts out later is not the fork's.
    let later = p.store.put("new", &p.work(), "a.html").unwrap();
    let dir = p.dir.path().join("tickets");
    for store in [&p.store, &Store::new(dir.clone())] {
        assert!(store.get("s", &b.ticket).is_none());
        assert!(store.get("new", &b.ticket).is_some() && store.get("fork", &b.ticket).is_some());
        assert!(store.get("fork", &later.ticket).is_none());
        assert_eq!(store.sessions(), ["fork", "new"]);
    }
    p.store.forget("new");
    assert_eq!(p.kept(), 1);
    assert!(b.read("a.html").is_some());
    p.store.forget("fork");
    assert_eq!(p.kept(), 0);
    assert!(Store::new(dir).sessions().is_empty());
}

#[test]
fn what_was_cut_off_goes_at_the_next_start() {
    let p = Place::new();
    p.write("work/a.html", "x");
    let b = p.put("a.html").unwrap();
    p.write("tickets/.new-abcdefabcdef/0", "x");
    p.write("tickets/abcdefabcdef/0", "x");
    p.write("tickets/abcdefabcdeg/ticket.json", "{");
    let store = Store::new(p.dir.path().join("tickets"));
    assert_eq!(p.kept(), 1);
    assert!(store.get("s", &b.ticket).is_some());
}
