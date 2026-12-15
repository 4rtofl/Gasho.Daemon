TS 版（4rtofl/Gasho.Legacy 8720bef、gasho-daemon 0.41.0）の `service install` が書く常駐の設定ファイルを、その `systemdUnit`・`launchdPlist` で作ったもの。`setup/tests.rs` で、Rust 版の `setup.rs` が同じコマンドからバイト単位で同じものを書くこと（`gasho-daemon install` の書くファイルは、コマンドのほかは TS 版と同じ）と、TS 版の形（`ServiceForm::TsScript`）として読めることを確かめる。

入力：`GASHO_DAEMON_HOME=/home/u/.local/share/gasho/daemon`、node は `/opt/node 24/bin/node`、`managedArgv`（`native/linux-x64/gasho-daemon`）、PATH は `servicePath(node, "/usr/bin:/home/u/.npm/_npx/x/node_modules/.bin:/opt/node 24/bin:/home/u/100%/bin")`、ホームは `/home/u`。
