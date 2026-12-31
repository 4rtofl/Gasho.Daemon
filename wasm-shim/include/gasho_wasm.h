/*
 * SPDX-FileCopyrightText: 2026 4rtofl
 *
 * SPDX-License-Identifier: MPL-2.0
 */

/*
 * gasho_wasm.h: wasmtime 51.0.2 (component model, WASI 0.3) behind a C ABI, for the Zig and Blood rewrites of
 * gasho-daemon. Written by hand; it is the contract of wasm-shim/src/lib.rs.
 *
 * Model
 *   - One gsw_host: the engine, its epoch thread, the worker threads that run the guests, and one queue of events.
 *   - Nothing calls back into the caller. What happens comes as events (JSON, UTF-8, one object each), read with
 *     gsw_next_event after gsw_event_fd is readable. The fd is readable exactly while events are queued
 *     (level-triggered; do not read it yourself).
 *   - A guest's import is a "request" event with a number (req); the host answers it later with gsw_reply. Until then
 *     the guest waits (an async import) or its thread does (a sync one). Other instances go on.
 *
 * Threads
 *   - Every function may be called from any thread, at any time, also concurrently, except gsw_host_new (before all)
 *     and gsw_host_free (after all: no other call may be in progress or follow).
 *   - No function waits for a guest. gsw_component_load_file, gsw_component_serialize, gsw_component_info and
 *     gsw_host_new work in the caller's thread; gsw_compile returns at once and compiles on a thread of its own.
 *   - gsw_last_error is per thread: the message of the last call of this thread that failed.
 *
 * Memory
 *   - Bytes and strings given to a function are copied before it returns: the caller keeps them.
 *   - Bytes the library gives (uint8_t **out, size_t *len) are freed by the caller with gsw_free(*out, len).
 *     They are not NUL-terminated.
 *   - The string of gsw_last_error is the library's, valid until this thread's next failing call.
 *
 * Panics never cross the boundary: a failing function returns -1, 0 or NULL as said, and gsw_last_error says why.
 *
 * WIT values as JSON
 *   bool, integers, floats: JSON bools and numbers (u64/s64 in full). char, string: strings.
 *   list<u8>: {"$b":"<base64>"} (an array of numbers is taken too). list, tuple: arrays.
 *   record: an object by the WIT's field names (kebab-case). enum: the case's name. flags: array of names.
 *   variant: {"tag":"name","val":value} ("val" left out where the case has none).
 *   option: null or the value (option<option<T>>: null or {"$some":value}).
 *   result: {"ok":value} or {"err":value} (null where there is no value).
 *   stream<u8>: {"$stream":id}. future: {"$future":id}.
 *   a resource the GUEST defines (ui-2.view): {"$res":handle}; kept until gsw_drop.
 *   a resource the HOST defines (session, child, screen, …):
 *     from the guest: {"rep":n}, the number you gave it (an owned one is the host's again, with no "drop" event);
 *     to the guest:   {"rep":n,"$obj":{…}}, both optional.
 *       "$obj" answers the resource's getters without a request: a call "[method]T.name" whose only argument is
 *       self is answered with $obj["name"] when it has that key (null for a none; a nested resource is
 *       {"$obj":…} again, a new one each time). Every other method, and a getter not in "$obj", is a request.
 *       "rep" (not 0) is given back in requests ("args"[0] of a method) and in the "drop" event when the guest
 *       drops it.
 *
 * Events ("ev")
 *   {"ev":"compiled","tag":t,"component":id} | {…,"error":"message"}
 *   {"ev":"instantiated","inst":i,"ok":true} | {…,"error":WHY}      an instance with an error is gone (gsw_close it)
 *   {"ev":"request","inst":i,"req":r,"call":c|null,"iface":"gasho:plugin/host","func":"log","async":false,"args":[…]}
 *        iface without its version; func as the component names it ("[constructor]x", "[method]x.y").
 *        "call": the number of your gsw_call whose task group the import came from (that call and every task it
 *        started, also after it answered); null when from none (instantiation).
 *   {"ev":"cancel","inst":i,"req":r}      the guest gave up an async request: do not reply
 *   {"ev":"done","inst":i,"call":c,"ok":value} | {…,"error":WHY}
 *   {"ev":"ended","inst":i,"error":WHY|null}   the store is gone (a trap, or gsw_close: null). Comes after every
 *        "done" still owed. Call gsw_close to forget it.
 *   {"ev":"drop","inst":i,"type":"gasho:plugin/process#child","rep":n}
 *   {"ev":"log","inst":i,"stream":"stdout"|"stderr","line":"…\n"}      what the guest wrote, a line at a time
 *   {"ev":"stream-taken","inst":i,"stream":s,"len":n}   a chunk of gsw_stream_write was handed to the guest
 *   {"ev":"stream-closed","inst":i,"stream":s}          the guest reads it no more (or all was read after close)
 *   {"ev":"stream-data","inst":i,"stream":s,"data":"<base64>"}   answer each with gsw_stream_ack or _drop
 *   {"ev":"stream-end","inst":i,"stream":s}             the guest writes no more
 *
 * WHY: {"exceeded":bool (the memory limit), "cut":bool (ran too long), "copied":bool (more than hostcallBytes in one
 *   call), "guest":bool (the guest's code trapped, a panic is one), "rootCause":"…", "message":"the whole chain"}.
 *   A call whose arguments could not be taken, or the instance closed: {"message":"…","args":true} or
 *   {"message":"…","closed":true}; neither ends the instance.
 */
#ifndef GASHO_WASM_H
#define GASHO_WASM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gsw_host gsw_host;

const char *gsw_last_error(void);

