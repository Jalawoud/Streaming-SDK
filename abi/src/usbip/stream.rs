//! Synchronous leases. Only the embedding application can supply streams.
use crate::common::*;
use std::{
    io::{self, Read, Write},
    sync::{Arc, Mutex},
};
use streaming_usbip::forward::LocalStream;

pub(super) struct Context {
    peer: Peer,
    live: &'static str,
    // Device and liveness callbacks cannot return an ABI error directly.
    // Keep the original diagnostic through the SDK's failure/close path.
    error: Mutex<Option<Error>>,
    cleanup: Mutex<Option<Error>>,
}

impl Context {
    pub fn new(peer: Peer) -> Arc<Self> {
        Self::with_live(peer, "wire.live")
    }

    fn with_live(peer: Peer, live: &'static str) -> Arc<Self> {
        Arc::new(Self {
            peer,
            live,
            error: Mutex::new(None),
            cleanup: Mutex::new(None),
        })
    }

    // The receiver worker has a separate error slot. Only drain it after
    // the SDK has joined the worker, never during an unrelated endpoint call.
    #[cfg(any(target_os = "macos", test))]
    pub fn local_device(&self) -> Arc<Self> {
        Self::with_live(self.peer.clone(), "macos.live")
    }

    pub fn record(&self, error: Error) {
        self.error.lock().unwrap().get_or_insert(error);
    }

    pub fn failed(&self) -> bool {
        self.error.lock().unwrap().is_some() || self.cleanup.lock().unwrap().is_some()
    }

    pub fn finish<T>(&self, result: Result<T>) -> Result<T> {
        let result = self.error.lock().unwrap().take().map_or(result, Err);
        match (result, self.cleanup.lock().unwrap().take()) {
            (Ok(_), Some(close)) => Err(close),
            (Err(mut primary), Some(close)) => {
                primary.message.push_str(&format!(" ({})", close.message));
                Err(primary)
            }
            (result, None) => result,
        }
    }

    pub fn invoke(&self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        self.peer.invoke(method, input).map_err(|e| Error {
            code: e.code,
            message: format!(
                "USB/IP {method}: {}",
                if e.message.trim().is_empty() {
                    "callback failed"
                } else {
                    &e.message
                }
            ),
        })
    }

    pub fn ask<T: serde::de::DeserializeOwned>(&self, method: &str, input: &[u8]) -> Result<T> {
        parse(&self.invoke(method, input)?)
            .map_err(|e| Error::failed(format!("USB/IP {method}: {e}")))
    }

    pub fn live(&self) -> Result<bool> {
        self.ask(self.live, &[])
    }

    pub fn forwarding(&self) -> bool {
        if self.failed() {
            return false;
        }
        match self.live() {
            Ok(live) => live,
            Err(e) => {
                self.record(e);
                false
            }
        }
    }

    pub fn open(
        self: &Arc<Self>,
        role: &'static str,
        request: impl serde::Serialize,
    ) -> Result<Stream> {
        if !self.ask::<bool>(&format!("{role}.open"), &json(request)?)? {
            return Err(Error::failed(format!("USB/IP {role}.open denied")));
        }
        Ok(Stream {
            context: self.clone(),
            role,
        })
    }
}

pub(super) struct Stream {
    context: Arc<Context>,
    role: &'static str,
}

impl Stream {
    fn call(&self, method: &str, input: &[u8]) -> io::Result<Vec<u8>> {
        if self.context.failed() {
            return Err(io::Error::other("USB/IP callback failed"));
        }
        self.context
            .invoke(&format!("{}.{method}", self.role), input)
            .map_err(|e| {
                self.context.record(e);
                io::Error::other("USB/IP stream callback failed")
            })
    }

    fn receive(&self, buf: &mut [u8], poll: bool) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let response = self.call(
            if poll { "try_read" } else { "read" },
            buf.len().to_string().as_bytes(),
        )?;
        let bytes = if poll {
            match response.as_slice() {
                [0] => return Err(io::ErrorKind::WouldBlock.into()),
                [1, bytes @ ..] => bytes,
                _ => return Err(io::Error::other("invalid USB/IP poll response")),
            }
        } else {
            &response
        };
        if bytes.len() > buf.len() {
            return Err(io::Error::other("USB/IP read exceeds request"));
        }
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.receive(buf, false)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let count: usize = serde_json::from_slice(&self.call("write", buf)?)?;
        if count > buf.len() {
            return Err(io::Error::other("USB/IP write count exceeds request"));
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.call("flush", &[]).map(|_| ())
    }
}

impl LocalStream for Stream {
    fn is_loopback(&self) -> io::Result<bool> {
        Ok(serde_json::from_slice(&self.call("is_loopback", &[])?)?)
    }

    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.receive(buf, true)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Always notify, even when the SDK has already rejected the stream.
        if let Err(error) = self.context.invoke(&format!("{}.close", self.role), &[]) {
            self.context.cleanup.lock().unwrap().get_or_insert(error);
        }
    }
}
