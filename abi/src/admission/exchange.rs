use super::*;
use host::{
    network::NetworkError,
    rtsp::{RtspRequest, RtspResponse, RtspServer},
};
use services::{PluginNetworkGrants, RtspExchangeCodec, RtspExchangeReply, RtspRefusal};
use std::{
    io::{self, Read},
    net::{IpAddr, SocketAddr},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    bind: SocketAddr,
    peers: Vec<IpAddr>,
    purpose: String,
}
struct Codec {
    peer: Peer,
    failed: Arc<AtomicBool>,
}
impl RtspExchangeCodec for Codec {
    fn open(&mut self, wire: &mut dyn Read) -> io::Result<Option<Vec<u8>>> {
        if self.failed.load(Ordering::Acquire) {
            return Err(io::Error::other("codec unavailable"));
        }
        let mut chunk = [0; 4096];
        let mut total = 0;
        loop {
            let n = wire.read(&mut chunk)?;
            if n == 0 {
                return if total == 0 {
                    Ok(None)
                } else {
                    Err(io::ErrorKind::UnexpectedEof.into())
                };
            }
            total += n;
            if total > 65536 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let out = self
                .peer
                .invoke("admission.open", &chunk[..n])
                .map_err(|_| io::Error::other("host codec could not open envelope"))?;
            if !out.is_empty() {
                return Ok(Some(out));
            }
        }
    }
    fn seal(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        if self.failed.load(Ordering::Acquire) {
            return Err(io::Error::other("exchange callback failed"));
        }
        self.peer
            .invoke("admission.seal", bytes)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| io::Error::other("response sealing failed"))
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Application,
    Capture,
    Encoder,
    Input,
    Audio,
    Display,
    Resource,
    Transport,
}
impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Capture => "capture",
            Self::Encoder => "encoder",
            Self::Input => "input",
            Self::Audio => "audio",
            Self::Display => "display",
            Self::Resource => "resource",
            Self::Transport => "transport",
        }
    }
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Begin {
        stage: Stage,
    },
    Advance {
        stage: Stage,
    },
    SingleUse {
        stage: Stage,
    },
    Retire,
    Assess {
        request: Assessment,
    },
    Reply {
        #[serde(default)]
        headers: Vec<(String, String)>,
        #[serde(default)]
        body: Vec<u8>,
        #[serde(default)]
        after_write: bool,
    },
    Refuse {
        reason: Refusal,
    },
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    Unauthorized,
    Invalid,
    EncryptionRequired,
    IncompatibleProfile,
    LaunchEnded,
    ApplicationUnavailable,
    ApplicationResourceFenced,
    Deadline,
}
fn handle(
    peer: &Peer,
    origin: &Origin,
    addr: SocketAddr,
    request: &RtspRequest,
    mut admission: ManagedTarget,
    deadline: Option<Instant>,
    failed: &Arc<AtomicBool>,
) -> Result<RtspExchangeReply> {
    let mut message = object!({"peer":addr,"method":request.method,"target":request.target,"cseq":request.cseq,
        "headers":request.headers.iter().map(|h|(h.name(),h.value())).collect::<Vec<_>>(),"body":request.body,
        "admission":target(admission.id())});
    let mut attempt: Option<services::ExchangeAttempt> = None;
    for _ in 0..256 {
        let step = parse::<Step>(&peer.invoke("admission.prepare", &json(message)?)?)?;
        let mut scoped = attempt.as_ref().map(|a| a.target());
        let t = scoped.as_mut().unwrap_or(&mut admission);
        let result = match step {
            Step::Begin { stage } => {
                let next = admission.begin_exchange_attempt(stage.name());
                let began = next.is_some();
                if began {
                    attempt = next;
                }
                object!(began)
            }
            Step::Advance { stage } => {
                t.advance_exchange_preparation(stage.name());
                object!(null)
            }
            Step::SingleUse { stage } => {
                t.begin_single_use_preparation(stage.name());
                object!(null)
            }
            Step::Retire => {
                if let Some(a) = attempt.take() {
                    a.retire()
                }
                object!(null)
            }
            Step::Assess { request } => assess(t, origin, request, deadline)?,
            Step::Reply {
                headers,
                body,
                after_write,
            } => {
                let mut response = RtspResponse::ok().with_body(body).map_err(Error::invalid)?;
                for (name, value) in headers {
                    response = response
                        .with_header(&name, &value)
                        .map_err(Error::invalid)?;
                }
                if !after_write {
                    return Ok(RtspExchangeReply::Success(response));
                }
                let peer = peer.clone();
                let failed = failed.clone();
                return Ok(RtspExchangeReply::AfterWrite(
                    response,
                    Box::new(move || {
                        if peer.invoke("admission.written", &[]).is_err() {
                            failed.store(true, Ordering::Release)
                        }
                    }),
                ));
            }
            Step::Refuse { reason } => {
                let failure = match reason {
                    Refusal::Unauthorized => {
                        RtspRefusal::Unauthorized("Host authentication failed")
                    }
                    Refusal::Invalid => RtspRefusal::Invalid("Host validation failed"),
                    Refusal::EncryptionRequired => {
                        RtspRefusal::EncryptionRequired("Host requires encryption")
                    }
                    Refusal::IncompatibleProfile => {
                        RtspRefusal::IncompatibleProfile("Incompatible stream profile")
                    }
                    Refusal::LaunchEnded => RtspRefusal::LaunchEnded,
                    Refusal::ApplicationUnavailable => RtspRefusal::ApplicationUnavailable,
                    Refusal::ApplicationResourceFenced => RtspRefusal::ApplicationResourceFenced,
                    Refusal::Deadline => deadline
                        .and_then(RtspRefusal::preparation_deadline)
                        .ok_or_else(|| Error::invalid("deadline has not elapsed"))?,
                };
                let peer = peer.clone();
                let failed = failed.clone();
                return Ok(RtspExchangeReply::Refusal {
                    failure,
                    on_authorized: Box::new(move |a| {
                        if json(action(a))
                            .and_then(|b| peer.invoke("admission.authorized", &b))
                            .is_err()
                        {
                            failed.store(true, Ordering::Release);
                        }
                    }),
                });
            }
        };
        message = object!({"result":result,"pending":admission.exchange_is_pending()});
    }
    Err(Error::failed("too many preparation steps"))
}

