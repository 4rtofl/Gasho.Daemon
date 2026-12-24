// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::graphql::{Operation, operations};
use super::*;

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|x| x.to_string()).collect()
}

fn why(kind: Kind, a: &[&str]) -> String {
    match check(kind, &args(a)) {
        Err(why) => why,
        Ok(_) => panic!("{kind:?} allows {a:?}"),
    }
}

fn read(a: &[&str]) -> String {
    why(Kind::Read, a)
}

fn write(a: &[&str]) -> String {
    why(Kind::Write, a)
}

// 完了の条件 6: what the plugins of Gasho.Plugins give gh today is allowed, and no file is read in github.read.
#[test]
fn what_the_plugins_give_gh_is_allowed() {
    for (from, a) in table::READ {
        assert_eq!(check(Kind::Read, &args(a)), Ok(Vec::new()), "{from}: {a:?}");
    }
    for (from, a) in table::WRITE {
        let a = args(a);
        let files = check(Kind::Write, &a).unwrap_or_else(|e| panic!("{from}: {a:?}: {e}"));
        let paths: Vec<&str> = files.iter().map(|f| &a[f.index][f.start..]).collect();
        let named = a.iter().filter(|x| x.contains("DATA_DIR")).count();
        assert_eq!(paths, vec!["DATA_DIR/body.md"; named], "{from}");
    }
    assert!(table::READ.len() > 60 && table::WRITE.len() > 40);
}

// 完了の条件 2: nothing of github.write is allowed in github.read.
#[test]
fn what_changes_github_is_refused_in_read() {
    for (from, a) in table::WRITE {
        assert!(check(Kind::Read, &args(a)).is_err(), "{from}: {a:?}");
    }
    assert!(read(&["issue", "close", "1", "--repo", "o/r"]).contains("github.write"));
    assert!(write(&["issue", "view", "1", "--repo", "o/r"]).contains("github.read"));
    for a in [
        // A field alone makes a POST of it.
        &["api", "repos/o/r/labels", "-f", "name=x"][..],
        &["api", "repos/o/r/labels", "-fname=x"],
        &["api", "repos/o/r/labels", "-F", "name=x"],
        &["api", "repos/o/r/labels", "--field=name=x"],
        &["api", "repos/o/r/labels", "--raw-field", "name=x"],
        &["api", "-X", "POST", "repos/o/r/labels"],
        &["api", "-XPOST", "repos/o/r/labels"],
        &["api", "-X=POST", "repos/o/r/labels"],
        &["api", "--method", "DELETE", "repos/o/r"],
        &["api", "--method=PATCH", "repos/o/r"],
        &["api", "--input", "x.json", "repos/o/r/labels"],
        &["api", "--input=-", "repos/o/r/labels"],
        &["api", "/graphql"],
        &["api", "%67raphql"],
    ] {
        read(a);
    }
}

