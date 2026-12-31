// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! wasm-shim/include/gasho_wasm.h, as Zig declares it.

pub const Host = opaque {};

pub extern fn gsw_last_error() ?[*:0]const u8;
pub extern fn gsw_host_new(config: ?[*]const u8, len: usize) ?*Host;
pub extern fn gsw_host_free(host: *Host) void;
pub extern fn gsw_event_fd(host: *const Host) c_int;
pub extern fn gsw_next_event(host: *const Host, out: *?[*]u8, len: *usize) c_int;
pub extern fn gsw_free(data: ?[*]u8, len: usize) void;
pub extern fn gsw_compat_key(host: *const Host, out: *[17]u8) c_int;
pub extern fn gsw_compile(host: *const Host, tag: u64, bytes: [*]const u8, len: usize) c_int;
pub extern fn gsw_component_load_file(host: *const Host, path: [*:0]const u8) u64;
pub extern fn gsw_component_serialize(host: *const Host, component: u64, out: *?[*]u8, len: *usize) c_int;
pub extern fn gsw_component_info(host: *const Host, component: u64, out: *?[*]u8, len: *usize) c_int;
pub extern fn gsw_component_free(host: *const Host, component: u64) void;
pub extern fn gsw_instantiate(host: *const Host, component: u64, config: [*]const u8, len: usize) u64;
pub extern fn gsw_call(
    host: *const Host,
    inst: u64,
    call: u64,
    iface: [*:0]const u8,
    func: [*:0]const u8,
    args: [*]const u8,
    len: usize,
    limit_ms: u64,
) c_int;
pub extern fn gsw_drop(host: *const Host, inst: u64, call: u64, handle: u64) c_int;
pub extern fn gsw_reply(host: *const Host, inst: u64, req: u64, value: ?[*]const u8, len: usize) c_int;
pub extern fn gsw_reply_trap(host: *const Host, inst: u64, req: u64, message: [*:0]const u8) c_int;
pub extern fn gsw_stream_new(host: *const Host, inst: u64) u64;
pub extern fn gsw_stream_write(host: *const Host, inst: u64, stream: u64, data: [*]const u8, len: usize) c_int;
pub extern fn gsw_stream_close(host: *const Host, inst: u64, stream: u64) c_int;
pub extern fn gsw_stream_ack(host: *const Host, inst: u64, stream: u64) c_int;
pub extern fn gsw_stream_drop(host: *const Host, inst: u64, stream: u64) c_int;
pub extern fn gsw_future_new(host: *const Host, inst: u64) u64;
pub extern fn gsw_future_resolve(host: *const Host, inst: u64, future: u64, value: [*]const u8, len: usize) c_int;
pub extern fn gsw_close(host: *const Host, inst: u64) c_int;
