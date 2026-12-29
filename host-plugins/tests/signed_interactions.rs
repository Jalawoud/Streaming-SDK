//! Host-side assertions for a separately built and signed SDK example.
#![cfg(any(target_os = "linux", windows))]
#[path = "signed_interactions/client.rs"]
mod client;
#[path = "signed_interactions/observer.rs"]
mod observer;
#[path = "../../host/examples/signed_interactions/samples.rs"]
mod samples;
#[path = "signed_interactions/session.rs"]
mod session;

#[path = "fixtures/enrollment.rs"]
mod enrollment;
mod fixture {
    pub use super::enrollment::{approve, report, revoke};
    use std::path::Path;
    use streaming_host_plugins::{
        Database, Error, PluginSettings, VerifiedModule, interfaces::Grant,
    };

    pub fn sign(id: &str, required: &[Grant]) -> Result<VerifiedModule, Error> {
        super::enrollment::sign_worker("signed_interactions_worker", id, required, &[])
    }

    pub fn host(root: &Path) -> Result<(), Error> {
        let settings = PluginSettings::new(Database::open(&root.join("approvals.sqlite"))?);
        let mut graph = super::enrollment::graph(&settings)?;
        super::observer::verify(&graph, settings.database())?;
        super::client::verify(&mut graph, settings.database())?;
        super::session::verify(&settings)
    }
}

#[test]
#[ignore = "requires the independent signed_interactions_worker example and native OS isolation"]
fn signed_interactions() -> Result<(), streaming_host_plugins::Error> {
    enrollment::run("signed-interactions", fixture::host)
}
