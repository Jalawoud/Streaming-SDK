//! Resolve client requests from a single verified snapshot.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    directory: PathBuf,
    publisher_key: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Filter {
    Grayscale,
    Signed(Signed),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    managed: bool,
    pad: Option<Signed>,
    filter: Option<Filter>,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    allow_pad: bool,
}

pub(crate) fn project(s: sdk::Selected, active: Vec<sdk::ActivePlugin>) -> Result<Vec<u8>> {
    let stages = s.filter.map(sdk::FilterStages::from).unwrap_or_default();
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    if !stages.local.is_empty() {
        // A data-only ABI response cannot execute or export an isolated image.
        return Err(Error::failed("local filters require the player sandbox"));
    }
    let filter = if let Some(table) = stages.table {
        let mut result = object!({"kind":"signed","id":stages.signed[0],
            "eight": &table.video_table(false)[..256],"ten": &table.video_table(true)[..]});
        if stages.signed.len() > 1 {
            result["ids"] = object!(&stages.signed);
        }
        if stages.grayscale {
            result["grayscale_first"] = true.into();
        }
        Some(result)
    } else {
        stages.grayscale.then(|| object!({"kind":"grayscale"}))
    };
    let pad = s.pad.map(|(id, map)| {
        let destinations = [0, 1, 2, 3].map(|i| map.apply(1 << (12 + i)).trailing_zeros() - 12);
        let mut result = object!({"id":id,"destinations":destinations});
        let ids: Vec<_> = std::iter::once(&id)
            .chain(
                active
                    .iter()
                    .map(|p| &p.id)
                    .filter(|other| **other != id && !stages.signed.contains(*other)),
            )
            .collect();
        if ids.len() > 1 {
            result["ids"] = object!(ids);
        }
        result
    });
    json(object!({"active":active,"filter":filter,"pad":pad}))
}

pub(super) fn resolve(manager: &Manager, input: &[u8]) -> Result<Vec<u8>> {
    let req: Request = parse(input)?;
    let pad = req.pad.map(|p| sdk::SignedFaceMap {
        directory: p.directory,
        publisher_key: p.publisher_key,
    });
    let filter = req.filter.map(|f| match f {
        Filter::Grayscale => sdk::PostProcess::Grayscale,
        Filter::Signed(s) => sdk::PostProcess::Signed {
            directory: s.directory,
            publisher_key: s.publisher_key,
        },
    });
    let mut selection = backend(sdk::Selection::for_request(
        req.managed,
        pad.as_ref(),
        filter.as_ref(),
    ))?;
    for flag in &req.flags {
        if !backend(selection.accept(flag))? {
            return Err(Error::invalid("unrecognized plugin selection option"));
        }
    }
    let (selected, active) = backend(selection.resolve(manager, req.allow_pad))?;
    project(selected, active)
}

// The selection parser also supports a host CLI interleaving non-plugin arguments.
pub(super) fn accept(input: &[u8]) -> Result<Vec<u8>> {
    let flags: Vec<String> = parse(input)?;
    let mut selection = sdk::Selection::default();
    let accepted = flags
        .iter()
        .map(|flag| backend(selection.accept(flag)))
        .collect::<Result<Vec<_>>>()?;
    json(accepted)
}

#[cfg(all(
    test,
    any(target_os = "linux", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn isolated_filter_cannot_be_exported_or_silently_ignored() -> Result<()> {
    let dir = tempfile::tempdir().map_err(Error::failed)?;
    let manager = backend(Manager::new(
        "test.local",
        "1.0.0",
        Paths {
            private_data: Some(dir.path().to_owned()),
            bundled_plugins: Some(dir.path().to_owned()),
        },
    ))?;
    let binding = dir.path().join("levels.json");
    // The data-only API should never try to execute even a structurally valid image.
    #[cfg(windows)]
    let (filename, contract, header) = {
        let mut pe = [0u8; 64 + 24 + 240 + 40];
        pe[..2].copy_from_slice(b"MZ");
        pe[60] = 64;
        pe[64..68].copy_from_slice(b"PE\0\0");
        let machine: u16 = if cfg!(target_arch = "x86_64") {
            0x8664
        } else {
            0xaa64
        };
        pe[68..70].copy_from_slice(&machine.to_le_bytes());
        pe[70] = 1;
        pe[84] = 240;
        pe[86] = 2;
        pe[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
        pe[156] = 3;
        ("levels.worker", "video-filter-worker/1", pe)
    };
    #[cfg(target_os = "linux")]
    let (filename, contract, header) = {
        let mut header = [0_u8; 64];
        header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        header[16] = 3;
        header[18] = if cfg!(target_arch = "x86_64") {
            62
        } else {
            183
        };
        ("levels.so", "video-filter/1", header)
    };
    let library = dir.path().join(filename);
    std::fs::write(
        &binding,
        json(object!({
            "id":"core.video-filter.levels","name":"Levels","contract":contract,"version":"1.0.0"
        }))?,
    )
    .map_err(Error::failed)?;
    std::fs::write(&library, header).map_err(Error::failed)?;
    backend(manager.request(&[
        "install-native",
        binding.to_str().unwrap(),
        library.to_str().unwrap(),
    ]))?;
    backend(manager.set_enabled("local.video-filter.levels", true))?;
    let error = resolve(&manager, br#"{"managed":true}"#).unwrap_err();
    assert_eq!(error.message, "local filters require the player sandbox");
    assert!(resolve(&manager, b"{}").is_ok());
    Ok(())
}
