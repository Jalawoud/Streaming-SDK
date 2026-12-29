//! Invoke each typed operation through the registered signed SDK router.
//! The approved graph, host caller identity and operation grants are real.
use super::{
    fixture,
    samples::{ART, ID},
};
use streaming_host_plugins::{
    Database, Error,
    interfaces::{Grant, SessionInterfaces},
    sdk::{
        client::{self as api, hooks},
        encoder::{BitDepth, Chroma, Codec},
        interfaces::{InterfaceError, Method, Services, catalog},
        outcome::Decision,
        session::{Phase, SessionEvent, StreamInfo},
        settings::Values,
    },
};

fn call<I: serde::Serialize, O: serde::de::DeserializeOwned>(
    services: &dyn Services,
    method: Method<I, O>,
    input: I,
) -> Result<O, Error> {
    let report = method.call_reported(services, &input)?;
    assert_eq!(report.decision, Decision::fulfilled());
    Ok(report.result?)
}

pub(super) fn stream_info() -> StreamInfo {
    StreamInfo {
        session_id: 13,
        generation: 42,
        app_id: ID,
        resuming: false,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_bps: 8_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: false,
    }
}

fn callbacks(graph: &SessionInterfaces) -> Result<(), Error> {
    let grants = [
        Grant::method(api::DESCRIBE.method),
        Grant::method(api::INTERPRET.method),
        Grant::method(api::PAGE.method),
        Grant::method(api::PLAN.method),
        Grant::method(api::STREAM.method),
        Grant::method(api::ARTWORK.method),
        Grant::method(api::VALIDATE.method),
        Grant::method(api::EVENT.method),
    ];
    let host = graph.builtin("moonlight", &grants)?;
    let host = &host;
    let descriptor = call(host, api::DESCRIBE.method, ())?;
    assert_eq!(descriptor.listen, [hooks::Stage::BeforeCatalog]);
    assert_eq!(descriptor.settings.unwrap().fields[0].key, "show_name");
    assert_eq!(
        catalog::discover(host).next().unwrap(),
        Err(InterfaceError::Denied)
    );
    let event = hooks::Event {
        request_id: 54,
        stage: hooks::Stage::BeforeCatalog,
        operation: "applist".into(),
        encrypted: true,
        device: None,
        connected: false,
        app_id: None,
        outcome: None,
    };
    assert_eq!(
        call(host, api::EVENT.method, event)?.require,
        [hooks::Requirement::Paired]
    );
    assert!(!call(host, api::VALIDATE.method, Values::default())?);
    assert!(call(
        host,
        api::VALIDATE.method,
        [("show_name".into(), true.into())].into()
    )?);
    let request = api::Request {
        path: "/applist".into(),
        ..Default::default()
    };
    assert!(!call(host, api::INTERPRET.method, request.clone())?.active);
    let profile = call(
        host,
        api::INTERPRET.method,
        api::Request {
            paired: true,
            ..request
        },
    )?;
    assert!(profile.active);
    let app = profile
        .catalog
        .desktop
        .ok_or("missing signed desktop projection")?;
    let page = api::Page {
        entries: vec![app.clone()],
        total: 1,
        ..Default::default()
    };
    let rows = call(host, api::PAGE.method, page)?;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id, rows[0].title.as_str()), (ID, "Remote Studio"));
    let image = |id, offset| call(host, api::ARTWORK.method, api::AssetRequest { id, offset });
    assert_eq!(image(ID, 8)?, &ART[8..]);
    assert!(image(ID + 1, 0)?.is_empty());
    let request = api::Launch {
        app,
        tile: None,
        preferences: Default::default(),
        attributes: Default::default(),
        device: Default::default(),
        requested: api::DisplayMode {
            width: 1280,
            height: 720,
            refresh_millihz: 60_000,
        },
        virtual_display: None,
        hdr: false,
        local_audio: false,
        active: false,
        fields: Default::default(),
        context: Default::default(),
    };
    let plan = call(host, api::PLAN.method, request)?;
    assert!(plan.observe_stream);
    assert_eq!(plan.scale_percent, Some(75));
    let stream = stream_info();
    for (phase, rumble) in [(Phase::Preparing, Some(42)), (Phase::Connected, None)] {
        let update = api::StreamUpdate {
            event: SessionEvent { stream, phase },
            connection: "example".into(),
            channels: vec![],
            negotiated: Default::default(),
            context: Default::default(),
        };
        assert_eq!(
            call(host, api::STREAM.method, update)?.rumble_percent,
            rumble
        );
    }
    fixture::report(
        "PASS signed_client_callbacks paired interpret, validate true and false, event requires pairing, page Remote Studio, artwork offset 8 and unknown ID, plan scale 75, stream rumble 42 only while preparing",
    );
    Ok(())
}

fn signed_catalog(graph: &SessionInterfaces, db: &Database) -> Result<(), Error> {
    let id = "fixture.catalog";
    let grants = [
        Grant::method(catalog::LIST),
        Grant::method(api::PAGE.method),
    ];
    let consumer = fixture::sign(id, &grants)?;
    assert!(graph.run_consumer(db, &consumer, &grants).is_err());
    let approved = fixture::approve(db, id, &grants)?;
    graph.run_consumer(db, &consumer, &grants)?;
    fixture::revoke(db, approved)?;
    assert!(graph.run_consumer(db, &consumer, &grants).is_err());
    fixture::report(
        "PASS signed_catalog discover returned catalog.list and client.page only, artwork denied, consumer refused before approval and after revoke",
    );
    Ok(())
}

pub fn verify(graph: &mut SessionInterfaces, db: &Database) -> Result<(), Error> {
    let id = "fixture.projection";
    let provider = fixture::sign(id, &[])?;
    assert!(
        graph
            .register(&provider, api::INTERFACE, api::MAJOR)
            .is_err()
    );
    let approval = fixture::approve(db, id, &[])?;
    graph.register(&provider, api::INTERFACE, api::MAJOR)?;
    assert_eq!(
        graph.provider_owner(api::INTERFACE, api::MAJOR),
        Some(approval.owner.as_str())
    );
    callbacks(graph)?;
    signed_catalog(graph, db)?;
    fixture::revoke(db, approval)?;
    let grants = [Grant::method(api::PAGE.method)];
    let host = graph.builtin("moonlight", &grants)?;
    assert!(api::PAGE.method.call(&host, &api::Page::default()).is_err());
    Ok(())
}
