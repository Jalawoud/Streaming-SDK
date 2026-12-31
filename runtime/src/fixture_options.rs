//! Local file playback shares the linked and packaged decoders used by live sessions.
use crate::{DecoderPolicy, Mode, PostProcess, Result, VaapiDevice, plugins, video};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Local playback settings for [crate::Client::play_fixture_with_options].
/// The default is a length-prefixed 1280x720 H.264 clip at 60 FPS.
///
/// ```
/// use streaming_client_runtime::{DecoderPolicy, FixtureOptions, Mode};
/// let options = FixtureOptions {
///     mode: Some(Mode::parse("1920x1080x30")?),
///     decoder: Some(DecoderPolicy::Software),
///     ..Default::default()
/// };
/// # streaming_client_runtime::Result::Ok(())
/// ```
#[derive(Default)]
pub struct FixtureOptions {
    pub mode: Option<Mode>,
    /// Codec name understood by the local viewer, e.g. `h264`, `hevc` or `av1`.
    pub profile: Option<String>,
    pub decoder: Option<DecoderPolicy>,
    /// Linux VA-API selection for H.264, HEVC or AV1.
    pub vaapi: Option<VaapiDevice>,
    pub wayland_feedback: bool,
    pub overlay: bool,
    pub managed_plugins: bool,
    pub post_process: Option<PostProcess>,
}

// CLI diagnostics stay separate from the stable embedding options.
pub(crate) struct FixtureCli<'a> {
    selection: plugins::Selection<'a>,
    absolute_pacing: bool,
    planar_only: bool,
    stats: bool,
    presentation: Option<video::Presentation>,
    benchmark_seconds: Option<u32>,
}

