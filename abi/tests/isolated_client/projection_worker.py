"""Compare the opt-in C ABI conversions, checking all native calls and shares stay unavailable."""
from functools import partial

import projection_values
from module_values import qualify
from run import HERE, WINDOWS, build_worker


def build(target):
    target = target.resolve()
    target.mkdir(parents=True, exist_ok=True)
    worker = target / ("projection-worker.exe" if WINDOWS else "projection-worker")
    options = dict(LIBAVCODEC_NO_PKG_CONFIG="1", EGL_NO_PKG_CONFIG="1")
    libs = build_worker(target, HERE / "projection_worker.rs", worker,
                        features="host-api,host-values", env=options, lto=True)
    owner, = [f for f in libs["streaming_abi"] if f.suffix == (".dll" if WINDOWS else ".so")]
    return owner.resolve(), worker


def verify(result):
    assert result["excluded"] == 91
    receipt = projection_values.verify({k: v for k, v in result.items() if k != "excluded"})
    return f"{receipt} excluded=91 catalogs=4 peers_retained=0"


if __name__ == "__main__":
    qualify("projection-worker", __doc__, build, verify,
            partial(projection_values.evidence, label="projection-worker"))
