"""Compare private launch contracts, log level parsing and synthetic desktop qualification."""
import hashlib
import json

from module_values import qualify, write_evidence
from run import HERE, WINDOWS, build_worker


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    worker = target / ("contract-values.exe" if WINDOWS else "contract-values")
    # The Windows host manager also imports display configuration calls.
    # Leave its log parser out of that worker and its evidence entirely.
    features = "host-api,client-api" if WINDOWS else "host-managers,client-api"
    extra = ("streaming_client_sdk",) if WINDOWS else ("streaming_client_sdk", "streaming_host_plugins")
    libs = build_worker(target, HERE / "contract_values.rs", worker,
                        extra=extra, features=features, lto=WINDOWS)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def verify(result):
    assert result["launch"] == dict(routes=["review-v2", "review-v2/mix/launch", "review-v2/mix/resume"],
                                    keys=["mix", None, None])
    if WINDOWS:
        assert "levels" not in result
    else:
        assert result["levels"] == [0, 1, 2, 3, 4, 5, 6, None, None, None]
    units = [dict(operation=op, sequence=i, data=[0, 0, 1, 101, i])
             for i, op in enumerate(["qualify", "qualify.with"], 1)]
    assert result["desktop"] == dict(units=units, custom=[2], cleanups=2)
    signature = hashlib.sha256(json.dumps(result, sort_keys=True).encode()).hexdigest()
    count = len(result.get("levels", []))
    return f"contracts=2 resolutions=3 levels={count} frames=2 custom=1 cleanups=2 receipt_sha256={signature}"


def evidence(path):
    launch = "contract_values.rs#fn launch("
    log = "contract_values.rs#fn levels("
    desktop = "desktop_values.rs#pub(super) fn run("
    routes = "ContractRef::valid ContractRef::prefix ContractRef::path Feature::matches identifier"
    registered = ("Both Rust SDKs matched launch and resume paths, rejected invalid identifiers "
                  "and checked the exact feature version. The ABI accepted one local key and rejected two.")
    levels = ("The local log parser accepted seven levels and refused three invalid inputs. "
              "The endpoint had no log directory or writer.")
    frames = ("Synthetic CPU capture and an in-process callback encoder returned two checked records. "
              "Only the second frame invoked custom enqueue. Probe and session cleanup both ran.")
    rows = [
        (launch, "abi.application/", "resolve", registered),
        (launch, "rust.base/streaming_host_sdk::launch::", routes, registered),
        (launch, "rust.base/streaming_client_sdk::launch::", routes, registered),
        (desktop, "abi.desktop/", "qualify qualify.with", frames),
        (desktop, "rust.base/streaming_host_services::desktop_session::", "qualify qualify_with", frames),
    ]
    if not WINDOWS:
        rows.extend([
            (log, "abi.logs/", "parse_log_level", levels),
            (log, "rust.base/streaming_host_plugins::", "parse_log_level", levels),
        ])
    write_evidence(path, "contracts", rows)


if __name__ == "__main__":
    qualify("contracts", __doc__, build, verify, evidence)
