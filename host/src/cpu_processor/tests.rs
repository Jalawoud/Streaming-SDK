use super::*;
use std::io::Cursor;

fn frame() -> CpuFrame {
    CpuFrame {
        width: 1,
        height: 2,
        format: PixelFormat::Bgra8,
        color: None,
        sequence: 118,
        timestamp_ns: 47,
        bytes: vec![255, 1, 2, 3, 4, 255, 255, 255, 255, 5, 6, 7, 8, 255],
        planes: vec![CpuPlane {
            offset: 1,
            stride: 8,
        }],
    }
}

const FORMAT: Format = Format {
    width: 1,
    height: 2,
};

fn replies(lease: u64, outcome: Completion<bool>) -> Vec<u8> {
    let mut wire = vec![];
    worker_frame::send(
        &mut wire,
        &Open {
            protocol: PROTOCOL.into(),
            format: FORMAT,
        },
        MAX_HEADER,
    )
    .unwrap();
    worker_frame::send(&mut wire, &Reply { lease, outcome }, MAX_HEADER).unwrap();
    wire.extend_from_slice(&[8, 7, 6, 5, 4, 3, 2, 1]);
    wire
}

#[test]
fn sends_only_active_rows_and_preserves_timing() -> io::Result<()> {
    let input = replies(1, Completion::run(|d| d.fulfill(true)));
    let mut sent = vec![];
    let mut channel = Channel::open(input.as_slice(), &mut sent, FORMAT)?;
    let output = channel.process(&frame())?.result.unwrap();
    assert_eq!((output.timestamp_ns, output.sequence), (47, 118));
    assert_eq!(output.bytes, [8, 7, 6, 5, 4, 3, 2, 1]);
    assert!(output.validate().is_ok());
    let mut reader = Cursor::new(sent);
    let _: Open = receive(&mut reader)?;
    let header: Header = receive(&mut reader)?;
    assert_eq!(header.lease, 1);
    assert_eq!(
        &reader.get_ref()[reader.position() as usize..],
        &[1, 2, 3, 4, 5, 6, 7, 8]
    );
    Ok(())
}

#[test]
fn refuses_bad_layout_replayed_lease_missing_outcome_and_truncation() {
    let mut f = frame();
    f.planes[0].stride = 3;
    assert!(!FORMAT.accepts(&f));
    f.planes[0].stride = 8;
    f.color = Some(Default::default());
    assert!(!FORMAT.accepts(&f));
    assert!(
        Format {
            width: 8192,
            height: 8192
        }
        .byte_count()
        .is_err()
    );
    let good = Completion::run(|d| d.fulfill(true));
    let mut truncated = replies(1, good.clone());
    truncated.pop();
    for reply in [
        replies(2, good),
        replies(1, Completion::run(|_| true)),
        replies(1, Completion::run(|d| d.fulfill(false))),
        truncated,
    ] {
        let mut channel = Channel::open(reply.as_slice(), io::sink(), FORMAT).unwrap();
        assert!(channel.process(&frame()).is_err());
        assert!(channel.process(&frame()).is_err());
    }
}
