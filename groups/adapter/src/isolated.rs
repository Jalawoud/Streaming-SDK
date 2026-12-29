//! Only the worker executable and its test fixture can open an image by
//! path or consult the worker's private connection.
use crate::{
    image,
    services::state_error,
    unit::{Image, Scope, Unit},
};
use std::{path::PathBuf, rc::Rc};
use streaming_host_sdk::{
    interfaces::{InterfaceError as Error, Services, worker::CallId},
    logging::Logger,
    privileges::{EffectiveGrants, FileAction, Level, WORKER_INTERFACE, WORKER_MAJOR},
    state::{StateStore, worker},
};

struct Isolated(EffectiveGrants);

fn private() -> Result<&'static worker::StateConnection<worker::PrivateChannel>, Error> {
    worker::private().map_err(state_error)
}

impl Scope for Isolated {
    fn active(&self) -> bool {
        CallId::current().is_some()
    }

    fn allows(&self, api: &str, major: u16, operation: &str) -> bool {
        self.0.allows(api, major, operation)
    }

    fn services(&self) -> Result<&dyn Services, Error> {
        Ok(private()?)
    }

    fn local_calls(&self) -> bool {
        // All members of an approved trust unit share one principal.
        true
    }

    fn file(&self, alias: &str) -> Result<Vec<u8>, Error> {
        let grant = FileAction::Read.operation(alias)?;
        if !self.allows(&grant.interface, grant.major, &grant.operation) {
            return Err(Error::Denied);
        }
        private()?.read_file(alias).map_err(state_error)
    }

    fn state(&self) -> Result<&dyn StateStore, Error> {
        if !self.allows(WORKER_INTERFACE, WORKER_MAJOR, "state") {
            return Err(Error::Denied);
        }
        Ok(private()?)
    }
}

impl Unit {
    pub fn load(
        paths: &[PathBuf],
        grants: EffectiveGrants,
        logger: Logger,
    ) -> Result<Rc<Self>, Error> {
        if !(1..=8).contains(&paths.len())
            || grants.level() != Level::User
            || (paths.len() > 1 && grants.operations().iter().any(|op| op.is_private_storage()))
        {
            return Err(Error::Denied);
        }
        let images = paths
            .iter()
            .map(|path| {
                let (library, query) = image::load(path)?;
                // SAFETY: each factory belongs to the staged image. Keep it
                // resident through query, instance calls and final close.
                unsafe { Image::query(query, library) }
            })
            .collect::<Result<_, _>>()?;
        Self::open(images, Isolated(grants), logger)
    }
}