impl FixtureOptions {
    pub(crate) fn cli<'a>(flags: &[&'a str]) -> Result<(Self, FixtureCli<'a>)> {
        let mut request = Self::default();
        let mut absolute_pacing = false;
        let mut planar_only = false;
        let mut stats = false;
        let mut presentation = None;
        let mut benchmark_seconds = None;
        let mut selection = plugins::Selection::default();
        for &flag in flags {
            if selection.accept(flag)? {
                continue;
            }
            match flag {
                _ if request.profile.is_none()
                    && let Some(name) = flag.strip_prefix("--profile=") =>
                {
                    request.profile = Some(name.to_owned())
                }
                _ if request.mode.is_none()
                    && let Some(value) = flag.strip_prefix("--mode=") =>
                {
                    request.mode = Some(Mode::parse(value)?)
                }
                _ if request.decoder.is_none()
                    && let Some(value) = flag.strip_prefix("--decoder=") =>
                {
                    request.decoder = Some(DecoderPolicy::parse(value)?)
                }
                "--absolute-pacing" if !absolute_pacing => absolute_pacing = true,
                "--planar-only" if !planar_only => planar_only = true,
                "--stats" if !stats => stats = true,
                _ if presentation.is_none()
                    && let Some(value) = flag.strip_prefix("--presentation=") =>
                {
                    presentation = Some(video::Presentation::parse(value)?)
                }
                _ if benchmark_seconds.is_none()
                    && let Some(seconds) = flag.strip_prefix("--benchmark-seconds=") =>
                {
                    let seconds = seconds.parse::<u32>()?;
                    if !(1..=600).contains(&seconds) {
                        return Err("fixture benchmark duration must be 1 to 600 seconds".into());
                    }
                    benchmark_seconds = Some(seconds);
                }
                "--overlay" if !request.overlay => request.overlay = true,
                "--wayland-feedback" if !request.wayland_feedback => {
                    request.wayland_feedback = true
                }
                _ if request.vaapi.is_none()
                    && let Some(device) = VaapiDevice::parse_option(flag) =>
                {
                    request.vaapi = Some(device)
                }
                _ => return Err(crate::usage().into()),
            }
        }
        if planar_only
            && (absolute_pacing
                || request.overlay
                || request.wayland_feedback
                || stats
                || presentation.is_some()
                || benchmark_seconds.is_some())
        {
            return Err("planar-only checks select package decode and filter callbacks without presentation".into());
        }
        Ok((
            request,
            FixtureCli {
                selection,
                absolute_pacing,
                planar_only,
                stats,
                presentation,
                benchmark_seconds,
            },
        ))
    }

    pub(crate) fn play(
        self,
        path: &Path,
        stop: &Arc<AtomicBool>,
        cli_selection: Option<FixtureCli<'_>>,
    ) -> Result<()> {
        self.play_from(
            || {
                let file = std::fs::File::open(path)?;
                if !file.metadata()?.is_file() {
                    return Err("expected a regular fixture file".into());
                }
                Ok(std::io::BufReader::new(file))
            },
            stop,
            cli_selection,
        )
    }

    fn play_from<R: std::io::Read + std::io::Seek>(
        self,
        open: impl FnOnce() -> Result<R>,
        stop: &Arc<AtomicBool>,
        cli_selection: Option<FixtureCli<'_>>,
    ) -> Result<()> {
        let mode = self.mode.unwrap_or_default();
        mode.validate()?;
        if stop.load(Ordering::Acquire) {
            return Err("playback cancelled".into());
        }
        if self.wayland_feedback && !cfg!(target_os = "linux") {
            return Err("Wayland feedback requires Linux".into());
        }
        let preference = match (self.vaapi, self.profile.as_deref()) {
            (Some(device), profile) => device.into_preference(self.decoder, profile)?,
            (None, Some(name)) => video::DecodePreference::explicit(name)?,
            (None, None) => video::DecodePreference::default(),
        };
        let display = video::FixtureDisplay {
            feedback: self.wayland_feedback,
            overlay: self.overlay,
            stats: cli_selection.as_ref().is_some_and(|cli| cli.stats),
            absolute_pacing: cli_selection
                .as_ref()
                .is_some_and(|cli| cli.absolute_pacing),
            benchmark_seconds: cli_selection.as_ref().and_then(|cli| cli.benchmark_seconds),
        };
        let planar_only = cli_selection.as_ref().is_some_and(|cli| cli.planar_only);
        let presentation = cli_selection.as_ref().and_then(|cli| cli.presentation);
        let selection = match cli_selection {
            Some(cli) => cli.selection,
            None => plugins::Selection::for_request(
                self.managed_plugins,
                None,
                self.post_process.as_ref(),
            )?,
        };
        let (selected, _) = selection.resolve(plugins::manager(), false)?;
        if planar_only {
            if selected.filter.is_some() {
                return Err("planar-only checks use package video-filter/1 selections".into());
            }
            return video::planar_fixture(
                open()?,
                stop,
                &preference,
                mode,
                self.decoder.unwrap_or_default(),
            );
        }
        video::fixture(
            open()?,
            stop,
            &preference,
            video::OutputConfig {
                mode,
                presentation,
                decoder: self.decoder.unwrap_or_default(),
                ..Default::default()
            },
            display,
            selected.filter,
        )
    }
}

