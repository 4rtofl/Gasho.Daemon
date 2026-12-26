# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# TEMPORARY (4rtofl/Gasho.Daemon#540): marks for finding which wait times out and why. Changes the working tree only.
# instrument.py marks: says where a wait timed out, and what the stand-in for agy received and answered.
# instrument.py order: makes the order of events happen every time (see below).
import pathlib
import sys

RPC = pathlib.Path("daemon/src/acp_rpc/tests.rs")
AGY = pathlib.Path("daemon/src/antigravity.rs")
TESTS = pathlib.Path("daemon/src/antigravity/tests.rs")


def replace(path, old, new, optional=False):
    text = path.read_text()
    n = text.count(old)
    if n != 1 and not (optional and n == 0):
        sys.exit(f"{path}: {n} of {old!r}")
    path.write_text(text.replace(old, new))


def marks():
    replace(
        RPC,
        "pub(crate) async fn until(mut f: impl FnMut() -> bool) {",
        "#[track_caller]\n"
        "pub(crate) fn until(f: impl FnMut() -> bool) -> impl std::future::Future<Output = ()> {\n"
        "    until_at(f, std::panic::Location::caller())\n"
        "}\n\n"
        "async fn until_at(mut f: impl FnMut() -> bool, at: &'static std::panic::Location<'static>) {",
    )
    replace(RPC, 'panic!("timed out");', 'panic!("timed out at {at}");')
    replace(
        TESTS,
        "    async fn idle(&self, id: &str) {\n        until(|| self.info(id).status == SessionStatus::Idle).await;\n    }",
        "    #[track_caller]\n"
        "    fn idle<'a>(&'a self, id: &'a str) -> impl std::future::Future<Output = ()> + 'a {\n"
        "        until(move || self.info(id).status == SessionStatus::Idle)\n    }",
    )
    replace(
        RPC,
        "    fn result(&self, id: &Value, result: Value) {\n",
        "    fn result(&self, id: &Value, result: Value) {\n"
        "        if result.get(\"stopReason\").is_some() {\n"
        "            eprintln!(\"repro: answered the prompt {id}\");\n"
        "        }\n",
    )
    replace(
        RPC,
        "            let active = conn.active.lock().unwrap().clone();\n",
        "            let active = conn.active.lock().unwrap().clone();\n"
        "            eprintln!(\"repro: the prompt {id} came: {text} (the turn under way: {active:?})\");\n"
        "            if active.is_some() {\n"
        "                eprintln!(\"repro: JOINED\");\n"
        "            }\n",
    )
    # What the test had seen when it went on after the session woke.
    replace(
        TESTS,
        "    until(|| s.info(&id).hibernation.is_none()).await;\n    assert_eq!(set(&s)[before..], [pair(\"model\", \"gemini-pro-orchestrator\")]);",
        "    until(|| s.info(&id).hibernation.is_none()).await;\n"
        "    if !s.texts(&id).iter().any(|(_, t)| t.starts_with(\"応答：起きて\")) {\n"
        "        eprintln!(\"repro: WENT ON BEFORE THE ANSWER\");\n"
        "    }\n"
        "    assert_eq!(set(&s)[before..], [pair(\"model\", \"gemini-pro-orchestrator\")]);",
        optional=True,
    )


def order():
    # The session is seen awake while its start still saves (a slow disk there): the test goes on to its next input,
    # which waits with the one that woke the session.
    replace(
        AGY,
        "        log!(\"{}'s session {id} runs again\", self.o.flavor.name);\n        self.save().await;",
        "        log!(\"{}'s session {id} runs again\", self.o.flavor.name);\n"
        "        tokio::time::sleep(std::time::Duration::from_millis(50)).await;\n        self.save().await;",
    )
    # The save between the two inputs ends before the task that saves waits for it (a quick disk there).
    replace(AGY, "tokio::fs::write(&tmp, text).await?;", "std::fs::write(&tmp, text)?;")
    replace(
        AGY,
        "tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;",
        "std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;",
    )
    replace(AGY, "tokio::fs::rename(&tmp, file).await\n", "std::fs::rename(&tmp, file)\n")


{"marks": marks, "order": order}[sys.argv[1]]()
