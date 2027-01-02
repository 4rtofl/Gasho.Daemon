// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// 4rtofl/Gasho.Daemon#651: the Gassho mode in the protocol, as Gasho.Hub and Gasho.GPUI write and read it.
use gasho_protocol::{AgentOperation, HubToDaemon, InputFeature};
use serde_json::{Value, json};

fn read(v: Value) -> HubToDaemon {
    serde_json::from_value(v).unwrap()
}

#[test]
fn the_gassho_mode_is_an_input_feature_and_an_operation_of_an_agent() {
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("gasshoMode")).unwrap(),
        InputFeature::GasshoMode
    );
    assert_eq!(
        serde_json::from_value::<AgentOperation>(json!("gasshoMode")).unwrap(),
        AgentOperation::GasshoMode
    );
    assert_eq!(json!(InputFeature::GasshoMode), "gasshoMode");
    assert_eq!(json!(AgentOperation::GasshoMode), "gasshoMode");
}

#[test]
fn a_launch_and_an_input_carry_the_gassho_mode_and_absent_is_apart_from_off() {
    for on in [None, Some(true), Some(false)] {
        let with = |mut v: Value| {
            if let Some(on) = on {
                v["gasshoMode"] = json!(on);
            }
            v
        };
        let launch = with(json!({ "type": "session.launch", "requestId": "r", "cwd": "/w" }));
        let HubToDaemon::SessionLaunch { gassho_mode, .. } = read(launch.clone()) else {
            panic!("{launch}");
        };
        assert_eq!(gassho_mode, on);
        assert_eq!(serde_json::to_value(read(launch.clone())).unwrap(), launch);
        let input = with(json!({ "type": "session.input", "requestId": "r", "sessionId": "s", "text": "t" }));
        let HubToDaemon::SessionInput { gassho_mode, .. } = read(input.clone()) else {
            panic!("{input}");
        };
        assert_eq!(gassho_mode, on);
        assert_eq!(serde_json::to_value(read(input.clone())).unwrap(), input);
    }
}