// 完了の条件 1・5: a subcommand or a flag that is not listed.
#[test]
fn what_is_not_listed_is_refused() {
    let repo = ["--repo", "o/r"];
    for a in [
        &[""][..],
        &[],
        &["pr"],
        &["auth", "token", "--hostname", "github.com"],
        &["auth", "status"],
        &["alias", "set", "x", "y"],
        &["extension", "install", "o/gh-x"],
        &["config", "get", "git_protocol"],
        &["secret", "list"],
        &["repo", "delete", "o/r"],
        &["repo", "clone", "o/r"],
        &["pr", "checkout", "1"],
        &["pr", "diff", "1"],
        &["run", "download", "1"],
        &["workflow", "run", "x"],
        &["gist", "list"],
        &["my-alias", "1"],
        // An alias of gh's own, another case, and flags before the subcommand.
        &["pr", "ls"],
        &["PR", "list"],
        &["--repo", "o/r", "pr", "list"],
        &["pr", "--repo", "o/r", "list"],
        &["-R", "o/r", "issue", "close", "1"],
        &["--", "pr", "list"],
        &["pr list"],
        &["api"],
        &["--hostname=x", "api", "user"],
    ] {
        read(a);
        write(a);
    }
    for more in [
        &["--web"][..],
        &["-w"],
        &["-dw"],
        &["-wR", "o/r"],
        &["--template", "{{.}}"],
        &["--template={{.}}"],
        &["-t", "{{.}}"],
        &["-t{{.}}"],
        &["--hostname", "x"],
        &["--help"],
        &["-h"],
        &["--rep", "o/r"],
        &["--Repo", "o/r"],
        &["---repo", "o/r"],
        &["--=x"],
        &["-é"],
        &["--", "x"],
        &["--"],
        &["-"],
        &["x"],
        &["a\0b"],
        &["--limit"],
        &["--limit", "x"],
        &["--limit=-1"],
        &["--draft=maybe"],
        &["--json", "number;x"],
        &["--json="],
    ] {
        read(&[&["pr", "list"][..], &repo, more].concat());
    }
    for a in [
        &["issue", "view", "1", "--web"][..],
        &["issue", "view", "1", "-cw"],
        &["pr", "checks", "1", "--watch"],
        &["run", "view", "1", "--web"],
    ] {
        read(&[a, &repo].concat());
    }
    for a in [
        &["pr", "merge", "1", "--squash", "--admin"][..],
        &["pr", "comment", "1", "--web"],
        &["issue", "comment", "1", "--editor"],
        &["issue", "comment", "1", "-e"],
        &["issue", "delete", "1", "--yes"],
        &["pr", "create", "--fill"],
        &["pr", "review", "1", "--approve"],
    ] {
        write(&[a, &repo].concat());
    }
    for a in [
        &["api", "user", "--paginate"][..],
        &["api", "user", "--include"],
        &["api", "user", "-i"],
        &["api", "user", "--verbose"],
        &["api", "user", "--cache", "1h"],
        &["api", "user", "-H", "Accept: x"],
        &["api", "user", "--header=Authorization: x"],
        &["api", "user", "--preview", "x"],
        &["api", "user", "--silent"],
        &["api", "user", "emails"],
    ] {
        read(a);
    }
    assert_eq!(
        read(&["pr", "list", "--repo", "o/r", "--web"]),
        "このプラグインは、gh の「pr list」をこの引数では使えません。オプション「--web」は使えません（使えるのは、\
         Gasho.Daemon の docs/wasm-plugins.md にあるものだけです）。"
    );
}

// The values are those gh reads: a flag's value is the next argument, whatever it looks like.
#[test]
fn flags_are_read_as_gh_reads_them() {
    for a in [
        &["pr", "list", "-R", "o/r", "-L", "5", "-s", "all"][..],
        &["pr", "list", "-Ro/r", "-L5", "-s=all"],
        &["pr", "list", "-R=o/r", "-dL5"],
        &["pr", "list", "--draft=false", "--repo=github.com/o/r"],
        &["pr", "list", "--repo", "o/r", "--search", "--web"],
        &["pr", "list", "--repo", "o/r", "-S--web"],
        &["pr", "view", "--repo", "o/r", "1", "-c"],
        &["run", "list", "-R", "o/r", "-w", "ci.yml"],
        &["api", "user", "-q", ".login"],
        &["api", "repos/o/r/environments", "--jq", ".environments[].name"],
        &["api", "/repos/o/r/compare/main...o:feat"],
    ] {
        assert_eq!(check(Kind::Read, &args(a)), Ok(Vec::new()), "{a:?}");
    }
    // The value of --search here is "--repo": o/r is an argument of its own, and there is no --repo.
    read(&["pr", "list", "--search", "--repo", "o/r"]);
    read(&["pr", "list", "--repo", "o/r", "--search"]);
    let a = args(&["pr", "edit", "1", "-Ro/r", "-F/d/a", "-t", "t"]);
    assert_eq!(check(Kind::Write, &a), Ok(vec![File { index: 4, start: 2 }]));
    let a = args(&["pr", "edit", "1", "-Ro/r", "-F=/d/a"]);
    assert_eq!(check(Kind::Write, &a), Ok(vec![File { index: 4, start: 3 }]));
    let a = args(&["pr", "edit", "1", "-Ro/r", "--body-file", "/d/a"]);
    assert_eq!(check(Kind::Write, &a), Ok(vec![File { index: 5, start: 0 }]));
    let a = args(&[
        "api",
        "-XPOST",
        "repos/o/r/labels",
        "-Fdescription=@/d/a",
        "-flabels[]=x",
        "-fa[b][]=y",
    ]);
    assert_eq!(check(Kind::Write, &a), Ok(vec![File { index: 3, start: 15 }]));
}

