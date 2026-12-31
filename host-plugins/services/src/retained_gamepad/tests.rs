use super::*;
use std::thread::{self, ThreadId};

struct Probe {
    thread: ThreadId,
    calls: Arc<Mutex<Vec<&'static str>>>,
}
impl Probe {
    fn record(&self, name: &'static str) -> Decision {
        assert_eq!(thread::current().id(), self.thread);
        self.calls.lock().unwrap().push(name);
        Decision::fulfilled()
    }
}
impl Backend for Probe {
    fn attach(&mut self) -> Decision {
        self.record("attach")
    }
    fn apply(&mut self, _: InputEvent) -> Decision {
        self.record("apply")
    }
    fn feedback(&mut self, decision: &mut Decision) -> Vec<GamepadFeedback> {
        *decision = self.record("feedback");
        Vec::new()
    }
    fn park(&mut self) -> Decision {
        self.record("park")
    }
}

#[test]
fn handoff_preserves_thread_and_fences_all_old_routes() {
    let logger = Logger::stderr("test.controller");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let journal = calls.clone();
    let first = Retained::start(&logger, move |_| {
        Ok(Probe {
            thread: thread::current().id(),
            calls: journal,
        })
    })
    .unwrap()
    .attach(&logger);
    let stale = first.clone();
    let event = InputEvent::GamepadArrival { pad: 0 };
    assert_eq!(first.apply(event), Decision::fulfilled());
    let Parked(Some(worker)) = first.park().unwrap() else {
        panic!("healthy worker lost")
    };
    let next = worker.attach(&logger);
    assert!(stale.park().is_none());
    assert_ne!(stale.apply(event), Decision::fulfilled());
    let mut status = Decision::fulfilled();
    assert!(stale.feedback(&mut status).is_empty());
    assert_ne!(status, Decision::fulfilled());
    assert_eq!(next.apply(event), Decision::fulfilled());
    assert!(next.feedback(&mut status).is_empty());
    assert_eq!(status, Decision::fulfilled());
    assert!(matches!(next.park(), Some(Parked(Some(_)))));
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "attach", "apply", "park", "attach", "apply", "feedback", "park"
        ]
    );
}
