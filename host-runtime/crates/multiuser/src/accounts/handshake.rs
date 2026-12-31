//! AMS2 startup response. On failure the unused session slot carries an
//! optional RDP or helper code. Older controllers leave it zero.
use std::io;
use streaming_host_sdk::session::WorkerDiagnostic;

pub(super) fn failure(reason: &'static str) -> io::Error {
    io::Error::other(WorkerDiagnostic(reason, None))
}

pub(super) fn session(reply: &[u8]) -> io::Result<u32> {
    let invalid = || failure("Invalid Windows desktop controller startup response");
    if reply.len() != 15 || &reply[..5] != b"AMS2\x02" {
        return Err(invalid());
    }
    let value = u32::from_le_bytes(reply[6..10].try_into().unwrap());
    let code = (value != 0).then_some(value as i32);
    let diagnostic = match (reply[5], reply[10]) {
        (1, 0) => return Ok(value),
        (0, 1) => WorkerDiagnostic(
            "Windows desktop sign-in or worker startup exceeded 45 seconds",
            None,
        ),
        (0, 2) => WorkerDiagnostic("Windows desktop sign-in failed over RDP", code),
        (0, 3) => WorkerDiagnostic(
            "Windows desktop controller could not initialize the RDP connection",
            None,
        ),
        (0, 4) => WorkerDiagnostic(
            "Windows signed in but could not start the desktop worker",
            None,
        ),
        (0, 5) => WorkerDiagnostic("Windows managed desktop logon helper failed", code),
        (0, 6) => WorkerDiagnostic(
            "Windows could not authorize managed desktop RDP sign-in",
            code,
        ),
        (0, 7) => WorkerDiagnostic(
            "Windows could not release managed desktop RDP permissions",
            code,
        ),
        (0, reason) => WorkerDiagnostic(
            "Windows desktop controller rejected startup",
            Some(reason.into()),
        ),
        _ => return Err(invalid()),
    };
    Err(io::Error::other(diagnostic))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_handshake_preserves_failure_codes_without_accepting_a_failed_session() {
        let mut reply = *b"AMS2\x02\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
        for (reason, expected) in [
            (1, "45 seconds"),
            (2, "RDP"),
            (3, "initialize"),
            (4, "worker"),
            (5, "helper"),
            (6, "authorize"),
            (7, "release"),
        ] {
            reply[10] = reason;
            assert!(session(&reply).unwrap_err().to_string().contains(expected));
        }
        reply[6..10].copy_from_slice(&45u32.to_le_bytes());
        assert!(session(&reply).unwrap_err().to_string().contains("code 45"));
        reply[10] = 2;
        assert!(
            session(&reply)
                .unwrap_err()
                .to_string()
                .contains("RDP (code 45)")
        );
        reply[5] = 1;
        assert!(session(&reply).is_err());
        reply[10] = 0;
        assert_eq!(session(&reply).unwrap(), 45);
        assert!(session(&reply[..14]).is_err());
    }
}