impl crate::Client {
    /// Play a length-prefixed clip from an app asset without creating a file.
    /// Uses the same decoder, output providers and cancellation as file playback.
    pub fn play_fixture_bytes(
        &mut self,
        clip: &[u8],
        options: FixtureOptions,
        stop: &Arc<AtomicBool>,
    ) -> Result<()> {
        let _scope = crate::plugins::authority::playback(false, options.managed_plugins)?;
        options.play_from(|| Ok(std::io::Cursor::new(clip)), stop, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_reports_absolute_deadlines_only_when_requested() {
        let (_, flags) = FixtureOptions::cli(&[]).unwrap();
        assert!(!flags.absolute_pacing);
        let (request, flags) =
            FixtureOptions::cli(&["--wayland-feedback", "--absolute-pacing"]).unwrap();
        assert!(flags.absolute_pacing && request.wayland_feedback);
        assert!(FixtureOptions::cli(&["--absolute-pacing", "--absolute-pacing"]).is_err());
    }

    #[test]
    fn fixture_benchmark_is_explicit_and_bounded() {
        let (_, cli) = FixtureOptions::cli(&[]).unwrap();
        assert!(cli.benchmark_seconds.is_none() && !cli.stats);
        let (_, cli) = FixtureOptions::cli(&["--stats", "--benchmark-seconds=600"]).unwrap();
        assert!(cli.stats);
        assert_eq!(cli.benchmark_seconds, Some(600));
        for value in ["0", "601", "-1", "3.5", "", "4294967296"] {
            assert!(FixtureOptions::cli(&[&format!("--benchmark-seconds={value}")]).is_err());
        }
        for flag in ["--benchmark-seconds=1", "--stats"] {
            assert!(FixtureOptions::cli(&[flag, flag]).is_err());
            assert!(FixtureOptions::cli(&[flag, "--planar-only"]).is_err());
        }
    }

    #[test]
    fn fixture_can_match_stream_presentation_without_changing_defaults() {
        assert!(FixtureOptions::cli(&[]).unwrap().1.presentation.is_none());
        let flag = "--presentation=borderless,1,1";
        let (_, cli) = FixtureOptions::cli(&[flag, "--benchmark-seconds=1"]).unwrap();
        let presentation = cli.presentation.unwrap();
        assert_eq!(presentation.window, video::WindowMode::Borderless);
        assert!(presentation.vsync && presentation.pacing);
        assert!(FixtureOptions::cli(&[flag, flag]).is_err());
        assert!(FixtureOptions::cli(&[flag, "--planar-only"]).is_err());
        assert!(FixtureOptions::cli(&["--presentation=borderless,1,2"]).is_err());
    }

    #[test]
    fn planar_checks_never_silently_skip_requested_presentation() {
        assert!(
            FixtureOptions::cli(&["--planar-only"])
                .unwrap()
                .1
                .planar_only
        );
        for flag in [
            "--planar-only",
            "--overlay",
            "--absolute-pacing",
            "--wayland-feedback",
        ] {
            assert!(FixtureOptions::cli(&["--planar-only", flag]).is_err());
        }
    }

    #[test]
    fn fixture_accepts_decoder_policy_and_rejects_live_only_flags() {
        let (opts, _) = FixtureOptions::cli(&[
            "--mode=1920x1080x30",
            "--profile=hevc",
            "--decoder=hardware",
            "--overlay",
        ])
        .unwrap();
        assert_eq!(opts.decoder, Some(DecoderPolicy::Hardware));
        assert_eq!(opts.profile.as_deref(), Some("hevc"));
        assert_eq!(opts.mode.unwrap().fps, 30);
        assert!(opts.overlay);
        for value in [
            "--decoder=unknown",
            "--channels=2",
            "--resume",
            "--bitrate=4000",
        ] {
            assert!(FixtureOptions::cli(&[value]).is_err(), "{value}");
        }
        assert!(FixtureOptions::cli(&["--decoder=hardware", "--decoder=software"]).is_err());
    }

    #[test]
    fn incompatible_fixture_settings_are_rejected_before_opening_files() {
        let stop = Arc::new(AtomicBool::new(false));
        for flags in [
            ["--vaapi", "--decoder=software"],
            ["--decoder=software", "--vaapi"],
            ["--decoder=software", "--vaapi=/dev/dri/renderD128"],
        ] {
            let (opts, selection) = FixtureOptions::cli(&flags).unwrap();
            let err = opts
                .play(Path::new("missing"), &stop, Some(selection))
                .unwrap_err();
            assert!(err.to_string().contains("VA-API cannot be combined"));
        }
    }
}
