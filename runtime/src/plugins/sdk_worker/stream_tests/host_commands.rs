//! The worker chooses a bounded action. Stop before the viewer performs I/O.
//! No host address, pairing values or app titles cross either command path.
use super::*;
use crate::plugins::packaged::Slot;
use host::Command::*;

// Independent expectations for every supported spelling and arity.
const COMMANDS: &[(&str, u8, host::Command)] = &[
    ("discover", 0, Discover),
    ("list", 1, List),
    ("list-apps", 1, Apps),
    ("pair", 1, PairPin),
    ("pair", 3, PairPinned),
    ("probe", 1, Probe),
    ("quit", 1, Quit),
    ("resume-status", 1, ResumeStatus),
    ("sleep", 2, Sleep),
    ("test-network", 1, Connectivity),
    ("ui-calibration-v1", 5, Calibration),
    ("ui-calibration-v1", 6, Calibration),
    ("ui-calibration-v1", 7, Calibration),
    ("ui-cover-v1", 2, Cover),
    ("ui-cover-v2", 3, CoverSelected),
    (
        "ui-library-v1",
        1,
        Library {
            header: false,
            metadata: false,
        },
    ),
    (
        "ui-library-v2",
        1,
        Library {
            header: true,
            metadata: false,
        },
    ),
    (
        "ui-library-v3",
        1,
        Library {
            header: true,
            metadata: true,
        },
    ),
    ("ui-operation-v1", 2, Operation),
    ("ui-pair-v1", 1, PairUi),
    ("ui-quit-session-v1", 3, QuitSelected),
    ("ui-quit-session-v1", 5, QuitSelected),
    ("ui-status-v1", 1, Status),
    ("ui-transfer-v1", 2, Transfer),
];

fn stock_role() -> Result<()> {
    assert_eq!(HOST_MODULE.id, "core.host-provider.gamestream");
    let pin = crate::plugins::manager()
        .workers()
        .find(|pin| pin.owner == HOST_MODULE.id)
        .unwrap();
    let descriptor = &pin.module;
    descriptor.check_descriptor()?;
    assert_eq!(descriptor.id, "client.worker.host-provider.gamestream");
    assert_eq!(descriptor.contract, "client-worker/3");
    assert!(descriptor.target.starts_with(std::env::consts::ARCH));
    assert!(descriptor.target.contains(std::env::consts::OS));
    // Tsuki's optional local update fixture sets an explicit temporary pin
    // map and checks the independent process version in its launcher log.
    let selected = pin.selected()?;
    let (source, image): (&str, &[u8]) = match &selected {
        Some((version, image)) => (version, image),
        None => ("bundled", include_bytes!(env!("STREAMING_CORE_IMAGE"))),
    };
    if std::env::var_os("STREAMING_MODULES").is_some() {
        assert_eq!(source, "2.0.0", "expected the signed update fixture");
    } else {
        assert_eq!(source, "bundled");
    }
    let mut artifact = format!("STCORE03\n{}\n", pin.owner).into_bytes();
    let header = artifact.len();
    artifact.extend_from_slice(image);
    assert!(artifact.len() <= descriptor.limit);
    (descriptor.validate)(&artifact)?;
    let other = crate::plugins::manager()
        .workers()
        .find(|pin| pin.owner == SESSION_MODULE.id)
        .unwrap();
    assert!((other.module.validate)(&artifact).is_err());
    assert!((descriptor.validate)(&artifact[..header]).is_err());
    artifact[7] = b'2';
    assert!((descriptor.validate)(&artifact).is_err());
    println!(
        "PASS stock role {} {}@{} target {} accepted {source} image. Session role, empty image and protocol 2 denied.",
        pin.owner, descriptor.id, descriptor.contract, descriptor.target
    );
    Ok(())
}

struct Peers {
    native: Builtin,
    isolated: Builtin,
}

impl Peers {
    fn open() -> Result<Self> {
        let native = Builtin::new(HOST_MODULE.id)?;
        let isolated = Builtin::start_user(HOST_MODULE.id)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        assert!(matches!(isolated.mode, Execution::User(_)));
        Ok(Self { native, isolated })
    }

