//! Only the worker inside the private namespace is replaceable. The console
//! keeps ownership of the channel, user grants, profile and display lease.
use std::{
    io::{self, Write},
    os::unix::fs::PermissionsExt,
};
use streaming_updates::{Module, TARGET};
use tempfile::TempPath;

pub const MODULE: Module<'static> = Module {
    id: "host.session.seats",
    contract: "linux-seat-worker/1",
    target: TARGET,
    bundled: env!("CARGO_PKG_VERSION"),
    limit: 128 << 20,
    validate: |bytes| unpack(bytes).map(drop),
};

const HEADER: &[u8] = b"LINUX-SEAT-1\n";

// The SDK authenticates the publisher, contract, target and digest first.
fn unpack(package: &[u8]) -> streaming_updates::Result<&[u8]> {
    let bytes = package
        .strip_prefix(HEADER)
        .ok_or("Missing Linux seat header")?;
    if package.len() > MODULE.limit
        || bytes.len() < 64
        || !bytes.starts_with(b"\x7fELF\x02\x01\x01")
        || !matches!(&bytes[16..20], [2 | 3, 0, 62, 0])
        || bytes[24..32] == [0; 8]
    {
        return Err("Expected a Linux x86-64 private desktop worker".into());
    }
    Ok(bytes)
}

pub(super) fn selected() -> io::Result<Option<TempPath>> {
    let Some(image) = streaming_updates::selected(&MODULE).map_err(io::Error::other)? else {
        return Ok(None);
    };
    // Bind the verified bytes, never reopen a mutable updater path. The
    // worker's read-only bind survives unlink after startup acknowledgement.
    let mut file = tempfile::Builder::new().prefix("seat-worker-").tempfile()?;
    file.write_all(unpack(&image.bytes).map_err(io::Error::other)?)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o500))?;
    Ok(Some(file.into_temp_path()))
}

#[test]
fn rejects_unframed_or_wrong_target_images() {
    let mut elf = [0; 64];
    elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    elf[16..20].copy_from_slice(&[3, 0, 62, 0]);
    elf[24] = 1;
    assert!((MODULE.validate)(&elf).is_err());
    assert!((MODULE.validate)(HEADER).is_err());
    assert_eq!(unpack(&[HEADER, &elf].concat()).unwrap(), elf);
    elf[18] = 183;
    assert!((MODULE.validate)(&[HEADER, &elf].concat()).is_err());
}
