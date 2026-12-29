//! Pure settings and storage checks. No owner store or grants are available.
use super::{Value, json};
use streaming_host_sdk::{
    settings::{
        Field, FieldKind, PeerEdits, Schema, Values,
        peer::{Setting, field},
    },
    state::{Change, Check, validate_batch, validate_key},
};

pub(super) fn sample() -> Value {
    let gain = Field::integer("gain", "Gain", 48, 0..=100).with_description("Output percentage");
    let active = Field::new("active", "Enabled", FieldKind::Boolean { default: true });
    assert_eq!(gain.description.as_deref(), Some("Output percentage"));
    assert!(gain.kind.accepts_value(&json!(100)));
    assert!(!gain.kind.accepts_value(&json!(101)));
    assert_eq!(active.kind.default_value(), true);
    assert!(Schema::from_fields("Probe", [gain.clone(), gain.clone()]).is_err());
    let schema = Schema::from_fields("Probe", [gain, active]).unwrap();
    schema.validate().unwrap();
    let mut values = Values::from([("active".to_string(), json!(false))]);
    let resolved = schema.effective_values(&values).unwrap();
    values.insert("gain".into(), json!(80));
    schema.validate_edits(&values).unwrap();
    values.insert("gain".into(), json!(101));
    assert!(schema.validate_edits(&values).is_err());
    assert!(PeerEdits::Allow.is_default() && !PeerEdits::Deny.is_default());
    let grant = Setting::<u16>::new("fixture.volume", 2, "gain").grant();
    assert_eq!(field(&grant.operation), Some("gain"));
    assert!(field("fixture.volume").is_none());
    assert!(validate_key("", true).is_ok() && validate_key("", false).is_err());
    let checks = [Check {
        key: "record".into(),
        expected: None,
    }];
    let mut changes = [Change::Put {
        key: "record".into(),
        value: vec![3, 0, 9],
    }];
    validate_batch(&checks, &changes).unwrap();
    changes[0] = Change::Delete {
        key: "bad\nkey".into(),
    };
    assert!(validate_batch(&checks, &changes).is_err());
    json!([resolved, grant.interface, grant.major, grant.operation])
}
