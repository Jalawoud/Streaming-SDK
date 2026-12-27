use super::*;
use host::stream::dmabuf::FrameColor;
use streaming_host_plugins::{
    interfaces::CaptureDiagnostics,
    observers::{self, CaptureObservers, Color, Frame, Source},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configured {
    path: PathBuf,
    owner: String,
    settings: bool,
}

fn absolute(path: PathBuf) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::invalid("trusted absolute observer path required"));
    }
    Ok(path)
}

impl Host {
    pub(super) fn observe(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let loaded = || Error::invalid("load observers first");
        let batch = match method {
            "observers.packages" => {
                let path = absolute(parse(input)?)?;
                let packages = observers::packages(&path).map_err(Error::failed)?;
                // Keep the SDK's parsed package identities and public fields.
                return json(packages.iter().map(|p|object!({"id":p.id,"drivers":p.drivers,"updates":p.updates.is_some()})).collect::<Vec<_>>());
            }
            "observers.load" => CaptureObservers::load_with_settings(
                &absolute(parse(input)?)?,
                self.logger.clone(),
                &self.stages.manager,
            ),
            "observers.load_plain" => {
                CaptureObservers::load(&absolute(parse(input)?)?, self.logger.clone())
            }
            "observers.load_configured" => {
                let c: Configured = parse(input)?;
                if !host::launch::identifier(&c.owner) {
                    return Err(Error::invalid("invalid diagnostic owner"));
                }
                CaptureObservers::load_configured(
                    &absolute(c.path)?,
                    &CaptureDiagnostics::with_sink(self.logger.clone()),
                    c.settings.then_some(&self.stages.manager),
                    &c.owner,
                )
            }
            "observers.is_empty" => {
                return json(self.observers.as_ref().ok_or_else(loaded)?.is_empty());
            }
            "observers.len" => return json(self.observers.as_ref().ok_or_else(loaded)?.len()),
            "observers.append" => {
                let source: Source = parse(input)?;
                if source.connector == 0 {
                    return Err(Error::invalid("nonzero virtual connector required"));
                }
                let current = self
                    .current
                    .as_mut()
                    .ok_or_else(|| Error::invalid("begin generation first"))?;
                let observers = self.observers.take().ok_or_else(loaded)?;
                observers.append(&mut current.providers.media.capture, source, |f| Frame {
                    width: f.width,
                    height: f.height,
                    fourcc: f.fourcc,
                    modifier: f.modifier,
                    sequence: f.sequence,
                    timestamp_ns: f.timestamp_ns,
                    color: match f.color {
                        FrameColor::Unknown => Color::Unknown,
                        FrameColor::Srgb => Color::Srgb,
                        FrameColor::Bt2020Pq(_) => Color::Bt2020Pq,
                    },
                });
                return json(());
            }
            "observers.observe" => {
                let observers = self.observers.as_mut().ok_or_else(loaded)?;
                observers.observe(&parse(input)?);
                return json(observers.len());
            }
            "observers.close" => {
                self.observers = None;
                return json(());
            }
            _ => return Err(Error::unsupported()),
        };
        let count = batch.len();
        self.observers = Some(batch);
        json(count)
    }
}
