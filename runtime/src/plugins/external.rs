//! Client-owned ABI adapters. A library only enters a private worker as a
//! bounded snapshot. A failed launch or exchange never falls back to native.
use crate::control::Result;
use std::{
    io::Read,
    path::Path,
    time::{Duration, Instant},
};
use streaming_sandbox::{ClientPlugin, Local, Sandbox, WorkerProcess};

#[cfg(target_os = "linux")]
#[path = "external/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "external/windows.rs"]
mod platform;
use platform::Endpoint;

const IMAGE_LIMIT: u64 = 64 << 20;
const MESSAGE_LIMIT: usize = 128 << 20;

// The caller resolves an installed library. The worker never reopens a
// supplied path or sees a directory containing another package.
pub(crate) fn snapshot(path: &Path) -> Result<Vec<u8>> {
    if !path.is_absolute()
        || path
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case(platform::EXTENSION))
    {
        return Err("expected a resolved plugin library".into());
    }
    let file = platform::open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || !(4..=IMAGE_LIMIT).contains(&info.len()) {
        return Err("invalid client plugin image size or file type".into());
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(IMAGE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() != info.len() as usize || !bytes.starts_with(platform::MAGIC) {
        return Err("invalid or changing client plugin image".into());
    }
    Ok(bytes)
}

pub(crate) struct External {
    process: WorkerProcess<Local>,
    socket: Option<Endpoint>,
    starting: bool,
    // Reuse storage across frames, even with small metadata calls in between.
    reply: Vec<u8>,
}

impl External {
    pub(crate) fn media(path: &Path) -> Result<Self> {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| {
                s.starts_with("core.")
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .ok_or("invalid external media library name")?;
        let library = snapshot(path)?;
        let mut sandbox = Sandbox::new(id, include_bytes!(env!("STREAMING_MEDIA_IMAGE")));
        sandbox.resources.client_plugin = Some(ClientPlugin {
            library: &library,
            stock_vrr: None,
            media: true,
            stats: std::env::args_os().any(|arg| arg == "--stats"),
            #[cfg(windows)]
            sdl_proxy: Some(include_bytes!(env!("STREAMING_SDL_PROXY_IMAGE"))),
        });
        let (socket, process) = Endpoint::spawn(sandbox)?;
        eprintln!("[plugins] {id}: independent SDK User media worker, no additional grants");
        Ok(Self {
            process,
            socket: Some(socket),
            starting: true,
            reply: Vec::new(),
        })
    }

    pub(crate) fn call(&mut self, request: &[u8], max_reply: usize) -> Result<&[u8]> {
        if request.len() > MESSAGE_LIMIT || max_reply > MESSAGE_LIMIT {
            return Err("invalid media worker request".into());
        }
        let budget = if self.starting { 5 } else { 2 };
        let until = Instant::now() + Duration::from_secs(budget);
        let socket = self.socket.as_mut().ok_or("media worker retired")?;
        match exchange(socket, request, max_reply, until, &mut self.reply) {
            Ok(reply) => {
                if self.starting {
                    self.process.confirm();
                    self.starting = false;
                }
                Ok(&self.reply[..reply])
            }
            Err(e) => {
                self.retire();
                Err(e)
            }
        }
    }

    fn retire(&mut self) {
        drop(self.socket.take());
        // Software graphics teardown may need more than a single frame.
        // Use the same bounded cleanup budget as the other SDK workers.
        self.process.retire(false);
    }
}

impl Drop for External {
    fn drop(&mut self) {
        if self.socket.is_some() {
            self.retire();
        }
    }
}

// One absolute deadline covers short transfers, headers and payloads. The
// caller supplies a tighter per-operation limit before any allocation.
fn exchange(
    socket: &mut Endpoint,
    request: &[u8],
    max_reply: usize,
    until: Instant,
    bytes: &mut Vec<u8>,
) -> Result<usize> {
    for mut part in [&(request.len() as u32).to_le_bytes()[..], request] {
        while !part.is_empty() {
            let n = socket.write(part, until)?;
            if n == 0 {
                return Err("media worker closed during request".into());
            }
            part = &part[n..];
        }
    }
    let mut receive = |mut buf: &mut [u8]| -> Result<()> {
        while !buf.is_empty() {
            let n = socket.read(buf, until)?;
            if n == 0 {
                return Err("media worker closed during reply".into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    };
    let mut header = [0u8; 4];
    receive(&mut header)?;
    let n = u32::from_le_bytes(header) as usize;
    if n > max_reply {
        return Err("oversized media worker reply".into());
    }
    if n > bytes.len() {
        bytes.resize(n, 0);
    }
    receive(&mut bytes[..n])?;
    Ok(n)
}
