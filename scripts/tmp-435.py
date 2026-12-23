# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

# TEMPORARY (4rtofl/Gasho.Daemon#435): runs one test over and over in a few processes, its arms in turn, and says of
# each how many did not end, with the processes and the pipes of the first ones.
# usage: tmp-435.py <test binary> <seconds>
import os, re, queue, signal, subprocess, sys, threading, time

T = "mock_agents::claude::tests::"
binary, seconds = sys.argv[1], float(sys.argv[2])
# Longer than the 10 s the test itself waits for the hooks to start, so that a slow machine is not taken for a hang.
WORKERS, STUCK, SHOWN = 4, 20, 6
lock = threading.Lock()
count = {n: {"ok": 0, "failed": 0, "stuck": 0} for n in ("before", "rename", "lock")}
times, shown_n = [], 0


def run(name):
    return [binary, "--ignored", "--nocapture", "--exact", T + name]


def shown(pid):
    ps = subprocess.run(["ps", "-axo", "pid=,ppid=,command="], capture_output=True, text=True).stdout
    rows = [l.split(None, 2) for l in ps.splitlines()]
    tree, grew = {str(pid)}, True
    while grew:
        more = {r[0] for r in rows if r[1] in tree} - tree
        tree |= more
        grew = bool(more)
    out = "\n".join(" ".join(r)[:300] for r in rows if r[0] in tree)
    dirs = set(re.findall(r"'(/[^']*)/(?:in|out)-\d\.json'", out))
    for d in dirs:
        out += "\n" + subprocess.run(["ls", "-l", d], capture_output=True, text=True).stdout
    try:
        files = subprocess.run(["lsof", "-nP", "-p", ",".join(tree)], capture_output=True, text=True, timeout=60).stdout
        out += "\n".join(l for l in files.splitlines() if re.search("PIPE|FIFO|COMMAND", l))
    except (OSError, subprocess.TimeoutExpired) as e:
        out += f"lsof: {e}"
    return out


def worker(end):
    global shown_n
    while time.time() < end:
        p = subprocess.Popen(run("tmp_435_over_and_over"), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                             start_new_session=True)
        q = queue.Queue()

        def read(p=p, q=q):
            for l in p.stdout:
                q.put(l)
            q.put(None)

        threading.Thread(target=read, daemon=True).start()
        arm, began, tail = None, time.time(), []
        while True:
            try:
                l = q.get(timeout=1)
            except queue.Empty:
                l = ""
            if l is None:
                with lock:
                    count[arm or "before"]["failed"] += 1
                    print(f"--- {arm}: failed after {time.time() - began:.1f} s\n" + "".join(tail[-12:]), flush=True)
                break
            tail = (tail + [l])[-40:] if l.strip() else tail
            m = re.match(r"435 (start|ended) (\w+) ?(\d*)", l)
            if m and m[1] == "start":
                arm, began = m[2], time.time()
                if began > end:
                    break
            elif m:
                with lock:
                    count[arm]["ok"] += 1
                    times.append(int(m[3]))
            elif arm and time.time() - began > STUCK:
                with lock:
                    count[arm]["stuck"] += 1
                    shown_n += 1
                    if shown_n <= SHOWN:
                        print(f"--- {arm}: did not end in {STUCK} s (pid {p.pid})\n{shown(p.pid)}", flush=True)
                break
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        p.wait()


print("=== the file descriptors of two hooks started at once", flush=True)
out = subprocess.run(run("tmp_435_leaks"), capture_output=True, text=True, timeout=120)
print("\n".join(l for l in out.stdout.splitlines() if "435 fds" in l) or out.stdout + out.stderr, flush=True)
end = time.time() + seconds
threads = [threading.Thread(target=worker, args=(end,)) for _ in range(WORKERS)]
[t.start() for t in threads]
[t.join() for t in threads]
times.sort()
print("=== result")
for n, c in count.items():
    print(n, c)
if times:
    print(f"ms of a run: median {times[len(times) // 2]}, 99% {times[len(times) * 99 // 100]}, longest {times[-1]}")