fn failure(error: NetworkError) -> Result<Vec<u8>> {
    match error {
        NetworkError::Denied { reason, audit_id } => {
            json(object!({"status":"denied","reason":reason,"audit_id":audit_id}))
        }
        NetworkError::Io { source, audit_id } => {
            json(object!({"status":"io","kind":format!("{:?}",source.kind()),"audit_id":audit_id}))
        }
    }
}
impl Admission {
    pub(super) fn exchange(&mut self, method: &str, _input: &[u8]) -> Result<Vec<u8>> {
        let p = self
            .peer
            .as_ref()
            .ok_or_else(|| Error::invalid("trusted peer required"))?;
        match method {
            "exchange.close" => json(self.listener.take().is_some()),
            "exchange.listen" => {
                if self.listener.is_some() {
                    return Err(Error::invalid("already listening"));
                }
                let plugin = self
                    .origin
                    .plugin
                    .as_ref()
                    .ok_or_else(|| Error::invalid("host-bound plugin identity required"))?;
                let grant: Grant = parse(&p.invoke("admission.grants", &json(plugin)?)?)?;
                let mut grants = PluginNetworkGrants::default();
                grants.allow_rtsp(grant.bind, grant.peers);
                let purpose = Purpose::new(&grant.purpose).map_err(Error::invalid)?;
                let server = match self
                    .host
                    .plugin_network(plugin, grants)
                    .serve_governed_rtsp(grant.bind, &purpose)
                {
                    Ok(server) => server,
                    Err(e) => return failure(e),
                };
                let local = server.local_addr();
                self.listener = Some(server);
                json(object!({"status":"listening","local":local}))
            }
            "exchange.serve" => {
                let server = self
                    .listener
                    .as_ref()
                    .ok_or_else(|| Error::invalid("listener required"))?;
                let failed = Arc::new(AtomicBool::new(false));
                let callback_failed = Arc::new(AtomicBool::new(false));
                let result = server.serve_exchange(
                    |addr| {
                        let codec = Codec {
                            peer: p.clone(),
                            failed: failed.clone(),
                        };
                        if json(addr)
                            .and_then(|b| p.invoke("admission.begin", &b))
                            .is_err()
                        {
                            failed.store(true, Ordering::Release);
                        }
                        Ok(Box::new(codec))
                    },
                    |addr, r, t| {
                        Ok(
                            handle(p, &self.origin, addr, r, t, self.deadline, &callback_failed)
                                .unwrap_or_else(|_| {
                                    // A callback failure cannot authorize a refusal or emit a successful packet.
                                    failed.store(true, Ordering::Release);
                                    RtspExchangeReply::Success(RtspResponse::ok())
                                }),
                        )
                    },
                );
                match result {
                    Ok(served) => json(
                        object!({"status":if served{"served"}else{"idle"},"callback_failed":callback_failed.load(Ordering::Acquire)}),
                    ),
                    Err(e) => failure(e),
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}
