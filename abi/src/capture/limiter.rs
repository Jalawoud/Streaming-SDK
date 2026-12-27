//! Keep additional platform edits owned by the request. LaunchPlan's native keys are static.
use super::*;
use serde::Serialize;
use std::{cell::RefCell, ffi::OsString};

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Value {
    Text(String),
    #[cfg(unix)]
    Unix {
        unix: Vec<u8>,
    },
    #[cfg(windows)]
    Wide {
        wide: Vec<u16>,
    },
}
impl Value {
    fn decode(self) -> Result<OsString> {
        match self {
            Self::Text(text) if !text.contains('\0') => Ok(text.into()),
            #[cfg(unix)]
            Self::Unix { unix } if !unix.contains(&0) => {
                use std::os::unix::ffi::OsStringExt;
                Ok(OsString::from_vec(unix))
            }
            #[cfg(windows)]
            Self::Wide { wide } if !wide.contains(&0) => {
                use std::os::windows::ffi::OsStringExt;
                Ok(OsString::from_wide(&wide))
            }
            _ => Err(Error::invalid("invalid child environment value")),
        }
    }
    fn encode(value: OsString) -> Result<Self> {
        if let Some(s) = value.to_str() {
            return Ok(Self::Text(s.into()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(Self::Unix {
                unix: value.into_vec(),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Ok(Self::Wide {
                wide: value.encode_wide().collect(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        Err(Error::invalid("non-Unicode environment value"))
    }
}
struct Limiter<'a> {
    peer: &'a Peer,
    keys: &'a [String],
    extension: RefCell<BTreeMap<String, Option<OsString>>>,
}
impl FrameLimiter for Limiter<'_> {
    fn prepare(&self, rate: FrameRate, d: &mut Decision) -> ProviderResult<LaunchPlan> {
        invoke("frame_limiter.prepare", d, || {
            let edits: BTreeMap<String, Option<Value>> = parse(
                &self
                    .peer
                    .invoke("limiter.prepare", &json(rate.millihertz())?)?,
            )?;
            let mut plan = LaunchPlan::default();
            for (key, value) in edits {
                let value = value.map(Value::decode).transpose()?;
                if let Some(name) = [
                    "DXVK_FRAME_RATE",
                    "VKD3D_FRAME_RATE",
                    "DXVK_CONFIG",
                    "MANGOHUD",
                    "MANGOHUD_CONFIG",
                    "MANGOHUD_FPS_LIMIT",
                    "LD_PRELOAD",
                ]
                .into_iter()
                .find(|&k| k == key)
                {
                    plan.environment.insert(name, value);
                } else if self.keys.contains(&key) {
                    self.extension.borrow_mut().insert(key, value);
                } else {
                    return Err(Error::invalid("unapproved limiter key"));
                }
            }
            Ok(plan)
        })
    }
}
pub(super) fn prepare(peer: &Peer, keys: &[String], rate: FrameRate) -> Result<Vec<u8>> {
    let limiter = Limiter {
        peer,
        keys,
        extension: RefCell::default(),
    };
    let plan = checked("limiter.prepare", |d| limiter.prepare(rate, d))?;
    let mut edits = limiter.extension.into_inner();
    edits.extend(plan.environment.into_iter().map(|(k, v)| (k.to_owned(), v)));
    json(
        edits
            .into_iter()
            .map(|(k, v)| Ok((k, v.map(Value::encode).transpose()?)))
            .collect::<Result<BTreeMap<_, _>>>()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extension_keys_require_host_selection_and_cannot_set_invalid_names_or_values() {
        let peer = Peer::new(|_, rate| {
            if rate == b"1" {
                Ok(br#"{"FPS":"60"}"#.to_vec())
            } else {
                Ok(br#"{"FPS":"\u0000"}"#.to_vec())
            }
        });
        assert!(open(br#"{"limiter_keys":["x=y"]}"#, None).is_err());
        assert!(
            open(b"{}", Some(peer.clone()))
                .unwrap()
                .call("limiter.prepare", b"1")
                .is_err()
        );
        let mut s = open(br#"{"limiter_keys":["FPS"]}"#, Some(peer)).unwrap();
        assert!(s.call("limiter.prepare", b"2").is_err());
        assert_eq!(s.call("limiter.prepare", b"1").unwrap(), br#"{"FPS":"60"}"#);
    }
}
