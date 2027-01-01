<!--
SPDX-FileCopyrightText: 2027 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# ハードウェアモニタ（gasho-daemon の側）

このマシンの CPU・メモリ・GPU・ディスク・ネットワークの値を、だれかが見ているあいだだけ読み、2 秒ごとに送ります（[4rtofl/Gasho.Epic#2234](https://github.com/4rtofl/Gasho.Epic/issues/2234)）。メッセージの形は、`protocol/schema/protocol.ts` の `MonitorSample` にあります。ここには、gasho-daemon の中の作りと、決めたことを書きます。

## 始めと終わり

- capabilities に `canMonitor: true` を言う。gasho-hub は、見ている画面があるときに `monitor.set` の `on: true` を、無くなったら `on: false` を送る
- 始めると、比べるもとになる値を 1 回読み、0.3 秒後に最初の値を、そのあと 2 秒ごとに `monitor` を送る。同じ `on: true` が重なっても、読むのは 1 つだけ
- 止めると、そのあとは何も読まない。読んでいる途中だった値は送らない
- gasho-hub との接続が切れたとき（気づくのは次の 2 秒の区切り）と、つながり直したときも止まる。つながり直したあとは、gasho-hub がもう一度 `on: true` を送るまで始めない
- 値は残さない。推移を見せるのは画面の側

始めるまでは、スレッドも、`nvidia-smi` も、下の値の読み取りもありません。フッターの使用メモリ（15 秒ごとの `memory`。`machine.rs`）は別のもので、モニタとは関わりなく今までどおり送ります。

## 作り

- `daemon/src/daemon/monitor.rs`：`monitor.set` を受け、2 秒ごとに読んで送る
- `daemon/src/monitor.rs`：読むスレッドと、CPU・メモリ・ディスクの読み書き・ネットワーク。CPU・メモリ・ネットワークは sysinfo で読む
- `monitor/gpu.rs`：GPU。`monitor/smi.rs`：`nvidia-smi` のプロセス
- `monitor/disks.rs`：ディスクの使用量と、物理ディスクの読み書き（Linux）
- `monitor/macos.rs`：macOS の GPU・ディスクの使用量・物理ディスクの読み書き
- `mock_agents/monitor.rs`：モックの値（[mock-agents.md](mock-agents.md)）

### 読み取りが固まっても待たない

答えないディスクの `statvfs` や、固まったドライバーのファイルは、いつまでも返らないことがあります。そのため、負荷（CPU・メモリ・ディスクの読み書き・ネットワーク）、GPU、ディスクの使用量を、それぞれ専用のスレッドで読みます。

- 本体は 1.5 秒まで待ち、返らなければ、その項目だけを省いて送る
- 返るまで、同じものをもう一度は頼まない。固まっても、ふさがるのはそのスレッド 1 本だけ
- これらのスレッドからは、プロセスを起こさない（`main.rs` の `runtime()`）

### 読めないとき

読めない項目は省きます。GPU が 1 つも無いときは空の一覧、調べられないときは項目ごと省きます。全体は JSON で 8KB までに収め、超えるときは、インターフェースごとの値、コアごとの値、GPU の名前、ディスクの順に省きます（gasho-hub は 16KB を超えるものを捨てる）。

## GPU

送るのは、その回に読めた値だけです。前の値を使い回しません。

| GPU | 読むもの | 使用率を読めないときの `unreadable` |
|---|---|---|
| NVIDIA（Linux） | `nvidia-smi` の使用率とメモリ | `nvidia-smi` が無い・失敗した：`driver`。その GPU が答えない（`[N/A]`）：`unsupported` |
| AMD（Linux） | `/sys/class/drm/card*/device/` の `gpu_busy_percent`・`mem_info_vram_used`・`mem_info_vram_total` | ファイルが無い：`unsupported`。読む権限が無い：`permission` |
| Intel（Linux） | 今と最大の動作クロック。i915 は `card*/gt_act_freq_mhz`・`gt_max_freq_mhz`、xe は `card*/device/tile0/gt0/freq0/` の `act_freq`・`max_freq` | 使用率は管理者しか読めないので、いつも `permission`。クロックも読めなければ `unsupported` |
| Apple シリコン | IOKit の使用率（sysinfo） | `unsupported` |

- Linux の一覧は、`/sys/class/drm` のカードと、`nvidia-smi` が答えた GPU を合わせたもの。PCI のアドレスを同じ書き方（`0000:01:00.0`）にそろえて突き合わせる。WSL のようにカードの無いところでも、`nvidia-smi` が答えれば出る
- PCI につながっていない GPU（小さな ARM のコンピューターなど）は、読めるものが無いので出さない。それしか無いときは、GPU の項目を省く
- 名前は、`/usr/share/hwdata/pci.ids` か `/usr/share/misc/pci.ids` から引く。無ければ省く

### nvidia-smi

- gasho-daemon は静的にリンクしていて、NVIDIA のライブラリを開けない。そのため、見ているあいだだけ `nvidia-smi --loop=2` を動かし、その出力を読む。PATH に無ければ、WSL の `/usr/lib/wsl/lib/nvidia-smi` も探す
- 持つのは 1 つのタスクだけ。止めるときは、終わらせて回収するまで見届ける。前のものを回収するまで、次を起こさない。gasho-daemon が終わるときも残さない
- 自分で終わったら、見ているあいだは 30 秒ごとに起こし直す
- 2 秒の区切りが本体とそろわないので、新しい答えを 0.5 秒まで待つ。その回に届かなければ、GPU の名前だけを送る

## ディスク

- 使用量は 10 秒ごとに読み、あいだの回には最後に読んだものを送る。大きい順に 8 つまで
- Linux では、`/proc/self/mountinfo` の種類を見て出すものを先に選び、選んだものだけ容量を読む。出すのは、このマシンの `/dev/` のデバイスにあるもの、ZFS、コンテナの `/`（overlay）。メモリの上のもの（tmpfs など）、ネットワーク越しのもの（NFS・CIFS・sshfs・WSL の `/mnt/c`）、読み取り専用のイメージ（snap の squashfs など）は出さない
- 同じデバイスが 2 か所にあるとき（btrfs の subvolume、bind）は、短いほうの場所だけを出す。ZFS は、プールごとに 1 つ
- macOS では、Finder に出るこの Mac のディスクを、APFS のコンテナごとに 1 つ出す。値はカーネルが最後に知ったもので、ディスクには尋ねない
- 読み書きの速さは、物理ディスクの合計。LVM や RAID は、その下のディスクと二重になるので数えない

## ネットワーク

- 合計と、インターフェースごと（8 つまで）の、受信と送信の速さ
- Linux は、`/sys/class/net/<名前>/device` があるものだけ。トンネル（tailscale0 など）やブリッジを通るものは、物理のインターフェースも通るので、足すと二重になる。1 つも無いとき（コンテナの中）は、`lo` のほかの全部
- macOS は `en0`・`en1` など

## コンテナの中

CPU・メモリは `/proc` の値のままなので、ホストの値になります。
