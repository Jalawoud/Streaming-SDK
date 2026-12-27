//! Embed the runtime while still consuming it exclusively through its C ABI.
//! The link provider supplies symbols, with no runtime implementation imports.
extern crate streaming_abi as _;

use serde_json::json;
use streaming_sdk::{Endpoint, Result};

pub fn temporary_roundtrip(data: &[u8]) -> Result<Vec<u8>> {
    let mut state = Endpoint::open("state", b"{}")?;
    state.call_json::<()>(
        "files.write",
        &json!({"area":"temporary", "name":"example", "data":data}),
    )?;
    let output = state.call_json("files.read", &json!({"area":"temporary", "name":"example"}))?;
    state.close()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_files() {
        let input = [0, 255, 42];
        assert_eq!(temporary_roundtrip(&input).unwrap(), input);
    }

    #[test]
    fn embedded_peer() {
        let mut endpoint = Endpoint::open_with("bridge", b"{}", |method, input| {
            assert_eq!(method, "invoke");
            Ok(input.iter().copied().rev().collect())
        })
        .unwrap();
        assert_eq!(
            endpoint.call("invoke", &[0, 255, 42]).unwrap(),
            [42, 255, 0]
        );
        endpoint.close().unwrap();
    }
}
