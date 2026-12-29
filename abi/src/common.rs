use std::sync::Arc;
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
pub struct Error {
    pub code: i32,
    pub message: String,
}
impl Error {
    pub fn invalid(msg: impl ToString) -> Self {
        Self {
            code: 1,
            message: msg.to_string(),
        }
    }
    pub fn failed(msg: impl ToString) -> Self {
        Self {
            code: 2,
            message: msg.to_string(),
        }
    }
    pub fn unsupported() -> Self {
        Self {
            code: 3,
            message: "unsupported operation".into(),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::invalid(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::failed(e)
    }
}
pub fn json(value: impl serde::Serialize) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&value)?)
}
pub fn parse<'a, T: serde::Deserialize<'a>>(input: &'a [u8]) -> Result<T> {
    Ok(serde_json::from_slice(input)?)
}
#[cfg(test)]
pub(crate) use crate::shared::with_shared;
pub(crate) use crate::shared::{Shared, shared, shared_many};
pub trait Endpoint {
    fn share(&self, _name: &str) -> Result<Shared> {
        Err(Error::unsupported())
    }
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>>;
}

// A stateless value endpoint cannot retain a peer, open a native provider
// or share its services. Its only configuration is an empty object.
#[cfg(any(
    all(
        feature = "host-api",
        feature = "host-values",
        not(feature = "host-modules")
    ),
    all(feature = "host-log-values", not(feature = "host-managers"))
))]
pub fn open_values(
    config: &[u8],
    dispatch: fn(&str, &[u8]) -> Result<Vec<u8>>,
) -> Result<Box<dyn Endpoint>> {
    struct Values(fn(&str, &[u8]) -> Result<Vec<u8>>);
    impl Endpoint for Values {
        fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
            (self.0)(method, input)
        }
    }
    let settings: serde_json::Value = parse(config)?;
    if !settings.as_object().is_some_and(|object| object.is_empty()) {
        return Err(Error::invalid("expected an empty settings object"));
    }
    Ok(Box::new(Values(dispatch)))
}

type Invoke = dyn Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync;
#[derive(Clone)]
pub struct Peer(Arc<Invoke>);
impl Peer {
    pub fn new(f: impl Fn(&str, &[u8]) -> Result<Vec<u8>> + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
    pub fn invoke(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        self.invoke_borrowed(method, input, &[])
    }
}

pub(crate) use crate::resources::*;

impl Peer {
    #[cfg(feature = "host-api")]
    pub fn prefixed(&self, prefix: &str) -> Self {
        let inner = self.0.clone();
        let prefix = prefix.to_owned();
        Self::new(move |method, input| inner(&format!("{prefix}{method}"), input))
    }

    pub fn invoke_borrowed(
        &self,
        method: &str,
        input: &[u8],
        views: &[View<'_>],
    ) -> Result<Vec<u8>> {
        scoped(views, None, || (self.0)(method, input))
    }

    #[cfg(feature = "host-api")]
    pub fn invoke_scoped(
        &self,
        method: &str,
        input: &[u8],
        mut service: impl FnMut(&str, &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        scoped(&[], Some(&mut service), || (self.0)(method, input))
    }

    #[cfg(all(feature = "host-managers", any(target_os = "linux", windows)))]
    pub fn invoke_bound(
        &self,
        method: &str,
        input: &[u8],
        service: impl FnMut(&str, &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        bound(service, || (self.0)(method, input))
    }

    pub fn invoke_with(
        &self,
        method: &str,
        input: &[u8],
        views: &[View<'_>],
        mut service: impl FnMut(&str, &[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        scoped(views, Some(&mut service), || (self.0)(method, input))
    }
}
