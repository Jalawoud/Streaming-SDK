//! DRM calibration sidecars use the same little-endian representation as the encoder.
use super::*;
use host::stream::dmabuf::{GammaLut, GammaLutSource};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    drm_card: u32,
    crtc_id: u32,
    blob_id: u32,
    entries: Vec<[u16; 3]>,
}
pub(super) fn pack(input: &[u8]) -> Result<Vec<u8>> {
    let Table {
        drm_card,
        crtc_id,
        blob_id,
        entries,
    } = parse(input)?;
    let source = GammaLutSource {
        drm_card,
        crtc_id,
        blob_id,
    };
    GammaLut::new(source, entries)
        .map(|lut| lut.to_le_bytes())
        .ok_or_else(|| Error::invalid("invalid DRM gamma source or entry count"))
}

fn unpack(input: &[u8]) -> Result<GammaLut> {
    GammaLut::from_le_bytes(input).ok_or_else(|| Error::invalid("invalid DRM gamma sidecar"))
}
pub(super) fn read(input: &[u8]) -> Result<Vec<u8>> {
    let lut = unpack(input)?;
    let GammaLutSource {
        drm_card,
        crtc_id,
        blob_id,
    } = lut.source();
    json(
        serde_json::json!({"drm_card":drm_card,"crtc_id":crtc_id,"blob_id":blob_id,"entries":lut.entries()}),
    )
}
pub(super) fn sample(input: &[u8]) -> Result<Vec<u8>> {
    let (rgb, data) = input
        .split_at_checked(6)
        .ok_or_else(|| Error::invalid("missing RGB16 prefix"))?;
    let lut = unpack(data)?;
    json(lut.sample(std::array::from_fn(|i| {
        u16::from_le_bytes([rgb[2 * i], rgb[2 * i + 1]])
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sidecar_roundtrips_and_interpolates() {
        let mut s = open(b"{}", None).unwrap();
        let table = serde_json::json!({"drm_card":0,"crtc_id":11,"blob_id":7,"entries":[[0,0,65535],[65535,65535,0]]});
        let packed = s.call("gamma.pack", &json(&table).unwrap()).unwrap();
        assert_eq!(
            parse::<serde_json::Value>(&s.call("gamma.read", &packed).unwrap()).unwrap(),
            table
        );
        let mut sample = vec![0, 128, 255, 255, 0, 0];
        sample.extend_from_slice(&packed);
        assert_eq!(
            s.call("gamma.sample", &sample).unwrap(),
            b"[32768,65535,65535]"
        );
        assert!(s.call("gamma.read", &packed[1..]).is_err());
        assert!(s.call("gamma.sample", &[]).is_err());
    }
}