    fn compare(&mut self, request: &[u8], size: usize) -> Result<Vec<u8>> {
        let reply = self.isolated.request(request, size)?;
        assert_eq!(reply.len(), size);
        assert_eq!(reply, self.native.request(request, size)?);
        Ok(reply)
    }
}

#[test]
#[ignore = "requires SDK User isolation with a bundled or test-updated worker, run serially"]
fn sdk_host_commands_match_native() -> Result<()> {
    stock_role()?;
    let mut indices = std::collections::BTreeSet::new();
    for &(verb, arity, expected) in COMMANDS {
        let mut args = vec![verb];
        args.resize(usize::from(arity) + 1, "opaque");
        let _scope = authority::enter(&args)?;
        let selected = authority::active()?;
        assert_eq!(selected, authority::Command::Host(verb.into()));
        assert!(selected.permits(Slot::Host));
        assert!(!selected.permits(Slot::Session));
        let mut peers = Peers::open()?;
        let request = |count| [&[host::COMMAND, count], verb.as_bytes()].concat();
        let reply = peers.compare(&request(arity), 1)?;
        assert_eq!(host::resolve(verb, arity, &reply), Some(expected));
        assert!(indices.insert(reply[0]));
        assert_eq!(host::resolve("stream", arity, &reply), None);
        assert_eq!(host::resolve(verb, arity + 1, &reply), None);
        let rejected = peers.compare(&request(17), 1)?;
        assert_eq!(rejected, [u8::MAX]);
        assert_eq!(host::resolve(verb, arity, &rejected), None);
        println!(
            "PASS stock.host.command/{verb}({arity}) native and isolated index {} resolved {expected:?}. Altered verb, arity and invalid reply denied.",
            reply[0]
        );
    }
    assert_eq!(indices.len(), 24);
    println!(
        "PASS stock GameStream COMMAND 24 distinct approved name and arity routes matched native. No command executed."
    );
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation with a bundled or test-updated worker, run serially"]
fn sdk_host_activity_matches_native() -> Result<()> {
    use host::{
        ACTION, AUTO, DECLINE, IDLE, LAUNCH, RESUME, RESUME_PAIRED, RUNNING, SELECT, UNCLEAR,
    };
    let _scope = authority::enter(&["stream"])?;
    assert_eq!(authority::active()?, authority::Command::Stream);
    let mut peers = Peers::open()?;
    let mut counts = [0; 5];
    for state in [IDLE, RUNNING, UNCLEAR] {
        for same in [0, 1] {
            for paired in [0, 1] {
                for intent in [AUTO, LAUNCH, RESUME] {
                    let action = if state == IDLE && same == 0 && intent != RESUME {
                        LAUNCH
                    } else if state == RUNNING && same == 1 && intent != LAUNCH {
                        if paired == 1 { RESUME_PAIRED } else { RESUME }
                    } else {
                        DECLINE
                    };
                    let reply = peers.compare(&[ACTION, state, same, paired, intent], 1)?;
                    assert_eq!(reply, [action]);
                    counts[usize::from(action)] += 1;
                }
            }
        }
    }
    assert_eq!(counts, [0, 4, 2, 2, 28]);
    for (input, result) in [
        (&[SELECT, 0, 0][..], host::ABSENT),
        (&[SELECT, 0, 1], 1),
        (&[SELECT, 1, 1], host::AMBIGUOUS),
    ] {
        assert_eq!(peers.compare(input, 4)?, result.to_le_bytes());
    }
    assert!(peers.native.request(&[SELECT, 2], 4).is_err());
    assert!(peers.isolated.request(&[SELECT, 2], 4).is_err());
    assert!(peers.isolated.request(&[SELECT, 1], 4).is_err());
    println!(
        "PASS stock GameStream ACTION native and isolated matched all 36 IDLE RUNNING UNCLEAR and AUTO cases. LAUNCH 4 RESUME 2 RESUME_PAIRED 2 DECLINE 28. SELECT absent, single, ambiguous and terminal invalid flag checked."
    );
    Ok(())
}
