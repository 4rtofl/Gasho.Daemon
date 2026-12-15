// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types protogen makes Rust types of: the messages between gasho-daemon and the Gasho server, the registration, and
// the messages between gasho-daemon and the process of a plugin's daemon part.
import type { DaemonToHub, FromHost, HubToDaemon, PairRequest, PairResponse, ToHost } from "./protocol";

export interface Root {
  daemonToHub: DaemonToHub;
  hubToDaemon: HubToDaemon;
  pairRequest: PairRequest;
  pairResponse: PairResponse;
  toHost: ToHost;
  fromHost: FromHost;
}
