//! Device selection for isolated workers. The SDK uses the host-reviewed
//! adapter. A selector is not an OS restriction on other graphics APIs.
use crate::privileges::{EffectiveGrants, WORKER_INTERFACE, WORKER_MAJOR};
use std::io;

pub const SELECTOR_ENV: &str = "STREAMING_GPU_ADAPTER";
pub fn valid_dxgi(id: &str) -> bool {
    let mut fields = id.split(':');
    fields.next() == Some("dxgi")
        && (0..2).all(|_| {
            fields.next().is_some_and(|s| {
                s.len() == 8
                    && s.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            })
        })
        && fields.next().is_none()
}
pub fn assigned() -> io::Result<String> {
    let grants = EffectiveGrants::from_env()
        .map_err(|_| io::ErrorKind::InvalidData)?
        .ok_or(io::ErrorKind::PermissionDenied)?;
    if !grants.allows(WORKER_INTERFACE, WORKER_MAJOR, "gpu") {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let id = std::env::var(SELECTOR_ENV).map_err(|_| io::ErrorKind::NotFound)?;
    #[cfg(windows)]
    if !valid_dxgi(&id) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(target_os = "linux")]
    if !id
        .strip_prefix("/dev/dri/renderD")
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|n| n >= 128 && id == format!("/dev/dri/renderD{n}"))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(id)
}

#[cfg(target_os = "linux")]
pub fn render_node() -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(assigned()?)
}

/// Create on the assigned hardware adapter. A Windows desktop worker must be
/// started by the host in the approved interactive session. Service-session
/// AppContainers may lack DXGI even when the service itself can use D3D11.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn d3d11() -> io::Result<(
    windows::Win32::Graphics::Direct3D11::ID3D11Device,
    windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
)> {
    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{Direct3D::D3D_DRIVER_TYPE_UNKNOWN, Direct3D11::*, Dxgi::*},
        },
        core::Interface,
    };
    let identity = assigned()?;
    // SAFETY: DXGI owns each returned COM reference. Keep the enumerated
    // hardware adapter alive until device creation returns. No raw pointers
    // or resource handles are supplied by the host or other processes.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().inspect_err(|error| {
            let _ = crate::logging::worker::logger().log_warning(
                "D3D11 worker could not initialize DXGI",
                &format!(
                    "CreateDXGIFactory1 failed with HRESULT 0x{:08X}",
                    error.code().0 as u32
                ),
                "Launch the worker in the approved user desktop session or use CPU frames.",
            );
        })?;
        for i in 0.. {
            let adapter = factory.EnumAdapters1(i)?;
            let desc = adapter.GetDesc1()?;
            let id = desc.AdapterLuid;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
                || identity != format!("dxgi:{:08x}:{:08x}", id.HighPart as u32, id.LowPart)
            {
                continue;
            }
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter.cast::<IDXGIAdapter>()?,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            return Ok((
                device.ok_or(io::ErrorKind::Unsupported)?,
                context.ok_or(io::ErrorKind::Unsupported)?,
            ));
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn canonical_adapter_only() {
        assert!(super::valid_dxgi("dxgi:00000001:abcdefff"));
        for invalid in [
            "dxgi:1:2",
            "dxgi:00000001:abcdEF12",
            "dxgi:00000001:abcdef12:",
            "/dev/dri/renderD128",
            "",
        ] {
            assert!(!super::valid_dxgi(invalid))
        }
    }
}
