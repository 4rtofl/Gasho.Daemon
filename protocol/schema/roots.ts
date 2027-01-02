// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types protogen makes Rust types of: the messages between gasho-daemon and the Gasho server, the registration, what
// gasho-daemon kept for the screens connected to it directly and hands to the Gasho server, those between gasho-senju
// and the Gasho server, and those between gasho-hub and gasho-plugin-host (the hub parts of plugins). Those between a
// screen's app and gasho-hub are made apart (client-roots.ts).
import type {
  DaemonToHub,
  DirectRegisterRequest,
  DirectRegisterResponse,
  HandoverRequest,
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
  handoverRequest: HandoverRequest;
  directRegisterRequest: DirectRegisterRequest;
  directRegisterResponse: DirectRegisterResponse;
  senjuToHub: SenjuToHub;
  hubToSenju: HubToSenju;
  hubToPluginHost: HubToPluginHost;
  pluginHostToHub: PluginHostToHub;
}
