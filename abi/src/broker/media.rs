//! Operator-selected signed providers. A review never starts a worker. The
//! exact verified encoder bytes stay pinned through enumeration and startup.
use super::*;
use host::encoder::EncoderProvider;
#[cfg(target_os = "linux")]
use host::{frame_processor::Format, stream::dmabuf::DmaBufFrame};
use streaming_host_plugins::interfaces::SignedEncoderProvider;
#[cfg(target_os = "linux")]
use streaming_host_plugins::interfaces::processor::{ProcessorConfig, SignedProcessor};

#[derive(Default)]
pub(super) struct Media {
    encoder: Option<BoundEncoder>,
    #[cfg(target_os = "linux")]
    processor: Option<(SignedProcessor, Format)>,
    #[cfg(target_os = "linux")]
    output: Option<DmaBufFrame>,
}

struct BoundEncoder {
    pinned: Arc<SignedEncoderProvider>,
    playback: bool,
    attempt: Option<Box<dyn Endpoint>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromConfig {
    config: PathBuf,
    #[serde(default)]
    playback: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Encoder {
    signed: Signed,
    worker_account: Option<WorkerAccount>,
    #[serde(default)]
    media: WorkerMedia,
    #[serde(default)]
    playback: bool,
}
#[cfg(target_os = "linux")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    signed: Signed,
    render_node: PathBuf,
    resource: String,
    format: Format,
    worker_account: Option<WorkerAccount>,
}

impl BoundEncoder {
    fn start(&mut self) -> Result<()> {
        if self.attempt.is_some() {
            return Err(Error::invalid("finish the current encoder attempt first"));
        }
        let provider: Arc<dyn EncoderProvider> = if self.playback {
            self.pinned.playback_attempt()
        } else {
            self.pinned.clone()
        };
        self.attempt = Some(crate::encoder::attach_provider(
            provider,
            self.pinned.logger(),
        ));
        Ok(())
    }
}

impl Media {
    fn bind(&mut self, provider: SignedEncoderProvider, playback: bool) -> Result<()> {
        let provider = if playback {
            provider.for_playback().map_err(Error::failed)?
        } else {
            provider
        };
        self.encoder = Some(BoundEncoder {
            pinned: Arc::new(provider),
            playback,
            attempt: None,
        });
        Ok(())
    }
    fn encoder(&mut self) -> Result<&mut BoundEncoder> {
        self.encoder
            .as_mut()
            .ok_or_else(|| Error::invalid("no signed encoder selected"))
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        settings: Option<&Manager>,
        network: Option<&NetworkHost>,
    ) -> Result<Vec<u8>> {
        let settings =
            || settings.ok_or_else(|| Error::invalid("a private settings database is required"));
        match method {
            "encoder.package" => {
                let path: PathBuf = parse(input)?;
                if !path.is_absolute() {
                    return Err(Error::invalid(
                        "absolute encoder configuration path required",
                    ));
                }
                let package =
                    SignedEncoderProvider::configured_package(&path).map_err(Error::failed)?;
                return json(object!({"id":package.id,"drivers":package.drivers}));
            }
            "encoder.from_config" => {
                if self.encoder.is_some() {
                    return Err(Error::invalid("close the current encoder first"));
                }
                let arg: FromConfig = parse(input)?;
                if !arg.config.is_absolute() {
                    return Err(Error::invalid(
                        "absolute encoder configuration path required",
                    ));
                }
                let (id, provider) = SignedEncoderProvider::from_config(
                    settings()?.clone(),
                    network.cloned(),
                    &arg.config,
                )
                .map_err(Error::failed)?;
                self.bind(provider, arg.playback)?;
                return json(id);
            }
            "encoder.bind" => {
                if self.encoder.is_some() {
                    return Err(Error::invalid("close the current encoder first"));
                }
                let arg: Encoder = parse(input)?;
                let module = arg.signed.verify()?;
                let provider = match network {
                    Some(net) => SignedEncoderProvider::with_network(
                        module,
                        arg.worker_account,
                        arg.media,
                        net.clone(),
                    ),
                    None => SignedEncoderProvider::new(module, arg.worker_account, arg.media),
                }
                .map_err(Error::failed)?
                .with_settings(settings()?.clone());
                self.bind(provider, arg.playback)?;
            }
            "encoder.review" => {
                return json(self.encoder()?.pinned.review().map_err(Error::failed)?);
            }
            "encoder.attempt" => self.encoder()?.start()?,
            "encoder.end" => {
                self.encoder()?.attempt.take();
            }
            "encoder.close" => {
                self.encoder.take();
            }
            #[cfg(target_os = "linux")]
            "processor.open" | "processor.review" => {
                let args: Assignment = parse(input)?;
                let db = settings()?.database();
                let config = ProcessorConfig {
                    render_node: args.render_node,
                    resource: args.resource,
                    format: args.format,
                    account: args.worker_account,
                };
                let module = args.signed.verify()?;
                if method == "processor.review" {
                    return json(config.review(&module, db).map_err(Error::failed)?);
                }
                if self.processor.is_some() {
                    return Err(Error::invalid("close the current processor first"));
                }
                self.processor = Some((
                    config.open(&module, db).map_err(Error::failed)?,
                    args.format,
                ));
            }
            #[cfg(target_os = "linux")]
            "processor.process" => {
                let (processor, format) = self
                    .processor
                    .as_mut()
                    .ok_or_else(|| Error::invalid("no signed processor open"))?;
                return crate::capture::processor::process_signed(
                    processor,
                    *format,
                    &mut self.output,
                    input,
                );
            }
            #[cfg(target_os = "linux")]
            "processor.close" => {
                self.processor.take();
                self.output = None;
            }
            "encoder.enumerate"
            | "encoder.resource_reuse"
            | "encoder.probe"
            | "encoder.open"
            | "encoder.cleanup"
            | "encoder.submit"
            | "encoder.poll"
            | "encoder.control"
            | "encoder.output_due"
            | "encoder.readiness"
            | "encoder.drain" => {
                return self
                    .encoder()?
                    .attempt
                    .as_mut()
                    .ok_or_else(|| Error::invalid("start an encoder attempt first"))?
                    .call(&method["encoder.".len()..], input);
            }
            _ => return Err(Error::unsupported()),
        }
        json(())
    }
}
