//! Device policy qualification fixture. All 17 checks default to denied,
//! including pairing and discovery. Use only with synthetic test devices.
use streaming_host_sdk::{
    client::{Check, Manifest, Protocol, Rule, operations::*, worker},
    settings::{Field, FieldKind, Schema},
};

pub const RULES: &[(&str, &str)] = &[
    (PAIR, "pair"),
    (FORGET, "forget"),
    (DISCOVER, "discover"),
    (PROBE, "probe"),
    (ASSET, "asset"),
    (RESUME, "resume"),
    (INPUT, "input"),
    (CANCEL, "cancel"),
    (CATALOG, "catalog"),
    (VIDEO_PLAN, "video_plan"),
    (VIEW, "view"),
    (LAUNCH, "launch"),
    (KEYBOARD, "keyboard"),
    (MOUSE, "mouse"),
    (CONTROLLER, "controller"),
    (PEN, "pen"),
    (TOUCH, "touch"),
];

pub struct Policy;

impl Protocol for Policy {
    fn manifest(&self) -> Manifest {
        let mut manifest = Manifest::default();
        let fields = RULES
            .iter()
            .map(|&(op, key)| Field::new(key, op, FieldKind::Boolean { default: false }));
        manifest.device.schema = Some(Schema::from_fields("Test permissions", fields).unwrap());
        manifest.device.rules = RULES
            .iter()
            .map(|&(op, key)| Rule {
                operation: op.into(),
                field: key.into(),
                require: Check::Equals(true.into()),
            })
            .collect();
        manifest
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    worker::router(Policy)?.publish()?;
    Ok(())
}
