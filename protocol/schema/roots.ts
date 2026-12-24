// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types protogen makes Rust types of: the messages between gasho-daemon and the Gasho server, the registration,
// those between gasho-senju and the Gasho server, and those between gasho-hub and gasho-plugin-host (the hub parts of
// plugins).
import type {
  DaemonToHub,
  HubToDaemon,
  HubToPluginHost,
  HubToSenju,
  PairRequest,
  PairResponse,
  PluginHostToHub,
  SenjuToHub,
} from "./protocol";

export interface Root {
  daemonToHub: DaemonToHub;
  hubToDaemon: HubToDaemon;
  pairRequest: PairRequest;
  pairResponse: PairResponse;
  senjuToHub: SenjuToHub;
  hubToSenju: HubToSenju;
  hubToPluginHost: HubToPluginHost;
  pluginHostToHub: PluginHostToHub;
}
