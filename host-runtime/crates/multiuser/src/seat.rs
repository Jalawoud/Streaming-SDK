use std::{fs, io, path::Path};

/// A trusted distribution label, never a command-line argument or a player name.
#[derive(Clone, Copy)]
pub(crate) struct Project<'a>(&'a str);

impl<'a> Project<'a> {
    pub(crate) const DEFAULT: Self = Self("streaming-host");

    fn new(name: &'a str) -> io::Result<Self> {
        // One Windows directory component, also usable as an ANSI logon origin.
        let upper = name.to_ascii_uppercase();
        if name.is_empty()
            || name.len() > 63
            || name.trim() != name
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'-' | b'_'))
            || matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || matches!(
                upper.as_bytes(),
                [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seat project name",
            ));
        }
        Ok(Self(name))
    }

    pub(crate) fn logon_origin(self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }

    pub(crate) fn token_source(self) -> [u8; 8] {
        // TOKEN_SOURCE has exactly eight bytes. LSA receives the full name above.
        let mut source = [0; 8];
        let len = self.0.len().min(source.len());
        source[..len].copy_from_slice(&self.0.as_bytes()[..len]);
        source
    }

    pub(crate) fn open_worker_log(self, local_data: &Path) -> io::Result<fs::File> {
        let folder = local_data.join(self.0);
        fs::create_dir_all(&folder)?;
        let path = folder.join("isolated-desktop.log");
        let _ = fs::rename(&path, folder.join("isolated-desktop.previous.log"));
        fs::File::create(path)
    }
}

/// Run the managed-seat helper with the SDK default project name.
#[cfg(windows)]
pub fn run_seat() -> io::Result<()> {
    run_seat_for(Project::DEFAULT.0)
}

/// Run the managed-seat helper with the distribution's Windows state folder.
/// Pass a trusted project name (1–63 ASCII letters, digits, internal spaces,
/// hyphens or underscores). It also identifies the logon in Windows audits.
///
/// Build the caller as a Windows GUI-subsystem executable so scheduled launches
/// do not open a terminal. Logon helpers and desktop workers terminate this
/// process with their exit status. Invalid arguments and spawn errors return
/// to the caller.
#[cfg(windows)]
pub fn run_seat_for(project: &str) -> io::Result<()> {
    use std::{env, os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let project = Project::new(project)?;
    let args: Vec<_> = env::args_os().skip(1).collect();
    let text: Vec<_> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some(code) = crate::accounts::hosted::helper_for(&text, project) {
        std::process::exit(code);
    }
    if args.len() != 5
        || !matches!(
            args[0].to_str(),
            Some("managed-worker" | "managed-worker-vhf")
        )
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let worker = streaming_host_seat_helpers::worker_for_helper(&env::current_exe()?)?;
    let status = Command::new(worker)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn projects_rotate_only_their_own_logs() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("seat-log-test-{}", std::process::id()));
        fs::create_dir(&root)?;
        let first = Project::new("Example Host")?;
        let second = Project::new("viewer-2")?;
        first.open_worker_log(&root)?.write_all(b"first")?;
        second.open_worker_log(&root)?.write_all(b"other")?;
        first.open_worker_log(&root)?.write_all(b"second")?;
        assert_eq!(
            fs::read(root.join("Example Host/isolated-desktop.previous.log"))?,
            b"first"
        );
        assert_eq!(
            fs::read(root.join("Example Host/isolated-desktop.log"))?,
            b"second"
        );
        assert_eq!(
            fs::read(root.join("viewer-2/isolated-desktop.log"))?,
            b"other"
        );
        assert!(!root.join("streaming-host").exists());
        Project::DEFAULT
            .open_worker_log(&root)?
            .write_all(b"default")?;
        assert_eq!(
            fs::read(root.join("streaming-host/isolated-desktop.log"))?,
            b"default"
        );
        fs::remove_dir_all(root)
    }

    #[test]
    fn logon_uses_the_project_and_bounds_the_windows_source() {
        let project = Project::new("Example Host").unwrap();
        assert_eq!(project.logon_origin(), b"Example Host");
        assert_eq!(project.token_source(), *b"Example ");
        assert_eq!(
            Project::new("Short").unwrap().token_source(),
            *b"Short\0\0\0"
        );
    }

    #[test]
    fn reject_paths_and_reserved_device_names() {
        for name in [
            "",
            ".",
            "..",
            "../state",
            r"C:\log",
            r"one\two",
            "log:stream",
            "hidden ",
            " leading",
            "a\0b",
            "Nul",
            "COM1",
            "lpt9",
            &"a".repeat(64),
        ] {
            assert!(Project::new(name).is_err(), "{name:?}");
        }
    }
}
