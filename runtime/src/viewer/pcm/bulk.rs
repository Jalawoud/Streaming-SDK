//! Compact bounded frame transfers for approved viewer scopes.
use super::*;
use crate::control::Result;
use streaming_client_plugins::negotiation::ViewerGrant as Grant;

const HEADER: usize = 22;
const MAX_CHUNK: usize = 1 << 20;

impl Scope {
    pub(crate) fn bulk_frame(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        if bytes.len() < HEADER || &bytes[..4] != b"FRM1" {
            return Err("invalid frame packet".into());
        }
        let op = bytes[4];
        let flag = bytes[5];
        let sequence = u64::from_le_bytes(bytes[6..14].try_into().unwrap());
        let offset = u32::from_le_bytes(bytes[14..18].try_into().unwrap()) as usize;
        let length = u32::from_le_bytes(bytes[18..22].try_into().unwrap()) as usize;
        if !(1..=MAX_CHUNK).contains(&length) {
            return Err("invalid frame packet length".into());
        }

        match op {
            0 if flag == 0 && bytes.len() == HEADER => {
                if self.read != Some(true)
                    || !(self.grants.contains(&Grant::FrameRead)
                        || self.grants.contains(&Grant::FrameTransform))
                {
                    return Err("no approved frame read scope".into());
                }
                let lease = self.media_lease().ok_or("frame scope inactive")?;
                let data = lease
                    .frames
                    .as_ref()
                    .ok_or("frame scope inactive")?
                    .read(sequence, offset, length)
                    .ok_or("frame read unavailable")?;
                if !lease.active() {
                    return Err("frame scope inactive".into());
                }
                Ok(data)
            }
            1..=3 if flag <= 1 && bytes.len() == HEADER + length => {
                let kind = match op {
                    1 => "write",
                    2 => "transform",
                    3 => "generate",
                    _ => unreachable!(),
                };
                self.frame_write(sequence, kind, offset, &bytes[HEADER..], 1, flag == 1)
            }
            _ => Err("invalid frame packet".into()),
        }
    }
}
