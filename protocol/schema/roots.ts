// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types protogen makes Rust types of: the messages between gasho-daemon and the Gasho server, the registration, the
// messages between gasho-daemon and the process of a plugin's daemon part, and those between gasho-senju and the Gasho
// server.
import type {
  DaemonToHub,
  FromHost,
  HubToDaemon,
  HubToSenju,
  PairRequest,
  PairResponse,
  SenjuToHub,
  ToHost,
} from "./protocol";

export interface Root {
  daemonToHub: DaemonToHub;
  hubToDaemon: HubToDaemon;
  pairRequest: PairRequest;
  pairResponse: PairResponse;
  toHost: ToHost;
  fromHost: FromHost;
  senjuToHub: SenjuToHub;
  hubToSenju: HubToSenju;
}
