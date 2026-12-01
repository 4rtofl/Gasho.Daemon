// The types protogen makes Rust types of: the messages between gasho-daemon and the Gasho server, and the registration.
import type { DaemonToHub, HubToDaemon, PairRequest, PairResponse } from "./protocol";

export interface Root {
  daemonToHub: DaemonToHub;
  hubToDaemon: HubToDaemon;
  pairRequest: PairRequest;
  pairResponse: PairResponse;
}
