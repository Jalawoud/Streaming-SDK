#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;
    use streaming_host_sdk::Worker;
    use streaming_host_sdk::network::{
        Purpose,
        streaming::{OpenError, StreamingSender, Transport},
    };
    use streaming_host_sdk::settings::worker as settings;
    use streaming_host_sdk::state::JsonState;

    assert!(!rustix::process::geteuid().is_root());
    assert!(!std::path::Path::new("/dev/dri").exists());
    Worker::run_with_context(|state, _, decision| {
        // The host sends the network descriptor first. A settings operation must
        // find its own descriptor and leave the network capability available.
        assert_eq!(
            settings::reader().snapshot(),
            Err(streaming_host_sdk::settings::Error::UnknownPlugin)
        );
        let (udp, tcp, granted): (SocketAddr, SocketAddr, bool) = state.get_json("peers")?.unwrap();
        assert!(TcpStream::connect_timeout(&tcp, Duration::from_millis(100)).is_err());
        let purpose = Purpose::new("Send test stream")?;
        for (transport, peer) in [(Transport::Udp, udp), (Transport::Tcp, tcp)] {
            let sender = match StreamingSender::connect(transport, peer, &purpose) {
                Err(OpenError::Denied { reason, audit_id }) if !granted => {
                    assert_eq!(reason, "AUTHORIZATION_DENIED");
                    assert_ne!(audit_id, 0);
                    continue;
                }
                result => result?,
            };
            assert!(granted);
            sender.send(&[])?;
            sender.send(&[0, 128, 255])?;
            sender.send(&[42; 1400])?;
            if matches!(transport, Transport::Tcp) {
                sender.send(&vec![24; 70000])?;
            } else {
                assert_eq!(
                    sender.send(&vec![24; 70000]).unwrap_err().kind(),
                    std::io::ErrorKind::InvalidInput
                );
            }
        }
        *decision = streaming_host_sdk::outcome::Decision::fulfilled();
        Ok(())
    })
}
#[cfg(not(target_os = "linux"))]
fn main() {}