// 完了の条件 3: github.com alone.
#[test]
fn another_host_is_refused() {
    for repo in [
        "example.com/o/r",
        "https://github.com/o/r",
        "https://example.com/o/r",
        "git@example.com:o/r",
        "github.com/github.com/o/r",
        "GITHUB.example/o/r",
        "o",
        "o/",
        "/r",
        "o/..",
        "o/r/",
        "",
        "{owner}/{repo}",
    ] {
        assert!(read(&["pr", "list", "--repo", repo]).contains("github.com"), "{repo}");
        read(&["pr", "list", &format!("-R{repo}")]);
        read(&["pr", "list", "--repo", "o/r", &format!("--repo={repo}")]);
        write(&["issue", "transfer", "1", repo, "--repo", "o/r"]);
        write(&["pr", "ready", "1", "-R", repo]);
    }
    // Without --repo, gh asks git in the folder gasho-daemon runs in.
    assert!(read(&["pr", "list"]).contains("--repo"));
    for number in ["https://example.com/o/r/pull/1", "#1", "feat/x", "", "1 ", "-1"] {
        read(&["pr", "view", number, "--repo", "o/r"]);
        read(&["run", "view", number, "--repo", "o/r"]);
        write(&["pr", "close", number, "--repo", "o/r"]);
    }
    read(&["pr", "view", "--repo", "o/r"]);
    write(&["issue", "close", "1", "2", "--repo", "o/r"]);
    read(&["repo", "list", "example.com/o"]);
    read(&["repo", "list"]);
    for path in [
        "https://example.com/x",
        "https://api.github.com/user",
        "http://localhost/x",
        "//example.com/x",
        "",
        "/",
        "repos//r",
        "repos/o/r/../../../graphql",
        "repos/o/r/%2e%2E/x",
        "./user",
        "repos/{owner}/{repo}",
        "repos/:owner/:repo/pulls",
        "repos/o/r/branches/:branch",
        "repos/o/r issues",
        "repos/o/r#x",
        "repos\\o\\r",
        "repos/o/é",
    ] {
        read(&["api", path]);
        write(&["api", "--method", "POST", path]);
    }
    read(&["api", "--hostname", "example.com", "user"]);
    read(&["api", "--hostname=github.com", "user"]);
    write(&["api", "--method", "POST", "--hostname=example.com", "user/repos"]);
}

// What gh would read of the machine gasho-daemon runs on: files, stdin, the environment.
#[test]
fn files_stdin_and_the_environment_are_refused() {
    let query = "query=query($x: String) { viewer { login } }";
    for value in ["x=@/etc/passwd", "x=@-", "x=@", "x={owner}", "x=:branch"] {
        read(&["api", "graphql", "-f", query, "-F", value]);
    }
    read(&["api", "graphql", "-F", "query=@query.graphql"]);
    write(&["api", "graphql", "-F", "query=@query.graphql"]);
    write(&["api", "graphql", "-F", "query=query { viewer { login } }"]);
    write(&["api", "--method", "POST", "--input", "x", "repos/o/r/labels"]);
    write(&["api", "--method", "POST", "repos/o/r/labels", "-F", "x={branch}"]);
    for program in [
        "env",
        "env.HOME",
        "$ENV",
        "$ENV.PATH",
        ".[] | env",
        "\"\\(env)\"",
        "$ENV|keys",
        "import \"x\" as x; .",
        "include \"x\"; .",
    ] {
        assert!(read(&["api", "user", "--jq", program]).contains("--jq"), "{program}");
        read(&["api", "user", &format!("-q{program}")]);
        read(&[
            "pr",
            "list",
            "--repo",
            "o/r",
            "--json",
            "number",
            &format!("--jq={program}"),
        ]);
        write(&["api", "--method", "POST", "repos/o/r/labels", "--jq", program]);
    }
    for path in ["user", "repos/o/r"] {
        read(&["api", path, "--template", "{{.}}"]);
        write(&["api", "--method", "POST", path, "-t", "{{.}}"]);
    }
}

#[test]
fn a_write_of_the_api_names_its_method_and_plain_fields() {
    assert!(write(&["api", "repos/o/r/labels", "-f", "name=x"]).contains("--method"));
    for method in ["GET", "HEAD", "post", "", "POST x"] {
        write(&["api", "--method", method, "repos/o/r/labels"]);
    }
    for field in ["name", "=x", "a b=x", "a[=x", "a]=x", "[a]=x", "a[b]c=x", "a[[b]]=x"] {
        write(&["api", "--method", "POST", "repos/o/r/labels", "-f", field]);
    }
}

