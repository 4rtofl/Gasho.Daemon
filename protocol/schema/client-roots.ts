// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types protogen makes the screens' Rust types of (../../protocol-client, gasho-client-protocol): the messages
// between a screen's app and gasho-hub. Kept apart from roots.ts, so that what only the screens read changes nothing of
// gasho-daemon's types.
import type { ClientToHub, HubToClient } from "./protocol";

export interface Root {
  hubToClient: HubToClient;
  clientToHub: ClientToHub;
}
