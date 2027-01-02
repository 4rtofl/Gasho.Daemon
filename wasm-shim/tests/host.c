/*
 * SPDX-FileCopyrightText: 2026 4rtofl
 *
 * SPDX-License-Identifier: MPL-2.0
 */

/* A host of the shim, for its tests only: runs the components of the Rust version's tests (the probes, and the texts of
 * wasm-host/tests) and checks what those tests check of wasmtime. tests/run.sh builds and runs it. */
#include <assert.h>
#include <poll.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "gasho_wasm.h"

static gsw_host *host;
static char dir[256];
static int checks;

#define CHECK(cond, ...)                                              \
    do {                                                              \
        checks++;                                                     \
        if (!(cond)) {                                                \
            fprintf(stderr, "FAIL %s:%d: %s\n  ", __FILE__, __LINE__, #cond); \
            fprintf(stderr, __VA_ARGS__);                             \
            fprintf(stderr, "\n");                                    \
            exit(1);                                                  \
        }                                                             \
    } while (0)

/* ---- just enough JSON: the value of a key of an object, an element of an array, as text ---- */

static const char *skip_string(const char *p) {
    for (p++; *p != '"'; p++)
        if (*p == '\\')
            p++;
    return p + 1;
}

static const char *skip(const char *p) {
    int depth = 0;
    do {
        if (*p == '"') {
            p = skip_string(p);
            continue;
        }
        if (*p == '{' || *p == '[')
            depth++;
        else if (*p == '}' || *p == ']')
            depth--;
        else if (depth == 0 && (*p == ',' || *p == '\0'))
            return p;
        p++;
    } while (depth > 0 || (*p && *p != ',' && *p != '}' && *p != ']'));
    return p;
}

static char *copy(const char *from, const char *to) {
    char *s = malloc(to - from + 1);
    memcpy(s, from, to - from);
    s[to - from] = 0;
    return s;
}

/* The text of the value of `key` in the object `json`; NULL when not there. Leaks: it is a test. */
static char *get(const char *json, const char *key) {
    if (!json || json[0] != '{')
        return NULL;
    const char *p = json + 1;
    size_t n = strlen(key);
    while (*p == '"') {
        const char *end = skip_string(p);
        const char *value = end + 1;
        const char *after = skip(value);
        if ((size_t)(end - p - 2) == n && !strncmp(p + 1, key, n))
            return copy(value, after);
        p = *after == ',' ? after + 1 : after;
    }
    return NULL;
}

static char *at(const char *json, int i) {
    if (!json || json[0] != '[' || json[1] == ']')
        return NULL;
    const char *p = json + 1;
    for (;; i--) {
        const char *after = skip(p);
        if (i == 0)
            return copy(p, after);
        if (*after != ',')
            return NULL;
        p = after + 1;
    }
}

/* A JSON string's text (of the escapes, those a JSON text in a string has). */
static char *unquote(const char *s) {
    if (!s || *s != '"')
        return NULL;
    char *out = malloc(strlen(s) + 1), *o = out;
    for (s++; *s && !(*s == '"' && !s[1]); s++) {
        if (*s == '\\') {
            s++;
            *o++ = *s == 'n' ? '\n' : *s == 't' ? '\t' : *s;
        } else
            *o++ = *s;
    }
    *o = 0;
    return out;
}

static unsigned long long num(const char *json, const char *key) {
    char *v = get(json, key);
    return v ? strtoull(v, NULL, 10) : 0;
}

static int is(const char *json, const char *key, const char *want) {
    char *v = get(json, key);
    return v && !strcmp(v, want);
}

static int has(const char *s, const char *sub) { return s && strstr(s, sub); }

static char *fmt(const char *f, ...) {
    va_list a;
    va_start(a, f);
    int n = vsnprintf(NULL, 0, f, a);
    va_end(a);
    char *s = malloc(n + 1);
    va_start(a, f);
    vsnprintf(s, n + 1, f, a);
    va_end(a);
    return s;
}

static char *quote(const char *s) {
    char *out = malloc(strlen(s) * 2 + 3), *o = out;
    *o++ = '"';
    for (; *s; s++) {
        if (*s == '"' || *s == '\\')
            *o++ = '\\';
        if (*s == '\n') {
            *o++ = '\\';
            *o++ = 'n';
        } else
            *o++ = *s;
    }
    *o++ = '"';
    *o = 0;
    return out;
}

/* ---- the events ---- */

#define KEPT 4096
static char *kept[KEPT];
static int nkept;
/* Everything seen since `forget`: requests answered, logs. */
static char seen[1 << 20];
static int hold_requests; /* requests are kept, not answered */

static void forget(void) { seen[0] = 0; }

static void note(const char *e) {
    if (strlen(seen) + strlen(e) + 2 < sizeof seen) {
        strcat(seen, e);
        strcat(seen, "\n");
    }
}

static void reply(unsigned long long inst, unsigned long long req, const char *json) {
    CHECK(gsw_reply(host, inst, req, (const uint8_t *)json, strlen(json)) == 0, "reply: %s", gsw_last_error());
}

/* The child's streams (the probe's "spawn"): what comes to its stdin goes back on its stdout. */
static unsigned long long out_stream, in_future;
static char in_data[4096];
static size_t in_len;

static size_t unbase64(const char *s, char *out) {
    static const char *t = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    unsigned n = 0, bits = 0;
    size_t len = 0;
    for (; *s && *s != '='; s++) {
        n = n << 6 | (unsigned)(strchr(t, *s) - t);
        bits += 6;
        if (bits >= 8) {
            bits -= 8;
            out[len++] = (char)(n >> bits);
        }
    }
    return len;
}

static const char *SESSION =
    "{\"$obj\":{\"id\":\"s1\",\"machine\":\"m1\",\"agent\":\"claude\",\"cwd\":\"/w/a\",\"name\":null,\"managed\":true,"
    "\"profile\":null,\"status\":\"idle\",\"github\":{\"owner\":\"o\",\"name\":\"r\"},\"branch\":\"main\",\"repos\":[],"
    "\"title\":\"t\",\"started-at\":1,\"last-activity-at\":2,\"pending-inputs\":0,\"background\":0,\"awaiting\":null,"
    "\"previous-ids\":[],\"model\":null}}";
static const char *WORKTREE =
    "{\"$obj\":{\"machine\":\"m1\",\"path\":\"/w/a\",\"branch\":\"main\",\"repo\":null,\"github\":null,\"sessions\":[\"s1\"]}}";

static void answer(const char *e) {
    unsigned long long inst = num(e, "inst"), req = num(e, "req");
    char *iface = unquote(get(e, "iface")), *func = unquote(get(e, "func"));
    char *args = get(e, "args");
    const char *i = strchr(iface, '/') ? strchr(iface, '/') + 1 : iface;
#define IS(x, y) (!strcmp(i, x) && !strcmp(func, y))
    if (IS("host", "id") || IS("hub-host", "id"))
        reply(inst, req, "\"probe\"");
    else if (IS("host", "version") || IS("hub-host", "version"))
        reply(inst, req, "\"1.0.0\"");
    else if (IS("host", "api") || IS("hub-host", "api"))
        reply(inst, req, "\"2.3\"");
    else if (IS("host", "machine"))
        reply(inst, req, "{\"id\":\"m1\",\"name\":\"one\"}");
    else if (IS("host", "settings") || IS("hub-host", "settings"))
        reply(inst, req, "\"{}\"");
    else if (IS("host", "folders"))
        reply(inst, req, "[\"/w\"]");
    else if (IS("host", "data-dir") || IS("hub-host", "data-dir"))
        reply(inst, req, quote(dir));
    else if (IS("host", "log") || IS("hub-host", "log") || IS("hub-host", "log"))
        reply(inst, req, "");
    else if (IS("github", "read") || IS("github", "write"))
        reply(inst, req, fmt("{\"ok\":{\"stdout\":%s,\"stderr\":\"\"}}", quote(at(args, 0))));
    else if (IS("github", "write-noted"))
        reply(inst, req, "{\"ok\":{\"stdout\":\"noted\",\"stderr\":\"\"}}");
    else if (IS("shared", "get"))
        reply(inst, req, "{\"ok\":\"5\"}");
    else if (IS("shared", "set") || IS("hub-host", "set-setting"))
        reply(inst, req, "{\"ok\":null}");
    else if (!strcmp(i, "ui-host"))
        reply(inst, req, strcmp(func, "screen-of") ? "" : "{\"rep\":3}");
    else if (IS("process", "spawn"))
        reply(inst, req, "{\"ok\":{\"rep\":7,\"$obj\":{}}}");
    else if (IS("process", "[method]child.write-stdin")) {
        in_len = 0;
        in_future = gsw_future_new(host, inst);
        reply(inst, req, fmt("{\"$future\":%llu}", in_future));
    } else if (IS("process", "[method]child.read-stdout") || IS("process", "[method]child.read-stderr")) {
        unsigned long long s = gsw_stream_new(host, inst);
        if (strstr(func, "stdout"))
            out_stream = s;
        reply(inst, req, fmt("{\"$stream\":%llu}", s));
    } else if (IS("process", "[method]child.wait"))
        reply(inst, req, "{\"code\":0,\"signal\":null}");
    else if (IS("ui-types", "[constructor]notice-options"))
        reply(inst, req, "{\"rep\":9}");
    else if (!strncmp(func, "[method]notice-options.", 23))
        reply(inst, req, "");
    else if (IS("ui-types", "[method]screen.end-terminal") || IS("ui-types", "[method]screen.send-input"))
        reply(inst, req, "{\"ok\":null}");
    else if (!strncmp(func, "[method]screen.", 15))
        reply(inst, req, "");
    else if (IS("ui-types", "[method]app-info.kept"))
        reply(inst, req, "\"new\"");
    else if (IS("daemons", "all"))
        reply(inst, req,
              "[{\"rep\":1,\"$obj\":{\"machine\":{\"id\":\"m1\",\"name\":\"one\"},\"online\":true,\"plugin-version\":\"1.0.0\","
              "\"agents\":[{\"$obj\":{\"id\":\"claude\",\"status\":\"ready\",\"can-launch\":true,\"operations\":[\"launch\"],"
              "\"models\":[{\"$obj\":{\"id\":\"m\",\"name\":\"M\",\"efforts\":[\"low\"],\"default-effort\":null}}]}}],"
              "\"profiles\":[\"p\"]}}]");
    else if (IS("daemons", "sessions"))
        reply(inst, req, fmt("[%s]", SESSION));
    else if (IS("daemons", "worktrees"))
        reply(inst, req, fmt("[%s]", WORKTREE));
    else if (IS("daemons", "[constructor]call-options"))
        reply(inst, req, "{\"rep\":11}");
    else if (!strncmp(func, "[method]call-options.", 21))
        reply(inst, req, "");
    else if (IS("daemons", "call") || IS("daemons", "call-with"))
        reply(inst, req, "{\"ok\":\"{\\\"from\\\":\\\"daemon\\\"}\"}");
    else {
        fprintf(stderr, "no answer for %s %s\n", iface, func);
        CHECK(gsw_reply_trap(host, inst, req, "the test host has no answer") == 0, "%s", gsw_last_error());
    }
#undef IS
}

/* Waits for the next event: answers requests and streams, and returns the event. */
static char *next(int timeout_ms) {
    for (;;) {
        uint8_t *data;
        size_t len;
        int r = gsw_next_event(host, &data, &len);
        CHECK(r >= 0, "%s", gsw_last_error());
        if (r == 0) {
            struct pollfd p = {.fd = gsw_event_fd(host), .events = POLLIN};
            if (poll(&p, 1, timeout_ms) == 0)
                return NULL;
            continue;
        }
        char *e = copy((char *)data, (char *)data + len);
        gsw_free(data, len);
        if (getenv("GSW_TRACE"))
            fprintf(stderr, "%.300s\n", e);
        note(e);
        char *ev = unquote(get(e, "ev"));
        unsigned long long inst = num(e, "inst"), stream = num(e, "stream");
        if (!strcmp(ev, "request") && !hold_requests) {
            answer(e);
        } else if (!strcmp(ev, "stream-data")) {
            char *d = unquote(get(e, "data"));
            in_len += unbase64(d, in_data + in_len);
            CHECK(gsw_stream_ack(host, inst, stream) == 0, "%s", gsw_last_error());
        } else if (!strcmp(ev, "stream-end") && out_stream) {
            CHECK(gsw_future_resolve(host, inst, in_future, (const uint8_t *)"{\"ok\":null}", 11) == 0, "%s",
                  gsw_last_error());
            CHECK(gsw_stream_write(host, inst, out_stream, (const uint8_t *)in_data, in_len) == 0, "%s",
                  gsw_last_error());
            CHECK(gsw_stream_close(host, inst, out_stream) == 0, "%s", gsw_last_error());
        }
        return e;
    }
}

/* The next event of kind `ev` (and, when not 0, of call `call`); NULL after timeout_ms without any. */
static char *wait_for(const char *ev, unsigned long long call) {
    for (int i = 0; i < nkept; i++) {
        char *e = kept[i];
        if (is(e, "ev", fmt("\"%s\"", ev)) && (!call || num(e, "call") == call)) {
            memmove(&kept[i], &kept[i + 1], (--nkept - i) * sizeof *kept);
            return e;
        }
    }
    for (;;) {
        char *e = next(30000);
        CHECK(e, "no %s (call %llu) within 30 s; seen:\n%s", ev, call, seen);
        if (is(e, "ev", fmt("\"%s\"", ev)) && (!call || num(e, "call") == call))
            return e;
        if (is(e, "ev", "\"done\"") || is(e, "ev", "\"ended\"") || is(e, "ev", "\"compiled\"")
            || (hold_requests && is(e, "ev", "\"request\""))) {
            assert(nkept < KEPT);
            kept[nkept++] = e;
        }
    }
}

/* ---- components and instances ---- */

static unsigned long long compile(const void *bytes, size_t len) {
    static unsigned long long tag;
    tag++;
    CHECK(gsw_compile(host, tag, bytes, len) == 0, "%s", gsw_last_error());
    char *e = wait_for("compiled", 0);
    CHECK(num(e, "component"), "%s", e);
    return num(e, "component");
}

static unsigned long long component(const char *path) {
    FILE *f = fopen(path, "rb");
    CHECK(f, "%s", path);
    static char buf[64 << 20];
    size_t n = fread(buf, 1, sizeof buf, f);
    fclose(f);
    unsigned long long c = compile(buf, n);
    /* Through the file of its compiled code, as a host's cache keeps it. */
    uint8_t *code;
    size_t len;
    CHECK(gsw_component_serialize(host, c, &code, &len) == 0, "%s", gsw_last_error());
    char *cw = fmt("%s/%llu.cwasm", dir, c);
    f = fopen(cw, "wb");
    fwrite(code, 1, len, f);
    fclose(f);
    gsw_free(code, len);
    gsw_component_free(host, c);
    c = gsw_component_load_file(host, cw);
    CHECK(c, "%s", gsw_last_error());
    return c;
}

static char *info(unsigned long long c) {
    uint8_t *data;
    size_t len;
    CHECK(gsw_component_info(host, c, &data, &len) == 0, "%s", gsw_last_error());
    char *s = copy((char *)data, (char *)data + len);
    gsw_free(data, len);
    return s;
}

static char *config(int run_ms, const char *imports) {
    return fmt("{\"limits\":{\"memoryBytes\":%d,\"tableElements\":%d,\"memories\":8,\"tables\":1000,\"instances\":1000,"
               "\"hostcallBytes\":%d,\"runMs\":%d,\"pauseMs\":1000},"
               "\"wasi\":{\"preopens\":[{\"host\":%s,\"guest\":%s}],\"cwd\":%s,\"maxLogLine\":16384},\"imports\":%s}",
               512 << 20, 1 << 20, 64 << 20, run_ms, quote(dir), quote(dir), quote(dir), imports);
}

static unsigned long long try_start(unsigned long long c, int run_ms, const char *imports, char **event) {
    char *cfg = config(run_ms, imports);
    unsigned long long inst = gsw_instantiate(host, c, (const uint8_t *)cfg, strlen(cfg));
    CHECK(inst, "%s", gsw_last_error());
    *event = wait_for("instantiated", 0);
    return inst;
}

static unsigned long long start(unsigned long long c, int run_ms) {
    char *e;
    unsigned long long inst = try_start(c, run_ms, "null", &e);
    CHECK(get(e, "ok"), "%s", e);
    return inst;
}

static unsigned long long calls;

static unsigned long long begin(unsigned long long inst, const char *iface, const char *func, const char *args) {
    calls++;
    CHECK(gsw_call(host, inst, calls, iface, func, (const uint8_t *)args, strlen(args), 0) == 0, "%s",
          gsw_last_error());
    return calls;
}

static char *done(unsigned long long call) { return wait_for("done", call); }

static char *ok(unsigned long long inst, const char *iface, const char *func, const char *args) {
    char *e = done(begin(inst, iface, func, args));
    CHECK(get(e, "ok"), "%s %s: %s", iface, func, e);
    return get(e, "ok");
}

/* A method of the probe: its JSON answer, or the whole result when it failed. */
static const char *context(void) {
    return fmt("{\"$obj\":{\"kind\":\"read\",\"caller\":\"app\",\"machine\":\"m1\",\"session\":%s}}", SESSION);
}

static unsigned long long begin_method(unsigned long long inst, const char *method, const char *params) {
    return begin(inst, "gasho:plugin/methods", "call",
                 fmt("[%s,%s,%s]", quote(method), quote(params), context()));
}

static char *method(unsigned long long inst, const char *name, const char *params) {
    char *e = done(begin_method(inst, name, params));
    char *r = get(e, "ok");
    CHECK(r, "%s: %s", name, e);
    char *json = unquote(get(r, "ok"));
    return json ? json : r;
}

static char *trapped(unsigned long long inst, const char *name, const char *params) {
    char *e = done(begin_method(inst, name, params));
    char *error = get(e, "error");
    CHECK(error, "%s did not fail: %.300s", name, e);
    char *ended = wait_for("ended", 0);
    CHECK(num(ended, "inst") == inst, "%s", ended);
    CHECK(gsw_close(host, inst) == 0, "%s", gsw_last_error());
    return error;
}

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

/* ---- the tests ---- */

static void init(unsigned long long inst) {
    char *r = ok(inst, "gasho:plugin/lifecycle", "init", "[]");
    CHECK(has(r, "\"ok\""), "%s", r);
}

static const char *view_context(const char *id) {
    return fmt("{\"$obj\":{\"slot\":\"session-panel\",\"id\":%s,\"params\":[[\"a\",\"b\"]],\"session\":%s,"
               "\"worktree\":%s,\"selected-text\":null,\"reply-text\":null,\"text-before\":null,\"text-after\":null,"
               "\"file-path\":null,\"attachment\":null,\"drafts\":[\"k\"],\"app\":{\"$obj\":{\"kind\":\"web\","
               "\"revision\":2,\"narrow\":false,\"settings\":\"{}\",\"utc-offset\":540,\"visible\":true}}}}",
               quote(id), SESSION, WORKTREE);
}

static const char *UI_EVENT =
    "{\"action\":\"%s\",\"key\":\"k\",\"value\":{\"tag\":\"text\",\"val\":\"v\"},\"fields\":[]}";

/* The views, of either revision of the parts. */
static void views(unsigned long long inst, const char *ui, int revision) {
    forget();
    char *view = ok(inst, ui, "[constructor]view", fmt("[\"i1\",%s]", view_context("ok")));
    CHECK(get(view, "$res"), "%s", view);
    char *tree = ok(inst, ui, "[method]view.render", fmt("[%s]", view));
    CHECK(has(tree, "\"nodes\"") && has(tree, "instance i1"), "%.600s", tree);
    char *screen = "{\"rep\":3}";
    char *r;
    if (revision == 2) {
        r = ok(inst, ui, "[method]view.handle", fmt("[%s,%s,%s]", view, fmt(UI_EVENT, "toast"), screen));
        CHECK(has(seen, "[method]screen.toast") && has(seen, "probe: k"), "%s", seen);
        forget();
        r = ok(inst, ui, "[method]view.handle", fmt("[%s,%s,%s]", view, fmt(UI_EVENT, "asks"), screen));
        CHECK(has(seen, "[method]screen.notify") && has(seen, "[method]screen.send-input")
                  && has(seen, "open-session-panel"), "%s", seen);
        CHECK(has(ok(inst, ui, "contributions", fmt("[\"worktree-tabs\",null,%s]", WORKTREE)), "worktree-tab"),
              "contributions");
        CHECK(has(method(inst, "seen", "{}"), "\"kept\":\"new\""), "%s", method(inst, "seen", "{}"));
    }
    (void)r;
    char *e = done(({
        calls++;
        CHECK(gsw_drop(host, inst, calls, num(view, "$res")) == 0, "%s", gsw_last_error());
        calls;
    }));
    CHECK(get(e, "ok"), "%s", e);
    CHECK(has(method(inst, "dropped", "{}"), "i1"), "the view was not dropped");
}

static void daemon_probe(const char *path) {
    unsigned long long c = component(path);
    char *meta = info(c);
    CHECK(has(meta, "gasho:plugin/methods@2.2.0") && has(meta, "gasho:plugin/ui-2@"), "%.400s", meta);
    unsigned long long inst = start(c, 5000);
    init(inst);
    CHECK(has(seen, "probe: init"), "%s", seen);

    /* run goes on beside the calls; its github.write is told to be of its call. */
    forget();
    unsigned long long run = begin(inst, "gasho:plugin/lifecycle", "run", "[]");
    for (;;) {
        char *e = next(30000);
        CHECK(e, "run made no request");
        if (is(e, "ev", "\"request\"") && is(e, "func", "\"write\"")) {
            CHECK(num(e, "call") == run, "%s (run is %llu)", e, run);
            break;
        }
    }

    char *r = method(inst, "echo", "{\"x\":1}");
    CHECK(has(r, "\"session\":\"s1\"") && has(r, "\"caller\":\"app\""), "%s", r);
    r = method(inst, "info", "{}");
    CHECK(has(r, "\"dataDir\"") && has(r, "\"name\":\"one\""), "%s", r);
    r = method(inst, "call-session", "{}");
    CHECK(has(r, "\"id\":\"s1\"") && has(r, "\"startedAt\":1"), "%s", r);

    forget();
    r = method(inst, "gh-read", "{\"args\":[\"pr\",\"list\"]}");
    CHECK(has(r, "pr"), "%s", r);
    forget();
    unsigned long long w = begin_method(inst, "gh-write", "{\"args\":[\"issue\",\"edit\"],\"repo\":\"o/r\"}");
    for (;;) {
        char *e = next(30000);
        if (is(e, "ev", "\"request\"")) {
            CHECK(num(e, "call") == w, "%s (the call is %llu)", e, w);
            break;
        }
    }
    CHECK(get(done(w), "ok"), "gh-write");

    /* A task the method leaves behind writes after the answer, still of its call. */
    forget();
    w = begin_method(inst, "write-on-go", "{\"args\":[\"a\"],\"repo\":\"o/r\",\"answer\":true}");
    CHECK(get(done(w), "ok"), "write-on-go");
    method(inst, "go", "{}");
    for (int i = 0; i < 100 && !has(method(inst, "late", "{}"), "a"); i++)
        usleep(20000);
    CHECK(has(method(inst, "late", "{}"), "a"), "late: %s", method(inst, "late", "{}"));
    CHECK(has(seen, fmt("\"call\":%llu,\"iface\":\"gasho:plugin/github\"", w)), "%s", seen);

    /* stream<u8> both ways, the future of write-stdin, and the child dropped. */
    forget();
    r = method(inst, "spawn", "{\"command\":\"cat\",\"args\":[],\"stdin\":\"hello stream\"}");
    CHECK(has(r, "hello stream") && has(r, "\"code\":0"), "%s", r);
    CHECK(has(seen, "\"ev\":\"drop\"") && has(seen, "gasho:plugin/process#child\",\"rep\":7"), "%s", seen);

    /* The fence of WASI. */
    r = method(inst, "write", fmt("{\"path\":%s,\"text\":\"in\"}", quote(fmt("%s/f", dir))));
    CHECK(has(r, "\"text\":\"in\""), "%s", r);
    r = method(inst, "read", "{\"path\":\"/etc/passwd\"}");
    CHECK(has(r, "\"error\""), "%s", r);
    r = method(inst, "env", "{}");
    CHECK(!strcmp(r, "{\"args\":[],\"vars\":[]}"), "%s", r);
    CHECK(has(method(inst, "connect", "{\"addr\":\"127.0.0.1:80\"}"), "error"), "connect");
    CHECK(has(method(inst, "lookup", "{\"host\":\"example.com\"}"), "error"), "lookup");
    forget();
    method(inst, "log", "{}");
    for (int i = 0; i < 20 && !(has(seen, "\"line\":\"probe: stdout\\n\"") && has(seen, "probe: stderr")); i++)
        next(100);
    CHECK(has(seen, "\"line\":\"probe: stdout\\n\"") && has(seen, "\"stream\":\"stderr\""), "%s", seen);
    CHECK(has(seen, "probe: host.log"), "%s", seen);
    CHECK(has(method(inst, "shared-get", "{\"key\":\"k\"}"), "5"), "shared");
    CHECK(strlen(method(inst, "big", "{\"mb\":2}")) > 2 << 20, "big");

    views(inst, "gasho:plugin/ui-2", 2);

    char *n = ok(inst, "gasho:plugin/hooks", "session-stopped", fmt("[%s]", SESSION));
    CHECK(has(n, "probe: s1"), "%s", n);

    /* stop ends run. */
    ok(inst, "gasho:plugin/lifecycle", "stop", "[]");
    CHECK(get(done(run), "ok"), "run");

    /* A request still waiting when the host closes: the call is answered, and the instance ends. */
    hold_requests = 1;
    w = begin_method(inst, "gh-read", "{\"args\":[\"x\"]}");
    wait_for("request", 0);
    CHECK(gsw_close(host, inst) == 0, "%s", gsw_last_error());
    char *e = done(w);
    CHECK(has(e, "\"closed\":true"), "%s", e);
    e = wait_for("ended", 0);
    CHECK(is(e, "error", "null"), "%s", e);
    hold_requests = 0;
    nkept = 0;

    /* The limits: each ends only the instance that goes past it. */
    unsigned long long other = start(c, 5000);
    init(other);
    inst = start(c, 5000);
    init(inst);
    r = trapped(inst, "alloc", "{\"mb\":600}");
    CHECK(is(r, "exceeded", "true"), "%s", r);
    inst = start(c, 1000);
    init(inst);
    double at_ = now();
    r = trapped(inst, "spin", "{}");
    CHECK(is(r, "cut", "true") && now() - at_ >= 1.0 && now() - at_ < 4.0, "%s after %f s", r, now() - at_);
    inst = start(c, 5000);
    init(inst);
    r = trapped(inst, "panic", "{}");
    CHECK(is(r, "guest", "true") && has(r, "unreachable") && is(r, "cut", "false"), "%s", r);
    inst = start(c, 5000);
    init(inst);
    r = trapped(inst, "big", "{\"mb\":65}");
    CHECK(is(r, "copied", "true"), "%s", r);
    CHECK(has(method(other, "echo", "{}"), "app"), "the other instance");
    /* A call that may run longer. */
    calls++;
    at_ = now();
    char *args = fmt("[\"spin\",\"{}\",%s]", context());
    CHECK(gsw_call(host, other, calls, "gasho:plugin/methods", "call", (const uint8_t *)args, strlen(args), 7000) == 0,
          "%s", gsw_last_error());
    e = done(calls);
    CHECK(now() - at_ >= 7.0, "%f s: %s", now() - at_, e);
    wait_for("ended", 0);
    gsw_close(host, other);

    /* An import the host does not give: the component is not started, and it says which. */
    try_start(c, 5000, "[\"gasho:plugin/host#log\"]", &e);
    CHECK(has(e, "error") && has(e, "gasho:plugin/"), "%s", e);
}

static void daemon_probe_ui_1(const char *path) {
    unsigned long long c = component(path);
    CHECK(has(info(c), "gasho:plugin/ui@2."), "%.400s", info(c));
    unsigned long long inst = start(c, 5000);
    init(inst);
    views(inst, "gasho:plugin/ui", 1);
    gsw_close(host, inst);
    wait_for("ended", 0);
}

static void hub_probe(const char *path) {
    unsigned long long c = component(path);
    unsigned long long inst = start(c, 5000);
    init(inst);
    ok(inst, "gasho:plugin/lifecycle", "run", "[]");
    char *r = method(inst, "echo", "{}");
    CHECK(has(r, "\"machine\":\"m1\"") && has(r, "\"id\":\"s1\""), "%s", r);
    r = method(inst, "info", "{}");
    CHECK(has(r, "\"api\":\"2.3\""), "%s", r);
    r = method(inst, "daemons", "{}");
    CHECK(has(r, "\"pluginVersion\":\"1.0.0\"") && has(r, "\"sessions\":[{") && has(r, "\"/w/a\""), "%s", r);
    r = method(inst, "machines", "{}");
    CHECK(has(r, "\"canLaunch\":true") && has(r, "\"defaultEffort\":null") && has(r, "\"profiles\":[\"p\"]"), "%s", r);
    r = method(inst, "sessions-more", "{}");
    CHECK(has(r, "\"lastActivityAt\":2"), "%s", r);
    r = method(inst, "daemons-call", "{\"machine\":\"m1\",\"method\":\"x\"}");
    CHECK(has(r, "\"from\":\"daemon\""), "%s", r);
    forget();
    r = method(inst, "daemons-call-with", "{\"machine\":\"m1\",\"method\":\"x\",\"summary\":\"s\",\"timeoutMs\":5}");
    CHECK(has(r, "daemon") && has(seen, "[method]call-options.set-summary") && has(seen, "\"args\":[{\"rep\":11},\"s\"]"),
          "%s\n%s", r, seen);
    method(inst, "set-setting", "{\"key\":\"k\",\"value\":1}");
    CHECK(has(method(inst, "sleep", "{\"ms\":100}"), "100"), "sleep");
    CHECK(has(method(inst, "env", "{}"), "\"vars\":[]"), "env");
    CHECK(has(method(inst, "connect", "{\"addr\":\"127.0.0.1:80\"}"), "error"), "connect");
    views(inst, "gasho:plugin/ui-2", 2);
    ok(inst, "gasho:plugin/lifecycle", "stop", "[]");
    gsw_close(host, inst);
    wait_for("ended", 0);
}

static void give_up(const char *path) {
    unsigned long long c = component(path);
    unsigned long long inst = start(c, 5000);
    hold_requests = 1;
    unsigned long long call = begin(inst, "gasho:shim-test/api", "give-up", "[]");
    char *req = wait_for("request", 0);
    char *e = wait_for("cancel", 0);
    CHECK(num(e, "req") == num(req, "req"), "%s / %s", e, req);
    CHECK(get(done(call), "ok"), "give-up");
    CHECK(gsw_reply(host, inst, num(req, "req"), (const uint8_t *)"1", 1) == -1, "a reply to a request given up");
    hold_requests = 0;
    gsw_close(host, inst);
    wait_for("ended", 0);
}

/* The components written as text of wasm-host/tests (limits.rs, errors.rs): top-level exports. */
static void texts(void) {
    const char *part =
        "(component (core module $m (memory 1)"
        " (func (export \"spin\") (loop $l (br $l)))"
        " (func (export \"grow\") (result i32) (memory.grow (i32.const 16384)))"
        " (func (export \"small\") (result i32) (memory.grow (i32.const 16)))"
        " (func (export \"trap\") unreachable))"
        " (core instance $i (instantiate $m))"
        " (func (export \"spin\") (canon lift (core func $i \"spin\")))"
        " (func (export \"grow\") (result s32) (canon lift (core func $i \"grow\")))"
        " (func (export \"small\") (result s32) (canon lift (core func $i \"small\")))"
        " (func (export \"trap\") (canon lift (core func $i \"trap\"))))";
    unsigned long long c = compile(part, strlen(part));
    unsigned long long a = start(c, 1000), b = start(c, 1000);
    char *e = done(begin(a, "", "grow", "[]"));
    CHECK(is(get(e, "error"), "exceeded", "true"), "%s", e);
    wait_for("ended", 0);
    CHECK(!strcmp(ok(b, "", "small", "[]"), "1"), "the other part");
    e = done(begin(b, "", "trap", "[]"));
    CHECK(has(e, "wasm `unreachable` instruction executed") && has(e, "wasm backtrace"), "%s", e);
    wait_for("ended", 0);

    /* 1 GiB across memories: counted together; past the memory's own maximum: not counted. */
    const char *two =
        "(component (core module $m (memory %s)"
        " (func (export \"grow\") (param i32) (result i32) (memory.grow (local.get 0))))"
        " (core instance $i0 (instantiate $m)) (core instance $i1 (instantiate $m))"
        " (func (export \"grow-a\") (param \"pages\" u32) (result s32) (canon lift (core func $i0 \"grow\")))"
        " (func (export \"grow-b\") (param \"pages\" u32) (result s32) (canon lift (core func $i1 \"grow\"))))";
    char *t = fmt(two, "1");
    c = compile(t, strlen(t));
    a = start(c, 1000);
    b = start(c, 1000);
    CHECK(!strcmp(ok(a, "", "grow-a", "[4800]"), "1"), "first");
    e = done(begin(a, "", "grow-b", "[4800]"));
    CHECK(is(get(e, "error"), "exceeded", "true") && has(e, "memory limit exceeded"), "%s", e);
    wait_for("ended", 0);
    CHECK(!strcmp(ok(b, "", "grow-a", "[4800]"), "1"), "the other part");
    CHECK(gsw_close(host, b) == 0, "%s", gsw_last_error());
    wait_for("ended", 0);
    t = fmt(two, "1 5120");
    c = compile(t, strlen(t));
    a = start(c, 1000);
    for (int i = 0; i < 3; i++)
        CHECK(!strcmp(ok(a, "", "grow-a", i == 2 ? "[60000]" : "[5120]"), "-1"), "past the maximum");
    CHECK(!strcmp(ok(a, "", "grow-b", "[4800]"), "1"), "still room");

    /* Eight memories at most (the limit given): a ninth, and it does not start. */
    for (int n = 8; n <= 9; n++) {
        char *m = fmt("(component (core module $m (memory 1))");
        for (int i = 0; i < n; i++)
            m = fmt("%s (core instance $i%d (instantiate $m))", m, i);
        m = fmt("%s)", m);
        c = compile(m, strlen(m));
        try_start(c, 1000, "null", &e);
        CHECK(n == 8 ? !!get(e, "ok") : !!get(e, "error"), "%d: %s", n, e);
    }

    /* What is wrong in a call to the library is its failure, and nothing more. */
    CHECK(gsw_instantiate(host, 12345, (const uint8_t *)"{}", 2) == 0 && *gsw_last_error(), "no config");
    CHECK(gsw_call(host, 12345, 1, "a", "b", (const uint8_t *)"[", 1, 0) == -1 && has(gsw_last_error(), "JSON"), "%s",
          gsw_last_error());
    CHECK(gsw_reply(host, 12345, 1, NULL, 0) == -1, "no instance");
    CHECK(gsw_component_load_file(host, "/nonexistent") == 0, "no file");

    /* A trap as it starts, and an import that is not there. */
    const char *at_start = "(component (core module $m (func $t unreachable) (start $t)) (core instance (instantiate $m)))";
    c = compile(at_start, strlen(at_start));
    try_start(c, 1000, "null", &e);
    CHECK(is(get(e, "error"), "guest", "true"), "%s", e);
    const char *missing = "(component (import \"missing\" (func)))";
    c = compile(missing, strlen(missing));
    try_start(c, 1000, "null", &e);
    CHECK(is(get(e, "error"), "guest", "false") && has(e, "missing"), "%s", e);
    gsw_compile(host, 99, (const uint8_t *)"not a component", 15);
    e = wait_for("compiled", 0);
    CHECK(get(e, "error"), "%s", e);
}

int main(int argc, char **argv) {
    CHECK(argc == 5, "usage: host DAEMON_PROBE DAEMON_PROBE_2_1 HUB_PROBE GUEST");
    snprintf(dir, sizeof dir, "%s/gsw-test-XXXXXX", getenv("TMPDIR") ? getenv("TMPDIR") : "/tmp");
    CHECK(mkdtemp(dir), "mkdtemp");
    host = gsw_host_new(NULL, 0);
    CHECK(host, "%s", gsw_last_error());
    char key[17];
    CHECK(gsw_compat_key(host, key) == 0 && strlen(key) == 16, "%s", key);
    texts();
    daemon_probe(argv[1]);
    daemon_probe_ui_1(argv[2]);
    hub_probe(argv[3]);
    give_up(argv[4]);
    /* Freed with an instance running. */
    unsigned long long c = component(argv[1]);
    unsigned long long inst = start(c, 5000);
    begin_method(inst, "spin", "{}");
    usleep(100000);
    gsw_host_free(host);
    printf("ok: %d checks (cache key %s)\n", checks, key);
    char *rm = fmt("rm -rf '%s'", dir);
    return system(rm) != 0;
}
