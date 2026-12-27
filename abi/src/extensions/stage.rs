use super::*;
use host::{
    lifecycle::CleanupFailure,
    settings::{Field, Values},
};
use serde_json::Value;
use streaming_host_plugins::stage::{ActiveStage, Failure, Stage};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    id: String,
    title: String,
    #[serde(default)]
    fields: Vec<Field>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    id: String,
    revision: u64,
    values: Values,
}

pub(super) struct Stages {
    active: Option<ActiveStage<Vec<u8>>>,
    stage: Stage<Vec<u8>>,
    pub manager: Manager,
    peer: Option<Peer>,
    last: Option<Value>,
}

fn failure(f: &Failure) -> Value {
    object!({"id":f.id,"decision":f.decision,"violation":f.violation})
}
impl Stages {
    pub fn new(manager: Manager, peer: Option<Peer>) -> Self {
        Self {
            active: None,
            stage: manager.stage(),
            manager,
            peer,
            last: None,
        }
    }
    fn register(&mut self, r: Registration) -> Result<Vec<u8>> {
        let peer = self
            .peer
            .clone()
            .ok_or_else(|| Error::invalid("missing stage peer"))?;
        let name = r.id.clone();
        self.stage
            .register(&r.id, &r.title, r.fields, move |settings, context| {
                let process = peer.clone();
                let close = peer.clone();
                let finish = format!("extensions.close/{name}");
                let method = format!("extensions.process/{name}");
                run_named(
                    &peer,
                    &format!("extensions.open/{name}"),
                    &json(settings)?,
                    context,
                )?;
                context.defer_cleanup(move || {
                    close.invoke(&finish, &[]).map(|_| ()).map_err(|_| {
                        CleanupFailure::new("stage callback could not release its resources")
                    })
                });
                Ok(
                    move |item: &mut Vec<u8>, decision: &mut Decision| -> ProviderResult<()> {
                        let mut reply = process.invoke(&method, item)?;
                        let n = reply
                            .iter()
                            .position(|&b| b == b'\n')
                            .ok_or("missing decision")?;
                        let completion: Completion<std::result::Result<(), ()>> =
                            parse(&reply[..n])?;
                        *decision = completion.decision;
                        completion.result.map_err(|_| "processing failed")?;
                        reply.drain(..=n);
                        *item = reply;
                        Ok(())
                    },
                )
            })
            .map_err(Error::failed)?;
        json(self.manager.snapshot(&r.id).map_err(Error::failed)?)
    }
    fn status(&self) -> Result<Vec<u8>> {
        let active = self
            .active
            .as_ref()
            .ok_or_else(|| Error::invalid("open stage first"))?;
        json(
            object!({"active":active.active().collect::<Vec<_>>(),"skipped":active.skipped().iter().map(failure).collect::<Vec<_>>(),"last":self.last}),
        )
    }
    pub fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "stage.register" => self.register(parse(input)?),
            "stage.save" => {
                let Save {
                    id,
                    revision,
                    values,
                } = parse(input)?;
                json(
                    self.manager
                        .save(&id, revision, values)
                        .map_err(Error::failed)?
                        .snapshot,
                )
            }
            "stage.snapshot" => json(
                self.manager
                    .snapshot(&parse::<String>(input)?)
                    .map_err(Error::failed)?,
            ),
            "stage.open" => {
                self.active = None;
                self.last = None;
                self.active = Some(self.stage.open());
                self.status()
            }
            "stage.status" => self.status(),
            "stage.process" => {
                let stage = self
                    .active
                    .as_mut()
                    .ok_or_else(|| Error::invalid("open stage first"))?;
                let mut data = input.to_vec();
                match stage.process(&mut data) {
                    Ok(decision) => {
                        self.last = Some(object!({"decision":decision}));
                        Ok(data)
                    }
                    Err(err) => {
                        self.last = Some(failure(&err));
                        Err(Error::failed(err))
                    }
                }
            }
            "stage.close" => {
                self.active = None;
                self.last = None;
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
