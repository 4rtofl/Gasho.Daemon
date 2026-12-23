# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# TEMPORARY (4rtofl/Gasho.Daemon#435): runs one test over and over, its arms in turn under the same load, and says of
# each how many runs did not end, with the processes and their files of the first ones.
# usage: tmp-435.py <test binary> <seconds> <arm>...   (an arm: a name=ENV,ENV)
import os, signal, subprocess, sys, threading, time

TEST = ("mock_agents::claude::tests::claudes_question_through_two_hooks_at_once_is_one_card_of_gasho_"
        "and_one_answer_goes_on")
binary, seconds = sys.argv[1], float(sys.argv[2])
arms = [(a.split("=")[0], [e for e in a.partition("=")[2].split(",") if e]) for a in sys.argv[3:]]
WORKERS, HUNG, SHOWN = 9, 10, 4
lock = threading.Lock()
count = {n: {"ok": 0, "failed": 0, "hung": 0} for n, _ in arms}
times = []


def shown(pid):
    rows = [l.split(None, 2) for l in subprocess.run(["ps", "-axo", "pid=,ppid=,command="], capture_output=True,
                                                     text=True).stdout.splitlines()]
    tree, grew = {str(pid)}, True
    while grew:
        more = {r[0] for r in rows if r[1] in tree} - tree
        tree |= more
        grew = bool(more)
    out = "\n".join(" ".join(r)[:260] for r in rows if r[0] in tree)
    files = subprocess.run(["lsof", "-nP", "-a", "-d", "0-60", "-p", ",".join(tree)], capture_output=True, text=True)
    return out + "\n" + "\n".join(l for l in files.stdout.splitlines() if "PIPE" in l or "COMMAND" in l)


def worker(i, end):
    n = i
    while time.time() < end:
        name, env = arms[n % len(arms)]
        n += 1
        start = time.time()
        p = subprocess.Popen([binary, "--exact", TEST], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                             env={**os.environ, **{e: "1" for e in env}}, start_new_session=True)
        try:
            out, _ = p.communicate(timeout=HUNG)
            ok = p.returncode == 0 and "1 passed" in out
            with lock:
                times.append(time.time() - start)
                count[name]["ok" if ok else "failed"] += 1
                if not ok and count[name]["failed"] <= SHOWN:
                    print(f"--- {name}: failed\n{out[-1500:]}", flush=True)
        except subprocess.TimeoutExpired:
            with lock:
                count[name]["hung"] += 1
                show = count[name]["hung"] <= SHOWN
            said = shown(p.pid) if show else ""
            os.killpg(p.pid, signal.SIGKILL)
            p.communicate()
            if show:
                with lock:
                    print(f"--- {name}: did not end in {HUNG} s (pid {p.pid})\n{said}", flush=True)


end = time.time() + seconds
threads = [threading.Thread(target=worker, args=(i, end)) for i in range(WORKERS)]
[t.start() for t in threads]
[t.join() for t in threads]
times.sort()
print("=== result")
for n, c in count.items():
    print(n, c)
if times:
    print(f"seconds of a run: median {times[len(times) // 2]:.2f}, longest {times[-1]:.2f}")
sys.exit(any(c["failed"] or c["hung"] for c in count.values()))
