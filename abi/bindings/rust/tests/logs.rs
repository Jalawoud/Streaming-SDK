#![cfg(feature = "json")]

use serde_json::{Value, json};
use std::{
    fs, io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use streaming_sdk::logs::{self, LogStore};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("sdk-log-test-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn writer_is_shared_and_visitors_can_borrow_caller_state() {
    let dir = Fixture::new();
    let database = dir.0.join("service.db");
    let store = LogStore::for_database(&database).unwrap();
    assert_eq!(
        store.directory().unwrap(),
        logs::log_directory(&database).unwrap()
    );
    let level = logs::parse_log_level(&json!("warning")).unwrap();
    store.set_minimum_level(7, level).unwrap();
    let other = store.clone();
    std::thread::spawn(move || {
        other.set_minimum_level(6, 2).unwrap();
        let log = other.logger("screen").unwrap();
        log.log("Info", "filtered").unwrap();
        log.log("Warn", "first").unwrap();
        log.record(&json!({"operation":"screen","action":"UseFallback","reason":"No display","audit_id":91})).unwrap();
        other.flush().unwrap();
    }).join().unwrap();
    let status = store.status().unwrap();
    assert!(status.is_writer && status.healthy);
    assert_eq!(status.dropped, 0);
    let mut records = Vec::new();
    store
        .visit(|record| {
            records.push(record);
            Ok(())
        })
        .unwrap();
    assert_eq!(records, store.snapshot().unwrap());
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].plugin, "screen");
    assert_eq!(records[0].message, "first");
    assert_eq!(records[1].audit_id, Some(91));
    let mut last = Vec::new();
    let mut nested = Vec::new();
    store
        .visit_reverse(|record| {
            last.push(record);
            store.visit(|entry| {
                nested.push(entry);
                Ok(())
            })?;
            Ok(false)
        })
        .unwrap();
    assert_eq!(last, records[1..]);
    assert_eq!(nested, records);
    let err = store
        .visit(|_| Err(io::Error::from(io::ErrorKind::WouldBlock)))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert!(store.visit_reverse(|_| panic!("visitor")).is_err());
    store.visit(|_| Ok(())).unwrap();
    assert!(store.logger("invalid\nowner").is_err());
}

#[test]
fn factory_callback_follows_process_registration_lifetime() {
    let existing = logs::diagnostic_logger("before").unwrap();
    let events = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let seen = events.clone();
    let guard = logs::set_diagnostic_factory(move |owner, diagnostic| {
        if diagnostic["message"] == "dropped" {
            return Err(streaming_sdk::Error::new(2, "unavailable sink"));
        }
        seen.lock()
            .unwrap()
            .push((owner.to_owned(), diagnostic.clone()));
        Ok(())
    })
    .unwrap();
    // The previously selected logger keeps its destination.
    existing.info("pre-existing").unwrap();
    assert!(events.lock().unwrap().is_empty());
    let logger = logs::diagnostic_logger("host").unwrap();
    assert!(logger.info("dropped").is_err());
    let worker = logger.clone();
    std::thread::spawn(move || worker.log("Info", "ready").unwrap())
        .join()
        .unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        [("host".into(), json!({"level":"Info","message":"ready"}))]
    );
    logger
        .log_warning("No hardware", "Device busy", "Using software")
        .unwrap();
    assert_eq!(events.lock().unwrap()[1].1["operation"], "feature.warning");
    guard.close().unwrap();
    assert_eq!(Arc::strong_count(&events), 1);
    assert!(logger.log("Info", "closed").is_err());
}
