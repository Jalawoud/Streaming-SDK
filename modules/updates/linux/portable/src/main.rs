// The setup ZIP follows this static executable. Extract only the wizard runtime.
// The installer verifies and stages the complete app separately on user request.
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};
use xz2::{read::XzDecoder, stream::Stream};
use zip::ZipArchive;

fn run() -> Result<i32, Box<dyn std::error::Error>> {
    let source = env::current_exe()?;
    let cache = env::var_os("XDG_CACHE_HOME")
        .filter(|p| Path::new(p).is_absolute())
        .map(Into::into)
        .unwrap_or(Path::new(&env::var_os("HOME").ok_or("Missing HOME")?).join(".cache"));
    fs::create_dir_all(&cache)?;
    let tmp = tempfile::Builder::new()
        .prefix("nonary-runtime-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(cache)?;
    let root = tmp.path();
    let mut archive = ZipArchive::new(fs::File::open(&source)?)?;
    let mut list = String::new();
    archive.by_name("runtime.lst")?.read_to_string(&mut list)?;
    let stream = Stream::new_stream_decoder(96 << 20, 0)?;
    let mut runtime = XzDecoder::new_stream(archive.by_name("runtime.xz")?, stream);
    let mut buffer = [0; 65536];
    for line in list.lines() {
        let (expected, rest) = line.split_once(' ').ok_or("Invalid runtime list")?;
        let (size, name) = rest.split_once(' ').ok_or("Invalid runtime size")?;
        let mut remaining = size.parse::<usize>()?;
        if name.is_empty()
            || !Path::new(name)
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
        {
            return Err("Invalid runtime path".into());
        }
        let dest = root.join(name);
        fs::create_dir_all(dest.parent().ok_or("Invalid destination")?)?;
        let mut file = fs::File::create_new(dest)?;
        let mut digest = Sha256::new();
        while remaining > 0 {
            let count = remaining.min(buffer.len());
            runtime.read_exact(&mut buffer[..count])?;
            digest.update(&buffer[..count]);
            file.write_all(&buffer[..count])?;
            remaining -= count;
        }
        if format!("{:x}", digest.finalize()) != expected {
            return Err(format!("Damaged runtime file {name}").into());
        }
        if name.starts_with("bin/") || name.ends_with("/ld-linux-x86-64.so.2") {
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    if runtime.read(&mut buffer)? != 0 || runtime.total_in() != runtime.get_ref().size() {
        return Err("Unexpected trailing runtime data".into());
    }
    drop(runtime);
    let status = Command::new(root.join("lib/ld-linux-x86-64.so.2"))
        .arg("--inhibit-cache")
        .arg("--library-path")
        .arg(root.join("lib"))
        .arg(root.join("bin/python3"))
        .args(["-I", "-B"])
        .arg(source)
        .env("LOCPATH", root.join("lib/locale"))
        .env("LC_ALL", "C.UTF-8")
        .args(env::args_os().skip(1))
        .status()?;
    Ok(status.code().unwrap_or(1))
}

fn main() {
    std::process::exit(run().unwrap_or_else(|e| {
        eprintln!(
            "Could not run setup. Check available space and execute permissions in your cache. {e}"
        );
        1
    }));
}
