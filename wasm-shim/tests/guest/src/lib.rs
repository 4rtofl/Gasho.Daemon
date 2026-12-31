// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::future::Future as _;
use std::pin::pin;
use std::task::{Context, Waker};

wit_bindgen::generate!({ path: "wit", world: "gasho:shim-test/guest" });

struct Guest;

impl exports::gasho::shim_test::api::Guest for Guest {
    async fn give_up() {
        let mut wait = pin!(gasho::shim_test::slow::wait());
        // Started by the first poll; dropped, so canceled, at the end of the call.
        let _ = wait.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    }
}

export!(Guest);