// 完了の条件 4: queries alone in github.read, whatever hides a mutation; no subscription at all.
#[test]
fn a_graphql_document_is_read_for_its_operations() {
    let ask = |query: &str| args(&["api", "graphql", "-f", &format!("query={query}")]);
    for query in [
        "{ viewer { login } }",
        "query { viewer { login } }",
        "query A($a: [Int!]! = [1, -2.5e3], $b: In = {k: \"}\"}) @d(x: {y: 1}) { a }",
        "# mutation { x }\nquery { a }",
        "query { a(b: \"mutation { x }\") }",
        "query { a(b: \"\\\"} mutation { x }\") }",
        "query { a(b: \"\"\"} \\\"\"\" mutation \"x\" { x }\"\"\") }",
        "query mutation { mutation }",
        "query { ...f } fragment f on Mutation @d { mutation { x } }",
        "query A { a }, query B { b }",
        "query {\r\n\ta # é }\r\n}",
    ] {
        assert_eq!(check(Kind::Read, &ask(query)), Ok(Vec::new()), "{query}");
        assert_eq!(check(Kind::Write, &ask(query)), Ok(Vec::new()), "{query}");
    }
    for query in [
        "mutation { x }",
        "mutation M($a: ID!) { x(a: $a) }",
        "  ,\n mutation{x}",
        "# query\nmutation { x }",
        "query A { a } mutation B { x }",
        "{ a } mutation { x }",
        "query A { a(b: \"\\\\\") } mutation B { x } # \")",
        "fragment f on T { a } mutation { x }",
    ] {
        let why = check(Kind::Read, &ask(query)).unwrap_err();
        assert!(why.contains("github.write"), "{query}: {why}");
        assert_eq!(check(Kind::Write, &ask(query)), Ok(Vec::new()), "{query}");
    }
    for query in [
        "subscription { x }",
        "query A { a } subscription B { x }",
        "",
        " ",
        "# query { a }",
        "query",
        "query A",
        "query A B { a }",
        "query { a",
        "query { a } }",
        "query { a ) }",
        "query ($a: Int { a } mutation { x }",
        "query { a(b: \"x) }",
        "query { a(b: \"x\n\") }",
        "query { a(b: \"x\\\n\") }",
        "query { a(b: \"\"\"x) }",
        // Where these strings end is not said the same everywhere.
        "query A { a(b: \"\"\"\\\\\"\"\") } mutation B { x } # \"\"\") }",
        "query A { a(b: \"\"\"x\"\"\"\") } mutation B { x } # \") }",
        "query { a } # x\rmutation { x }",
        "\rquery { a }",
        "\u{feff}query { a }",
        "query { a } x",
        "query { a } \"x\"",
        "QUERY { a }",
        "fragment f on T { a }",
        "fragment on on T { a }",
        "query @ { a }",
        "query { a } extend type T { a: Int }",
        "query { a .. b }",
        "query { a % b }",
        "@file",
    ] {
        assert!(check(Kind::Read, &ask(query)).is_err(), "{query:?}");
        assert!(check(Kind::Write, &ask(query)).is_err(), "{query:?}");
    }
    use Operation::{Mutation, Query, Subscription};
    assert_eq!(
        operations("query A { a } mutation B { b } subscription C { c } { d }"),
        Ok(vec![Query, Mutation, Subscription, Query])
    );
}

// The document is the one gh sends: one query, as it is written.
#[test]
fn a_graphql_request_has_one_query_and_plain_variables() {
    let query = "query=query($a: String) { viewer { login } }";
    let ok = args(&[
        "api",
        "graphql",
        "-f",
        query,
        "-f",
        "a=@x {owner}",
        "-F",
        "n=1",
        "-f",
        "operationName=A",
    ]);
    assert_eq!(check(Kind::Read, &ok), Ok(Vec::new()));
    for more in [
        &["-f", "a=1"][..],
        &[],
        &["-f", query, "-f", "query=mutation { x }"],
        &["-f", query, "-f", "query[]=mutation { x }"],
        &["-f", query, "-f", "query[a]=x"],
        &["-f", query, "-f", "a=1", "-F", "a=2"],
        &["-f", query, "-f", "a"],
        &["-f", query, "--method", "GET"],
        &["-f", query, "--method", "POST"],
        &["-f", query, "graphql"],
        &["-f", " query=query { a }"],
    ] {
        read(&[&["api", "graphql"][..], more].concat());
        write(&[&["api", "graphql"][..], more].concat());
    }
}