/* config: {"workerThreads":N (0 or none: one per CPU), "epochTickMs":10}; len 0 for the defaults. NULL on failure. */
gsw_host *gsw_host_new(const uint8_t *config, size_t len);
/* Closes every instance and ends the threads (waits at most 2 s). */
void gsw_host_free(gsw_host *host);

/* The fd to poll for POLLIN; -1 on failure. */
int gsw_event_fd(const gsw_host *host);
/* 1: an event is in *out (free it); 0: none; -1: failure. */
int gsw_next_event(const gsw_host *host, uint8_t **out, size_t *len);
void gsw_free(uint8_t *data, size_t len);

/* The 16 hex digits (and NUL) naming the folder of compiled code for this engine, as the Rust version's cache names it
 * (<cache>/compiled/<key>/<sha256>.cwasm). 0 or -1. */
int gsw_compat_key(const gsw_host *host, char out[17]);
/* Compiles a component: "compiled" with your tag. One at a time, smallest first, is yours to order. 0 or -1. */
int gsw_compile(const gsw_host *host, uint64_t tag, const uint8_t *bytes, size_t len);
/* A component from code gsw_component_serialize wrote for an engine of the same key. The file is trusted: it runs as
 * native code, so only ever give a file the host wrote into a folder of its own. It stays mapped while the component
 * lives: never write into it in place (write beside it and rename). 0 on failure (remove the file and compile again). */
uint64_t gsw_component_load_file(const gsw_host *host, const char *path);
int gsw_component_serialize(const gsw_host *host, uint64_t component, uint8_t **out, size_t *len);
/* {"imports":{"gasho:plugin/host@2.2.0":{"log":{"async":false,"params":["level","message"]},…}},"exports":{…}} */
int gsw_component_info(const gsw_host *host, uint64_t component, uint8_t **out, size_t *len);
/* Instances of it go on. */
void gsw_component_free(const gsw_host *host, uint64_t component);

/*
 * A store and an instance: "instantiated" later. Returns its number, 0 on failure. config:
 * {
 *   "limits": {"memoryBytes":…, "tableElements":…, "memories":…, "tables":…, "instances":…,
 *              "hostcallBytes": (the most copied from the guest in one call),
 *              "runMs": (the least the guest's code may run without a wait),
 *              "pauseMs": (a stay in the host this long counts as a wait)},       all required
 *   "wasi":   {"preopens":[{"host":"/dir","guest":"/dir","readOnly":false}], "cwd":"/dir", "maxLogLine":16384},
 *   "imports": ["gasho:plugin/host#log", "gasho:plugin/types#[method]session.id", …] or null for all.
 *              A function not listed is not linked, and a component that imports it does not instantiate. Resources
 *              are always linked. WASI (wasi:cli/imports) is wasmtime-wasi's: no environment, arguments or network.
 * }
 */
uint64_t gsw_instantiate(const gsw_host *host, uint64_t component, const uint8_t *config, size_t len);

/*
 * Calls an export: "done" later with your call number (your own, unique per instance). iface with or without its
 * version ("gasho:plugin/methods"; "" for a function the component exports at its top), func as the component names it ("call", "[constructor]view",
 * "[method]view.render"), args a JSON array. limit_ms: how long this call's code may run at a time; while several
 * calls are under way the longest counts, and never less than runMs; 0 for no more than that. Calls run
 * concurrently. 0 or -1 (no "done" then).
 */
int gsw_call(const gsw_host *host, uint64_t inst, uint64_t call, const char *iface, const char *func,
             const uint8_t *args, size_t len, uint64_t limit_ms);
/* Drops a guest resource ({"$res":handle}); "done" with your call number. Not while a call into it is under way. */
int gsw_drop(const gsw_host *host, uint64_t inst, uint64_t call, uint64_t handle);

/* The answer of request req: the JSON of the function's result (len 0 for a function without one). A value that does
 * not fit the function's type traps the guest. */
int gsw_reply(const gsw_host *host, uint64_t inst, uint64_t req, const uint8_t *value, size_t len);
/* The import traps (a host error): the instance ends. */
int gsw_reply_trap(const gsw_host *host, uint64_t inst, uint64_t req, const char *message);

/* A stream<u8> the guest is to read: take its number, put {"$stream":n} in a reply, then write and close. Write one
 * chunk at a time and wait for "stream-taken" (nothing else limits what is queued). */
uint64_t gsw_stream_new(const gsw_host *host, uint64_t inst);
int gsw_stream_write(const gsw_host *host, uint64_t inst, uint64_t stream, const uint8_t *data, size_t len);
int gsw_stream_close(const gsw_host *host, uint64_t inst, uint64_t stream);
/* For a stream the guest writes (its number is in the request's args): the chunk of "stream-data" was written (ack), or
 * no more is wanted (drop). The guest waits for one of the two. */
int gsw_stream_ack(const gsw_host *host, uint64_t inst, uint64_t stream);
int gsw_stream_drop(const gsw_host *host, uint64_t inst, uint64_t stream);
/* The future<result<_, stream-error>> of child.write-stdin: put {"$future":n} in the reply, then resolve it with
 * {"ok":null} or {"err":"closed"|"failed"}. */
uint64_t gsw_future_new(const gsw_host *host, uint64_t inst);
int gsw_future_resolve(const gsw_host *host, uint64_t inst, uint64_t future, const uint8_t *value, size_t len);

/* Forgets the instance; if it runs, it is ended: the calls are answered and "ended" comes. A call that never returns is
 * ended within one epoch tick. */
int gsw_close(const gsw_host *host, uint64_t inst);

#ifdef __cplusplus
}
#endif
#endif
