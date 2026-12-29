"""Export links from passed assertions to the sandbox matrix's operation IDs."""
import csv
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent


def observations(result):
    rows = {}

    def record(anchor, effect, *groups, outcome="verified", role="client"):
        file, token = anchor.split("#")
        assert token in (ROOT / file).read_text(encoding="utf-8")
        for prefix, names in groups:
            for name in names.split():
                key = prefix + name
                assert key not in rows, key
                rows[key] = ("abi/tests/isolated_client/" + anchor, effect, outcome, role)

    def methods(domain, names):
        return "abi." + domain + "/", names

    def rust(crate, names):
        return "rust.base/streaming_" + crate + "::", names

    def protocol(function, effect, names):
        record(f"protocol.rs#fn {function}(",
               "Synthetic host protocol values only. " + effect,
               rust("host_sdk::client", names), role="protocol")

    record("host_values.rs#fn console(",
           "Two complete inert console and seat package formats passed and both truncated "
           "forms failed. Six decoded seat pacing fields matched their expected values.",
           methods("console", "seat.pacing.decode seat.validate web.validate"),
           rust("host_seat_helpers::policy::PacingPolicy", "decode"), role="host")
    record("host_values.rs#fn reporting(",
           "The embedded reporting registry matched all owner codes, summaries and classes. "
           "Unknown codes, malformed driver IDs and duplicate requirements were rejected.",
           methods("reporting", "reason.all"),
           rust("host_network_reporting::registry::ReasonCode", "as_str summary classification from_code"),
           rust("host_sdk::drivers::DriverDependency", "new valid_id valid_list"), role="host")
    record("host_values.rs#fn admission(",
           "Two private mock admission targets reported request and session with different serials, "
           "policy version 7 and the expected virtual display name. No driver was probed.",
           methods("admission", "target policy driver.name"),
           rust("host_services", "ManagedTarget::id TargetId::kind TargetId::serial drivers::name"),
           role="host")
    record("host_values.rs#fn security(",
           "A local policy projected four synthetic access floors at three declared levels. "
           "An unknown rule failed. The process received no operations or resource grants.",
           ("selector.security/", "ordinary user_only admin root_only"), role="host")

    record("public.c#void fixture_public(",
           "A C peer verified ABI v1, rejected a wrong version and an unknown endpoint, saw BUSY "
           "on reentry and recovered exact binary data after a reported FAILED and handled PANIC. "
           "The owner checked all six numeric status codes and the peer verified its release.",
           ("abi-c.functions/streaming_", "abi_version open_v1 call_v1"),
           ("enum.streaming/STREAMING_", "ABI_V1 INVALID UNSUPPORTED FAILED PANIC BUSY OK"),
           role="protocol")

    protocol("discovery",
             "Matching by action, ID, alias and UUID selected the same button and only one "
             "visible launcher. Idle and occupied discovery returned different game IDs and states.",
             """controls::SessionBindings::button controls::SessionBindings::by_id
                controls::SessionBindings::by_uuid controls::SessionBindings::launchers
                controls::SessionBindings::reserved_title projection::Discovery::ordinary""")
    protocol("policy",
             "Two settings combinations satisfied all four rules. Missing fields, incorrect types "
             "and insufficient bits failed. A launch guard matched its exact operation, app and stage. "
             "All 16 hook names and their nine check-capable stages matched.",
             """access::DevicePolicy::permits hooks::Guard::applies hooks::Stage::accepts_checks
                hooks::Stage::hook""")
    protocol("route",
             "Template, method and overlap checks resolved two path captures. Three byte ranges "
             "resolved and two missed. Binary, text and JSON replies matched exact bytes. "
             "Truncated request JSON failed. No network request was made.",
             """http::ByteRange::resolve http::Response::json http::Response::new http::Response::text
                routes::ActionRequest::json routes::Source::overlaps routes::Source::parameters
                routes::Source::path routes::Source::valid_template""")
    protocol("launch",
             "Four agreement types accepted and rejected known attributes. Control lanes, nominal "
             "60 fps, 1440 by 810 scaling, gamepad families and two adjustment kinds matched.",
             """launch::Agreement::key launch::Agreement::matches launch::ControlDelivery::lane
                launch::DisplayMode::fps launch::DisplayMode::scaled launch::GamepadMode::family
                routes::Adjustment::kind""")
    protocol("packets",
             "Two datagrams crossing sequence wrap encoded exact times, flags and lengths in 30 bytes. "
             "Partial, unordered or inconsistent observations failed.",
             "routes::FrameSent::encode_datagrams")

    vectors = "worker.rs#fn vectors("
    record("catalog.rs#pub(super) fn run(",
           "The metadata-only libraries ABI and Rust helpers matched versioned descriptors, "
           "fractional launch classification, 59940 millihertz rate window, schema defaults, "
           "built-in tile bytes and four permission sets. Provider settings and dispatch were refused.",
           methods("libraries", "apollo.descriptor apollo.detect apollo.grants apollo.is_uuid "
                   "apollo.parse_mode apollo.rules apollo.schema apollo.special apollo.tile_png remote.descriptor"),
           rust("host_apollo", """
               catalog::special catalog::tile_png detect is_uuid launch::Pacing::rules
               launch::parse_mode permissions::Grants::allows permissions::Grants::catalog
               permissions::Grants::view schema
           """))
    record("catalog.rs#pub(super) fn run(",
           "The remote-session ABI and Rust helpers matched the seven legacy UUIDs, detected a reserved "
           "title and counted one or two leading controls for synthetic catalog entries.",
           methods("libraries", "remote.leading_controls remote.legacy_session_uuids remote.reserved_title"),
           rust("host_remote_sessions", "Catalog::leading_controls legacy_session_uuids reserved_title"))
    record("verify.py#def constants(",
           "Each projected value matched the owner, the platform inventory and the embedded SDK prefix lookup.",
           ("value.public/", " ".join(result["constants"])))
    record("inputs.rs#pub(super) fn run(",
           "Client and host maps matched their bundled snapshots including A and right Control. "
           "Only fallback data was read. No host validator grant was attached.",
           methods("keymap", "bundled_client bundled_keys client keys vk"),
           rust("client_input", "bundled_client managed::vk managed::vk_override"),
           ("value.public/", "streaming_host_input::managed::KEYS"))
    record("inputs.rs#pub(super) fn run(",
           "The bundled policy toggled mouse mode on release and preserved the complete stereo "
           "sample bytes. An incomplete stereo pair was rejected.",
           methods("keymap", "policy.button policy.controller policy.disconnect policy.prepare "
                              "policy.shortcut policy.waveform policy.wheel"),
           rust("client_input::policy", "button controller disconnect prepare shortcut waveform wheel"))
    record(vectors, "Both SDL revisions, button and axis conversion, the encoded controller body "
           "and a silent motor request matched the exact published byte vectors.",
           methods("keymap", "policy.motors sdl.model sdl.moonlight sdl.moonlight_body"),
           rust("client_input::policy", "motors"),
           rust("input::sdl", "SdlGamepad::moonlight SdlGamepad::moonlight_body "
                "SdlModel::from_sdl2 SdlModel::from_sdl3"))
    record("worker.rs#fn messages(",
           "The negotiated message accepted 72 bytes, rejected 73 and expired after renegotiation failed.",
           methods("negotiation", "message.belongs message.accepts"),
           rust("client_plugins::negotiation::Message", "belongs accepts"))
    record("worker.rs#fn messages(",
           "Synthetic UTF-8 text passed the paste predicate. Embedded NUL and malformed bytes failed. "
           "No clipboard was opened.", methods("players", "redirection.allows_paste"),
           rust("redirection::client", "allows_paste"))

    record(vectors,
           "Menu validation, 64-bit timing fields and default and parsed six-byte layouts matched their vectors.",
           methods("viewer", "actions.valid timing.contract timing.layout timing.layout.parse timing.snapshot"),
           ("contract/", "presentation-timing/1 stats-layout/1"),
           rust("client_sdk", "actions::MenuRef::valid timing_feed::StatsLayout::parse "
                "timing_feed::StatsLayout::renderer_bytes"))
    plugins = """
        Links::all Links::identifies Links::required Links::valid Pin::new Plan::depends_on
        Plan::resolve Plugin::links Plugin::validate StatusRef::new github::canonical
        github::release_redirect matches unique
    """
    record("host_resolver.rs#pub(super) fn check(",
           "The viewer ABI and separately compiled host SDK resolver matched the same metadata, "
           "version constraints, dependency plan, pin and redirect vectors. No requests were sent.",
           methods("viewer", "plugins.canonical plugins.dependencies plugins.inspect plugins.links "
                   "plugins.matches plugins.pin plugins.release_redirect plugins.resolve plugins.status "
                   "plugins.unique plugins.validate"),
           rust("client_sdk::plugins", plugins), rust("host_sdk::plugins", plugins))

    manifest = "catalog config effective platform preference relationships valid_id validate"
    record(vectors,
           "The local manifest, settings, platform and relationship results matched exact published outputs.",
           methods("repository", " ".join("manifest." + key for key in manifest.split())),
           ("selector.repository/", manifest),
           rust("client_plugins::plugins::manifest", """
               Catalog::validate Manifest::conflicting_preference Manifest::platform_detail
               Manifest::validate Manifest::validate_config effective_config relationship_detail valid_id
           """))
    record(vectors, "Face button conversion, private ID validation, selection flags and key claim "
           "matched the bundled vectors.",
           methods("repository", "face.apply paths.valid_id selection.accept slot.key_claim"),
           rust("client_plugins", "storage::valid_id plugins::FaceMap::parse "
                "plugins::Selection::accept plugins::packaged::key_claim"))
    record("repository.rs#fn signed_faces(",
           "An independent signed table matched the Rust parser through the local map endpoint "
           "on all 16 masks. Altered payloads and signatures failed, as did requests for "
           "repository or store access. Unrelated high and low bits survived.",
           methods("repository", "map"), rust("client_plugins::plugins::FaceMap", "apply"))
    record("repository.rs#fn signed_faces(",
           "Releasing the pinned table prevented a subsequent map on that handle. "
           "A separately released luma table also refused reuse.",
           methods("repository", "release"))
    record("repository.rs#pub(super) fn run(",
           "An empty managed profile and an explicit grayscale request selected different results. "
           "The filter layout, support and sharing matched this target and no profile was created.",
           methods("repository", "face.supported selection.resolve slot.layout"),
           rust("client_plugins::plugins", """
                Selection::for_request Selection::resolve store::State::selected stream_supports_face_maps
                packaged::Slot::can_support packaged::Slot::from_contract packaged::Slot::is_extra
                packaged::Slot::layout packaged::Slot::sharing
           """))
    record("worker.rs#fn constants(",
           "Every projected media slot name matched the linked Rust interface name.",
           rust("client_plugins::plugins::packaged::Slot", "interface"))
    record("repository.rs#pub(super) fn run(",
           "All 256 eight-bit and 1024 ten-bit values matched the offline signed artifact and both "
           "expanded tables in both the local snapshot and the manager. Invalid length and calls after release failed.",
           methods("repository", "luma8 luma10 table"),
           rust("client_plugins::plugins::LumaLut", "map_luma video_table"))
    metrics = ("add_severity capture_correlate interval_error interval_miss loss_fraction publish_score "
               "remove_severity severity severity_met")
    record(vectors, "Capture offsets, interval thresholds, rolling losses and published scores matched "
           "the timing vectors, including adjacent pass and miss boundaries.",
           methods("native", metrics), ("native.helpers/streaming_", metrics))
    record(vectors, "Zero metadata classified as generated in the viewer ABI.",
           methods("native", "generated"), rust("client_plugins::native::FrameMeta", "generated"))
    lookup = "find_api find_image image setting supported"
    record("native.rs#pub(super) fn run(",
           "Four callback views matched three registered resource tables. Invalid size, "
           "index, backend and use after the borrow failed. All addresses stayed in the fixture.",
           methods("native", lookup), ("native.helpers/streaming_", lookup))
    record("fixture.c#int fixture_pacing(",
           "A complete policy exposed its callbacks and 98 of 100 eligible presentations. "
           "A shortened policy omitted optional callbacks and a smaller prefix failed compatibility. "
           "Zero and original frame tags produced distinct generated classifications.",
           ("native.helpers/streaming_", """
               generated pacing_compatible pacing_effective_plan pacing_has_apply_setting
               pacing_has_capture_window pacing_has_comparison pacing_has_detail pacing_has_intended_interval
               pacing_has_proposal pacing_has_recovery pacing_has_repaint_stats pacing_has_timed_ready
               pacing_has_timed_slot pacing_score
           """))

    record("records.rs#pub(super) fn run(",
           "Three complete shards yielded exactly 484 bytes. Two critical shards expired at 1400 us "
           "with a missing tail and no view remained after the callback.",
           methods("transport", "video.expire_borrowed video.push_borrowed"),
           rust("compat::video::Receiver", "expire first push"))
    record(vectors,
           "Controller, feedback, FEC, negotiation, Foundation reassembly, frame copy and packet map "
           "results matched the transport vectors.",
           rust("compat", """
               controller::HapticsPcm::decode controller::attributes controller::binding
               controller::feedback controller::input controller::microphone controller::slot
               controller::status fec::recover fec::repair ffi::FrameView::copy
               foundation::Receiver::push offer::Request::announce offer::Request::scm
               offer::Request::select offer::attribute video::Frame::valid_map
           """))
    record("transport.c#void fixture_controller(",
           "The C API emitted exact controller envelopes and refused malformed feedback and small output.",
           ("native.functions/vs_controller_", "attributes binding feedback opus status"))
    record("transport.c#unsigned fixture_receive(",
           "The C receiver emitted one synchronous 484-byte frame with a checked packet map and "
           "the PyroWave offer negotiated records framing.",
           ("native.functions/vs_", "pyrowave_announce receiver_create receiver_destroy receiver_push"),
           ("native.callback_types/", "VsFrameCallback"), rust("compat::ffi::Video", "push"))
    record("transport.c#unsigned fixture_receive(",
           "The C header values matched explicit wire constants. Only records framing was delivered "
           "to the C receiver.",
           ("enum.packets/STREAMING_PYRO_", "LOST MAX_PACKETS RECORD_START SKIP_FRAME"),
           ("enum.stream_compat/VS_", "COMPLETE FOUNDATION HDR HDR_ACTIVE HELIOS INDEPENDENT LEGACY "
            "LENGTH_PREFIXED LOST LZ4 RECORDS RECORD_START STANDARD TEN_BIT YUV444"))
    return rows


def write(path, result):
    rows = observations(result)
    with path.open("w", encoding="utf-8", newline="") as stream:
        out = csv.writer(stream, delimiter="\t", lineterminator="\n")
        out.writerow(("operation", "mode", "test", "marker", "effect", "outcome"))
        for name, (anchor, effect, outcome, role) in sorted(rows.items()):
            for mode, label in (("t", "trusted"), ("w", "isolated")):
                out.writerow((name, mode, anchor, f"{label} {role} ok", effect, outcome))
    print("client evidence", "operations=" + str(len(rows)), flush=True)
