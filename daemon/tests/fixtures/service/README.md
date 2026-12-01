`service install` の書く常駐の設定ファイルを、TS 版（4rtofl/Gasho 8720bef、gasho-daemon 0.41.0）の `systemdUnit`・`launchdPlist` で作ったもの。Rust 版の `setup.rs` が同じ入力からバイト単位で同じものを書くかを、`setup/tests.rs` で確かめる。

入力：`GASHO_DAEMON_HOME=/home/u/.local/share/gasho/daemon`、node は `/opt/node 24/bin/node`、`managedArgv`（`native/linux-x64/gasho-daemon`）、PATH は `servicePath(node, "/usr/bin:/home/u/.npm/_npx/x/node_modules/.bin:/opt/node 24/bin:/home/u/100%/bin")`、ホームは `/home/u`。
