//! Native surface metadata never carries a process address. Resolve a trusted
//! registration at intake, then keep its owner inside the SDK frame.
use super::*;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Picture {
    width: u32,
    height: u32,
    sequence: u64,
    timestamp_ns: u64,
    format: NativeFormat,
    color: Option<ColorInfo>,
    subresource_index: u32,
    resource: String,
    synchronization: Synchronization,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Synchronization {
    Ready,
    WindowsKeyedMutex { acquire_key: u64, release_key: u64 },
    WindowsFence { resource: String, value: u64 },
}

fn kind(format: NativeFormat) -> &'static str {
    match format {
        NativeFormat::D3d11Texture(_) => "d3d11.texture",
        NativeFormat::CvPixelBuffer(_) => "cv.pixel_buffer",
    }
}

impl Picture {
    pub(super) fn resolve(
        self,
        mut lookup: impl FnMut(&str, &str) -> Result<Resource>,
    ) -> Result<EncoderFrame> {
        let mut opaque = |name: &str, kind: &str| -> Result<Resource> {
            let lease = lookup(name, kind)?;
            if lease.kind() != kind || lease.len() != 0 {
                return Err(Error::invalid("Expected a matching opaque native resource"));
            }
            Ok(lease)
        };
        let owner = opaque(&self.resource, kind(self.format))?;
        let handle = owner.address();
        let resource = match self.format {
            NativeFormat::D3d11Texture(_) => {
                let mut fence = None;
                let sync = match self.synchronization {
                    Synchronization::Ready => NativeSync::Ready,
                    Synchronization::WindowsKeyedMutex {
                        acquire_key,
                        release_key,
                    } => NativeSync::WindowsKeyedMutex {
                        acquire_key,
                        release_key,
                    },
                    Synchronization::WindowsFence { resource, value } => {
                        let lease = opaque(&resource, "d3d11.fence")?;
                        let shared_handle = lease.address();
                        fence = Some(lease);
                        NativeSync::WindowsFence {
                            shared_handle,
                            value,
                        }
                    }
                };
                NativeResource::new(handle, sync, (owner, fence))
            }
            NativeFormat::CvPixelBuffer(_) => {
                if self.subresource_index != 0
                    || !matches!(self.synchronization, Synchronization::Ready)
                {
                    return Err(Error::invalid(
                        "Core Video requires ready pixels and subresource zero",
                    ));
                }
                #[cfg(target_os = "macos")]
                {
                    // SAFETY: the trusted cv.pixel_buffer registration requires a
                    // live immutable CVPixelBufferRef until its last thread-safe
                    // release. The SDK lease owns that registration throughout.
                    unsafe { NativeResource::from_cv_pixel_buffer(handle, owner) }
                }
                #[cfg(not(target_os = "macos"))]
                return Err(Error::unsupported());
            }
        };
        Ok(EncoderFrame::Native(NativeFrame {
            width: self.width,
            height: self.height,
            sequence: self.sequence,
            timestamp_ns: self.timestamp_ns,
            format: self.format,
            color: self.color,
            subresource_index: self.subresource_index,
            resource,
        }))
    }

    pub(super) fn borrow(frame: &NativeFrame, views: &mut Vec<View<'_>>) -> Self {
        views.push(View::new(
            "texture",
            kind(frame.format),
            frame.resource.handle(),
            0,
        ));
        let synchronization = match frame.resource.synchronization() {
            NativeSync::Ready => Synchronization::Ready,
            NativeSync::WindowsKeyedMutex {
                acquire_key,
                release_key,
            } => Synchronization::WindowsKeyedMutex {
                acquire_key,
                release_key,
            },
            NativeSync::WindowsFence {
                shared_handle,
                value,
            } => {
                views.push(View::new("fence", "d3d11.fence", shared_handle, 0));
                Synchronization::WindowsFence {
                    resource: "fence".into(),
                    value,
                }
            }
        };
        Self {
            width: frame.width,
            height: frame.height,
            sequence: frame.sequence,
            timestamp_ns: frame.timestamp_ns,
            format: frame.format,
            color: frame.color,
            subresource_index: frame.subresource_index,
            resource: "texture".into(),
            synchronization,
        }
    }
}

#[derive(Default)]
pub(super) struct Pins {
    serial: u64,
    owners: BTreeMap<u64, Pin>,
}

enum Pin {
    Owner { _lease: NativeResourceLease },
    Image(Box<EncoderFrame>),
}

impl Pins {
    pub(super) fn retain(&mut self, input: &[u8], image: bool) -> Result<Vec<u8>> {
        let frame = media::decode_frame(input)?;
        let EncoderFrame::Native(ref native) = frame else {
            return Err(Error::invalid("Expected a native frame"));
        };
        let pin = if image {
            Pin::Image(Box::new(
                frame
                    .retain_cv_pixel_buffer()
                    .ok_or_else(Error::unsupported)?,
            ))
        } else {
            Pin::Owner {
                _lease: native.resource.retain(),
            }
        };
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| Error::failed("Exhausted encoder lease IDs"))?;
        self.owners.insert(self.serial, pin);
        json(self.serial)
    }
    pub(super) fn copy(&self, id: u64) -> Result<EncoderFrame> {
        let Some(Pin::Image(frame)) = self.owners.get(&id) else {
            return Err(Error::invalid("Expected a live Core Video image lease"));
        };
        frame
            .retain_cv_pixel_buffer()
            .ok_or_else(Error::unsupported)
    }
    pub(super) fn release(&mut self, id: u64) -> Result<Vec<u8>> {
        self.owners
            .remove(&id)
            .ok_or_else(|| Error::invalid("Unknown encoder lease"))?;
        json(())
    }
}
