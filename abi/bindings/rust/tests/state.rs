use streaming_sdk::Endpoint;

#[test]
fn private_files() {
    let mut endpoint = Endpoint::open("state", b"{}").unwrap();
    let write = br#"{"area":"temporary","name":"x","data":[0,255,42]}"#;
    let read = br#"{"area":"temporary","name":"x"}"#;
    let invalid = br#"{"area":"temporary","name":"../x"}"#;
    assert_eq!(endpoint.call("files.write", write).unwrap(), b"null");
    assert_eq!(endpoint.call("files.read", read).unwrap(), b"[0,255,42]");
    assert!(endpoint.call("files.read", invalid).is_err());
    endpoint.close().unwrap();
}

fn payload(text: &str) -> Vec<u8> {
    if text == "@empty" {
        return vec![];
    }
    let Some(hex) = text.strip_prefix("@hex:") else {
        return text.as_bytes().to_vec();
    };
    assert!(!hex.is_empty() && hex.len() % 2 == 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn shared_vectors() {
    let Some(path) = std::env::var_os("STREAMING_VECTORS") else {
        return;
    };
    let vectors = std::fs::read_to_string(path).expect("read STREAMING_VECTORS");
    let mut rows = 0;
    for (index, line) in vectors.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let number = index + 1;
        let fields: Vec<_> = line.split('\t').collect();
        let [domain, config, method, input, expected] = fields.as_slice() else {
            panic!("vector {number} needs exactly five fields");
        };
        assert!(
            fields.iter().all(|s| !s.is_empty() && s.is_ascii()),
            "bad field in vector {number}"
        );
        let mut endpoint = Endpoint::open(domain, config.as_bytes())
            .unwrap_or_else(|e| panic!("vector {number} opening {domain} failed ({e})"));
        let output = endpoint
            .call(method, &payload(input))
            .unwrap_or_else(|e| panic!("vector {number} calling {domain}.{method} failed ({e})"));
        endpoint.close().unwrap();
        assert_eq!(
            output,
            payload(expected),
            "vector {number} {domain}.{method}"
        );
        rows += 1;
    }
    assert!(rows > 0, "STREAMING_VECTORS has no test cases");
}
