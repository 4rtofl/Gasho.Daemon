// The rules of the side that reads the protocol (4rtofl/Gasho.Hub#1): a `type` or a value it does not know does not
// fail the whole message, an optional field that is absent stays apart from one that is empty, and an integer may come
// as a finite number, which is rounded.
use gasho_protocol::{DaemonToHub, EffortLevel, HubToDaemon, InputFeature, Int, SessionStatus};
use serde_json::{Value, json};

fn h2d(s: &str) -> Result<HubToDaemon, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

fn d2h(s: &str) -> Result<DaemonToHub, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

/// Read, then written again.
fn again(m: &DaemonToHub) -> Value {
    serde_json::to_value(m).unwrap()
}

#[test]
fn a_type_not_known_is_unrecognized() {
    assert_eq!(
        h2d(r#"{"type":"future.message","x":1}"#).unwrap(),
        HubToDaemon::Unrecognized
    );
    assert_eq!(d2h(r#"{"type":"future.message"}"#).unwrap(), DaemonToHub::Unrecognized);
    // Fields not known are left out.
    assert_eq!(h2d(r#"{"type":"welcome","extra":1}"#).unwrap(), HubToDaemon::Welcome);
}

#[test]
fn a_value_not_known_is_unrecognized() {
    let m = h2d(r#"{"type":"launch.defaults","effort":"ultra-future"}"#).unwrap();
    assert_eq!(
        m,
        HubToDaemon::LaunchDefaults {
            effort: Some(EffortLevel::Unrecognized),
            model: None
        }
    );
    assert_eq!(
        serde_json::from_value::<SessionStatus>(json!("unknown")).unwrap(),
        SessionStatus::Unknown
    );
    assert_eq!(
        serde_json::from_value::<SessionStatus>(json!("asleep")).unwrap(),
        SessionStatus::Unrecognized
    );
    // A union of enums of strings is one enum.
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("files")).unwrap(),
        InputFeature::Files
    );
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("model")).unwrap(),
        InputFeature::Model
    );
    assert_eq!(
        serde_json::from_value::<InputFeature>(json!("voice")).unwrap(),
        InputFeature::Unrecognized
    );
    // Unrecognized is never written.
    assert!(serde_json::to_string(&SessionStatus::Unrecognized).is_err());
}

#[test]
fn absent_and_empty_stay_apart() {
    let with = d2h(r#"{"type":"capabilities","canLaunch":true,"folders":[],"folderRepos":[]}"#).unwrap();
    assert_eq!(again(&with)["folderRepos"], json!([]));
    let without = d2h(r#"{"type":"capabilities","canLaunch":true,"folders":[]}"#).unwrap();
    assert_eq!(again(&without).get("folderRepos"), None);
    // A required array is written also when empty.
    assert_eq!(again(&without)["folders"], json!([]));
}

#[test]
fn integers_are_read_rounded_and_written_whole() {
    let limit = |v: &str| match h2d(&format!(
        r#"{{"type":"transcript.get","requestId":"r","sessionId":"s","limit":{v}}}"#
    )) {
        Ok(HubToDaemon::TranscriptGet { limit, .. }) => Ok(limit),
        Ok(other) => panic!("read as {other:?}"),
        Err(e) => Err(e),
    };
    assert_eq!(limit("80"), Ok(Int(80)));
    assert_eq!(limit("2.5"), Ok(Int(3)));
    assert_eq!(limit("-2.5"), Ok(Int(-3)));
    assert_eq!(limit("8e1"), Ok(Int(80)));
    assert_eq!(limit("1004.9999999999999"), Ok(Int(1005)));
    assert!(limit("null").is_err());
    assert!(limit("\"80\"").is_err());
    assert!(limit("1e19").is_err());
    // An optional integer that is null is absent.
    let m = h2d(r#"{"type":"transcript.get","requestId":"r","sessionId":"s","limit":80,"before":null}"#).unwrap();
    assert!(matches!(m, HubToDaemon::TranscriptGet { before: None, .. }));
    // Inside a tuple and an optional object, and written as integers.
    let days = d2h(r#"{"type":"token.days","days":[["2026-12-01",12345.4]]}"#).unwrap();
    assert_eq!(again(&days)["days"], json!([["2026-12-01", 12345]]));
    let memory = d2h(r#"{"type":"memory","memory":{"total":1.7179869184e10,"used":8589934592.6}}"#).unwrap();
    assert_eq!(
        serde_json::to_string(&memory).unwrap(),
        r#"{"type":"memory","memory":{"total":17179869184,"used":8589934593}}"#
    );
}

#[test]
fn outside_values_are_rounded_or_dropped() {
    assert_eq!(Int::from_json(&json!(12)), Some(Int(12)));
    assert_eq!(Int::from_json(&json!(12.5)), Some(Int(13)));
    assert_eq!(Int::from_json(&json!("12")), None);
    assert_eq!(Int::from_json(&json!(null)), None);
    assert_eq!(Int::from_json(&json!(1e300)), None);
    assert_eq!(Int::from_f64(f64::NAN), None);
}
