//! Compare the native target layout directly with the distributed header.
#![cfg(not(target_env = "msvc"))]

use std::io::Write;
use std::mem::offset_of;
use std::process::{Command, Stdio};
use streaming_sdk::sys::*;

#[test]
fn header_matches_rust() {
    let mut source = String::from("#include <streaming_sdk.h>\n");
    macro_rules! verify {
        ($expression:expr, $expected:expr) => {
            source.push_str(&format!(
                "_Static_assert({} == {}, \"{}\");\n",
                $expression, $expected, $expression
            ))
        };
    }
    macro_rules! layout {
        ($ty:ident, $($field:ident),+) => {{
            verify!(concat!("sizeof(", stringify!($ty), ")"), size_of::<$ty>());
            verify!(concat!("_Alignof(", stringify!($ty), ")"), align_of::<$ty>());
            $(verify!(concat!("offsetof(", stringify!($ty), ", ", stringify!($field), ")"), offset_of!($ty, $field));)+
        }};
    }
    layout!(streaming_bytes, data, len);
    layout!(
        streaming_peer,
        version,
        size,
        context,
        invoke,
        retain,
        release
    );
    layout!(
        streaming_resource,
        version,
        size,
        kind,
        address,
        len,
        context,
        retain,
        release
    );
    layout!(streaming_view, address, len);
    layout!(
        streaming_application_launch,
        version,
        size,
        context,
        policy,
        create
    );
    verify!("STREAMING_PRESENT_ACCEPTED", STREAMING_PRESENT_ACCEPTED);
    verify!("STREAMING_PRESENT_SKIPPED", STREAMING_PRESENT_SKIPPED);
    verify!("STREAMING_PRESENT_USED", STREAMING_PRESENT_USED);
    verify!("STREAMING_PRESENT_PANIC", STREAMING_PRESENT_PANIC);
    verify!("STREAMING_PRESENT_INVALID", STREAMING_PRESENT_INVALID);
    verify!("STREAMING_PRESENT_FAILED", STREAMING_PRESENT_FAILED);
    verify!("STREAMING_ABI_V1", STREAMING_ABI_V1);
    verify!("STREAMING_OK", STREAMING_OK);
    verify!("STREAMING_INVALID", STREAMING_INVALID);
    verify!("STREAMING_FAILED", STREAMING_FAILED);
    verify!("STREAMING_UNSUPPORTED", STREAMING_UNSUPPORTED);
    verify!("STREAMING_BUSY", STREAMING_BUSY);
    verify!("STREAMING_PANIC", STREAMING_PANIC);

    let mut compiler = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .args([
            "-std=c11",
            "-fsyntax-only",
            "-I../../include",
            "-x",
            "c",
            "-",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    compiler
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    assert!(compiler.wait().unwrap().success());
}
