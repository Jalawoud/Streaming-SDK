//! Structured provider path. Native resources never cross a callback as serialized addresses.
use super::*;
use crate::encoder::media::{decode_frame, invoke_frame};

use host::stream::{CaptureHooks, Hooked, VideoHooks};

struct Typed(Peer);

impl CaptureProvider for Typed {
    type Frame = EncoderFrame;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<Self::Frame>> {
        invoke("native.frame", d, || {
            let bytes = self.0.invoke("native.frame", &[])?;
            if bytes.is_empty() {
                Ok(None)
            } else {
                decode_frame(&bytes).map(Some)
            }
        })
    }
}
impl VideoProvider<EncoderFrame> for Typed {
    type Output = Vec<u8>;
    fn encode(
        &mut self,
        frame: EncoderFrame,
        d: &mut Decision,
    ) -> ProviderResult<Option<Self::Output>> {
        invoke("native.encode", d, || {
            invoke_frame(&self.0, "native.encode", &frame).map(packet)
        })
    }
}

pub(super) struct Pipeline {
    capture: Hooked<Typed, (), ProviderResult<Option<EncoderFrame>>>,
    video: Hooked<Typed, EncoderFrame, ProviderResult<Option<Vec<u8>>>>,
}
impl Pipeline {
    pub fn new(
        peer: &Peer,
        capture: CaptureHooks<EncoderFrame>,
        video: VideoHooks<EncoderFrame, Vec<u8>>,
    ) -> Self {
        Self {
            capture: capture.wrap(Typed(peer.clone())),
            video: video.wrap(Typed(peer.clone())),
        }
    }
}
fn pipeline(provider: &mut Provider) -> Result<&mut Pipeline> {
    provider
        .layers
        .typed
        .as_mut()
        .ok_or_else(Error::unsupported)
}
fn submit(provider: &mut Provider, frame: EncoderFrame) -> Result<Vec<u8>> {
    provider.video = true;
    let video = &mut pipeline(provider)?.video;
    checked("native.encode", |d| video.encode(frame, d)).map(Option::unwrap_or_default)
}
pub(super) fn encode(provider: &mut Provider, input: &[u8]) -> Result<Vec<u8>> {
    submit(provider, decode_frame(input)?)
}
pub(super) fn capture(provider: &mut Provider, encode: bool) -> Result<Vec<u8>> {
    provider.capture = true;
    let source = &mut pipeline(provider)?.capture;
    let frame = checked("native.frame", |d| source.capture(d))?;
    match frame {
        None if encode => Ok(vec![]),
        None => json(false),
        Some(frame) if encode => submit(provider, frame),
        Some(frame) => {
            invoke_frame(&provider.peer, "native.observe", &frame)?;
            json(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_capture_rejects_bad_planes_before_video_and_recovers() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let bad = AtomicBool::new(true);
        let peer = Peer::new(move |m, _| match m {
            "native.frame" => {
                let mut packet=br#"{"Cpu":{"width":1,"height":1,"sequence":42,"timestamp_ns":100,"format":"Rgba8","color":null,"planes":[{"stride":4,"offset":0}]}}"#.to_vec();
                packet.push(b'\n');
                if !bad.swap(false, Ordering::Relaxed) {
                    packet.extend([0, 1, 2, 3]);
                }
                Ok(packet)
            }
            "native.encode" => {
                assert_eq!(view("pixels", "bytes")?.1, 4);
                Ok(vec![42])
            }
            "hook.typed_capture.first.before"
            | "hook.typed_capture.first.after"
            | "hook.typed_video.last.before"
            | "hook.typed_video.last.after"
            | "capture.cleanup"
            | "video.cleanup"
            | "native.observe" => Ok(vec![]),
            _ => panic!("unexpected {m}"),
        });
        let mut s = open(
            br#"{"hooks":{"typed_capture":["first"],"typed_video":["last"]}}"#,
            Some(peer),
        )
        .unwrap();
        assert!(s.call("native.pipeline", &[]).is_err());
        assert_eq!(s.call("native.pipeline", &[]).unwrap(), [42]);
        assert_eq!(s.call("native.capture", &[]).unwrap(), b"true");
    }
    #[test]
    fn native_resources_require_registered_names() {
        let peer = Peer::new(|m, _| panic!("unexpected {m}"));
        let mut s = open(b"{}", Some(peer)).unwrap();
        let mut packet=br#"{"Native":{"width":128,"height":96,"sequence":7,"timestamp_ns":125,"format":{"D3d11Texture":"Rgba8"},"color":null,"subresource_index":0,"resource":"not_registered","synchronization":{"WindowsFence":{"resource":"fence","value":99}}}}"#.to_vec();
        packet.push(b'\n');
        assert!(s.call("native.encode", &packet).is_err());
    }

    #[test]
    fn typed_resource_and_fence_are_visible_only_during_dispatch() {
        use std::{num::NonZeroUsize, sync::Arc};
        let owner = Arc::new(());
        let weak = Arc::downgrade(&owner);
        let peer = Peer::new(move |method, _| match method {
            "native.encode" => {
                assert!(weak.upgrade().is_some());
                assert_eq!(view("texture", "d3d11.texture")?.0.get(), 41);
                assert_eq!(view("fence", "d3d11.fence")?.0.get(), 51);
                assert!(view("texture", "cv.pixel_buffer").is_err());
                Ok(vec![7])
            }
            "video.cleanup" => Ok(vec![]),
            _ => panic!("unexpected {method}"),
        });
        let mut s = open(b"{}", Some(peer)).unwrap();
        let mut packet=br#"{"Native":{"width":128,"height":96,"sequence":7,"timestamp_ns":125,"format":{"D3d11Texture":"Rgba8"},"color":null,"subresource_index":0,"resource":"frame","synchronization":{"WindowsFence":{"resource":"done","value":99}}}}"#.to_vec();
        packet.push(b'\n');
        let retained = Arc::downgrade(&owner);
        with_test_resource(
            "frame",
            "d3d11.texture",
            NonZeroUsize::new(41).unwrap(),
            0,
            owner,
            || {
                assert!(s.call("native.encode", &packet).is_err());
                with_test_resource(
                    "done",
                    "d3d11.fence",
                    NonZeroUsize::new(51).unwrap(),
                    0,
                    (),
                    || {
                        assert_eq!(s.call("native.encode", &packet).unwrap(), [7]);
                        assert!(view("texture", "d3d11.texture").is_err());
                    },
                );
            },
        );
        assert!(retained.upgrade().is_none());
    }
}
