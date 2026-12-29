//! Shared between the trusted broker and the isolated library adapter.
//! Individual API versions and dotted name boundaries must survive the
//! single-descriptor v4 handshake. A mismatched image fails before dispatch.
use super::{Descriptor, InterfaceError};
use std::collections::BTreeSet;

pub(super) const UNIT: &str = "streaming.unit";

pub(super) fn operation(api: &Descriptor, method: &str) -> String {
    format!(
        "v{}_{}_{}.{}.{method}",
        api.major,
        api.minor,
        api.id.len(),
        api.id,
    )
}

pub(super) fn descriptor(apis: &[&Descriptor]) -> Result<Descriptor, InterfaceError> {
    match apis {
        [single] => return Ok((*single).clone()),
        _ if !(2..=8).contains(&apis.len()) => return Err(InterfaceError::InvalidContract),
        _ => {}
    }
    let mut ids = BTreeSet::new();
    let mut descriptor = Descriptor {
        id: UNIT.into(),
        major: 1,
        minor: 0,
        client_crate: None,
        operations: Vec::new(),
    };
    for api in apis {
        if !ids.insert(&api.id) {
            return Err(InterfaceError::InvalidContract);
        }
        descriptor
            .operations
            .extend(api.operations.iter().map(|op| operation(api, op)));
    }
    descriptor.validate()?;
    Ok(descriptor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_versions_and_dotted_names_do_not_alias() {
        let mut a = Descriptor {
            id: "a".into(),
            major: 1,
            minor: 0,
            client_crate: None,
            operations: vec!["b.c".into()],
        };
        let b = Descriptor {
            id: "a.b".into(),
            operations: vec!["c".into()],
            ..a.clone()
        };
        assert_eq!(descriptor(&[&a]).unwrap(), a);
        assert!(descriptor(&[&a, &a]).is_err());
        let combined = descriptor(&[&a, &b]).unwrap();
        assert_eq!(combined.operations, ["v1_0_1.a.b.c", "v1_0_3.a.b.c"]);
        a.minor += 1;
        assert_ne!(descriptor(&[&a, &b]).unwrap(), combined);
        a.minor = 0;
        a.major += 1;
        assert_ne!(descriptor(&[&a, &b]).unwrap(), combined);
    }
}
