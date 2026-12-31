use std::sync::{Arc, mpsc};
use streaming_host_sdk::logging::Logger;

#[test]
fn application_pcm_callback_tracks_only_the_negotiated_provider() {
    use streaming_host_input_devices::usbip::{Attachment, UsbIpGamepads};
    struct NoReceiver;
    impl Attachment for NoReceiver {
        fn finished(&self) -> bool {
            false
        }
        fn close(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (_db, pairing) = crate::tests::moonlight_pairing_fixture();
    assert!(pairing.extensions.controller_pcm.is_none());
    let pairing = Arc::into_inner(pairing).unwrap();
    let (tx, rx) = mpsc::channel();
    let pairing = Arc::new(pairing.with_controller_pcm(move |pcm| tx.send(pcm).unwrap()));
    let scoped = pairing.extensions.for_connection(&pairing, None, true);
    assert!(rx.try_recv().is_err());
    let (provider, handle) =
        UsbIpGamepads::new((), Logger::stderr("pcm-test"), |_| Ok(NoReceiver)).with_pcm_input(true);
    scoped.controller_pcm.as_ref().unwrap()(handle);
    let writer = rx.try_recv().unwrap();
    assert!(matches!(writer.open(0), Err(e) if e.kind() == std::io::ErrorKind::NotFound));
    drop(provider);
    assert!(matches!(writer.open(0), Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe));
}
