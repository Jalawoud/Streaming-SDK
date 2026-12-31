"""Additional wire registries and deployment surfaces beyond public Rust and C symbols.

Keep extractors with their defining tables. A changed grammar or empty table must
be investigated. Never infer a grant from the presence of a name in the source.
"""
import ast
import json
import re

from .abi import ROOT, SOURCES, Entry, code_anchor, code_tokens, literal, source, where


def compact(text):
    return " ".join(text.split())


def matches(path, regex, *, start="", end="", optional=False):
    text = source(path)
    begin = text.index(start)
    stop = text.index(end, begin + len(start)) if end else len(text)
    items = list(re.compile(regex, re.MULTILINE).finditer(text, begin, stop))
    if not items and not optional:
        raise ValueError(f"{path}: expected a nonempty table between {start!r} and {end!r}")
    return items


def record(path, family, name, match, result="", **kw):
    return Entry(family, name, where(path, match.start()), compact(match.group()), result, **kw)


def table(path, family, pattern, *, platform="both", **kw):
    for m in matches(path, pattern, **kw):
        yield record(path, family, m[1], m, platform=platform)


def rust_enum(path, family, name):
    """Read through variant fields, nested tuples, attributes and final commas.

    One variant may occupy several lines and several variants can share a
    line. Comments and strings cannot add or hide operation names.
    """
    text = source(path)
    tokens = iter(code_tokens(text))
    header = [t for t, _ in code_tokens("enum " + name + " {")]
    for token, _ in tokens:
        if token == "enum" and all(next(tokens, (None,))[0] == t for t in header[1:]):
            break
    else:
        raise ValueError(f"{path}: missing enum {name}")

    depth, variant, count = [], [], 0
    closing = {"(": ")", "{": "}", "[": "]"}
    for token, offset in tokens:
        if not depth and token in {",", "}"}:
            if variant:
                key, first = variant[0]
                if not re.fullmatch(r"[A-Za-z_]\w*", key):
                    raise ValueError(f"{path}: unexpected {name} variant {key!r}")
                last, start = variant[-1]
                yield Entry(family, key, where(path, first),
                            compact(text[first:start + len(last)]), "")
                variant.clear()
                count += 1
            if token == "}":
                if not count:
                    raise ValueError(f"{path}: expected a nonempty {name}")
                return
            continue
        if variant or (not depth and token != "#"):
            if variant or token != "[":
                variant.append((token, offset))
        if token in closing:
            depth.append(closing[token])
        elif depth and token == depth[-1]:
            depth.pop()
    raise ValueError(f"{path}: unterminated enum {name}")


def environment():
    """A startup switch represents a transport dependency, never implied consent."""
    for path in sorted((ROOT / "host/src").rglob("*.rs")):
        if "tests" in path.parts:
            continue
        provider = path.relative_to(ROOT).as_posix()
        for m in matches(provider, r'^pub const \w+_ENV: &str = "(STREAMING_\w+)"', optional=True):
            yield record(provider, "worker.environment", m[1], m,
                         platform="windows" if "windows_media" in provider else "both")


def client():
    path = "plugins/src/plugins/packaged.rs"
    for m in matches(path, r'Self::(\w+)\s*=>\s*\("([^"]+)",\s*"([^"]+)",\s*(.*?)\)',
                     start="pub fn layout(self)", end="\n    }"):
        yield record(path, "slot", m[2] + "/1", m, f"{m[1]} selects the {m[3]} binding.")
    yield from table("plugins/src/plugins.rs", "slot", r'^const \w+_CONTRACT: &str = "([^"]+)"')
    yield from table("plugins/src/plugins/local.rs", "slot", r'const CONTRACT: &str = "([^"]+)"')
    path = "plugins/src/plugins/protocol.rs"
    manager = r'^\s*(?:#\[cfg\((.*?)\)\]\s*)?\["([^"]+)"(.*?)\]'
    for m in matches(path, manager, start="fn parse<", end="\n}"):
        count = 1 + m[3].count(",")
        platform = {None: "both", 'any(target_os = "linux", windows)': "both",
                    'any(target_os = "linux", windows, target_os = "macos")': "both",
                    "windows": "windows", 'target_os = "linux"': "linux"}[m[1]]
        yield record(path, "client.manager", f"{m[2]}({count})", m, platform=platform)
    path = "plugins/src/workers.rs"
    for m in matches(path, r'(?:#\[cfg\((.*?)\)\]\s*)?worker!\("([^"]+)"\)'):
        platform = {None: "both", "windows": "windows", 'target_os = "linux"': "linux"}[m[1]]
        yield record(path, "stock.pin", "core." + m[2], m, platform=platform)
    path = "runtime/native/core-builtin/dispatch.rs"
    yield from table(path, "stock.handler", r'"(core\.[^"]+)"', start="fn handler(", end="\n}")
    path = "runtime/native/core-builtin/host.rs"
    for m in matches(path, r'\(\s*"([^"]+)",\s*(\d+),\s*Command::(\w+)', start="const COMMANDS:", end="\n];"):
        yield record(path, "stock.host.command", f"{m[1]}({m[2]})", m, f"Select the {m[3]} command.")
    for path in sorted((ROOT / "runtime/native/core-builtin").glob("*.rs")):
        yield from table(path.relative_to(ROOT).as_posix(), "stock." + path.stem,
                         r"^pub const (\w+): u8 = [^;]+;", optional=True)
    path = "runtime/src/plugins/authority.rs"
    yield from rust_enum(path, "client.scope", "Command")
    path = "runtime/launch-sdk/src/lib.rs"
    yield from table(path, "launch.callback", r"^pub type (\w+) =\s*(?:fn\(|Arc<dyn Fn\()[^;]+;")
    yield from table(path, "launch.field", r"^    pub (\w+): (?:Option<fn|Option<Project|Prepare).*",
                     start="pub struct Module", end="\n}")
    yield from table("runtime/multiseat/src/lib.rs", "slot", r'^\s+contract: "([^"]+)"')
    yield from table("modules/device-output/pointer_output.h", "windows.module",
                     r"^int32_t (\w+)\([^;]+;", platform="windows")
    for path, family, name in (("client/src/participation.rs", "client.hook", "ViewerHooks"),
                               ("host/src/participation.rs", "host.hook", "HostHooks")):
        yield from table(path, family, r"^    pub (\w+): .*", start=f"pub struct {name} ", end="\n}")


def cpp_wire():
    """C++ private transport enums, including optional feature bits."""
    external = ROOT / "runtime/native/external"
    files = {p: "external." + p.stem.removesuffix("_wire") for p in sorted(external.glob("*.h"))}
    files.update({ROOT / f"modules/client/core-vrr/{name}.h": "stock.vrr"
                  for name in ("rpc", "playout_rpc")})
    files[ROOT / "modules/client/core-repair/wire.h"] = "stock.repair"
    for file, prefix in files.items():
        path = file.relative_to(ROOT).as_posix()
        for m in matches(path, r"\benum\s+(?:class\s+)?(\w*)\s*(?::\s*(\w+)\s*)?\{([^}]+)\}",
                         optional=prefix.startswith("external.")):
            family = prefix + "." + (m[1] or m[2] or "flags")
            body = re.sub(r"//[^\n]*|/\*.*?\*/", lambda m: " " * len(m[0]), m[3], flags=re.S)
            for item in re.finditer(r"[^,]+", body):
                value = compact(item[0])
                if not value:
                    continue
                key = value.split("=", 1)[0].strip()
                if not key.isidentifier():
                    raise ValueError(f"{path}: unrecognized wire value {value!r}")
                offset = m.start(3) + item.start() + item[0].index(key)
                yield Entry(family, key, where(path, offset), value, "")


def host():
    for path in ("host/src/session.rs", "host/src/session/processing.rs"):
        yield from table(path, "host.session", r'Hook::new\("([^"]+)"\)')
    yield from table("host/src/client.rs", "host.protocol", r'Operation::new\("([^"]+)"')
    yield from table("host/src/client/routes.rs", "host.protocol", r'Method::new\([^"]+"([^"]+)"\)')
    yield from table("host/src/client/access.rs", "host.device", r'pub const \w+: &str = "([^"]+)"',
                     start="pub mod operations", end="\n}")
    for m in matches("host/src/client/hooks.rs", r'\(\w+,\s*\w+,\s*"([^"]+)"\)'):
        yield record("host/src/client/hooks.rs", "host.guard", f"client.{m[1]}.v1", m)
    for namespace in ("catalog", "display"):
        yield from table(f"host/src/interfaces/{namespace}.rs", "host." + namespace,
                         r'Method::new\([^)]*?,\s*"([^"]+)"\)')
    for path, name in (("host/src/frame_processor.rs", "processor"),
                       ("host/src/interfaces/capture_observer.rs", "capture")):
        yield from table(path, "host." + name, r'pub const OPERATION: &str = "([^"]+)"')
    path = "host/src/privileges.rs"
    yield from table(path, "worker.grant", r'"([^"]+)"', start="let valid = match self.operation.as_str()",
                     end="_ => false")
    yield from table(path, "worker.grant", r'Self::\w+ => "((?:file|network)\.[^"]+)"')
    yield from table("host-plugins/src/permissions.rs", "worker.policy", r'"([\w.]+)"',
                     start="match op.operation.as_str() {", end='_ => return Err("unclassified worker channel')
    yield from table("host/security/src/callbacks.rs", "host.native", r'Self::\w+ => "([^"]+)"',
                     start="fn name(", end="\n    }")
    path = "host/src/state/worker.rs"
    yield from rust_enum(path, "worker.request", "Request")
    yield from rust_enum(path, "worker.reply", "Reply")
    path = "host/src/network/streaming.rs"
    yield from rust_enum(path, "worker.network", "Request")
    yield from table(path, "worker.network", r"^const (\w+): u8 = [^;]+;")
    path = "host/src/encoder/worker.rs"
    yield from table(path, "worker.encoder", r'"([^"]+)"', start="const REQUIRED_OPERATIONS",
                     end="const MEDIA_TIMEOUT")
    yield from table(path, "worker.encoder", r"^pub const (\w+_MINOR): u16 = \d+;")
    for name in ("FrameHeader", "OutputHeader"):
        yield from rust_enum(path, "worker.encoder." + name, name)
    yield from rust_enum("host/src/interfaces/worker/layer.rs", "worker.layer", "Action")
    yield from table("host/src/cpu_processor.rs", "host.cpu", r'pub const OPERATION: &str = "([^"]+)"')
    yield from rust_enum("host-plugins/src/module/cpu_processor.rs", "host.cpu.source", "Source")
    for name in ("Source", "Layout", "Receipt"):
        yield from rust_enum("host/src/session/media_copy.rs", "worker.media." + name, name)
    for name in ("Change<T>", "Reply"):
        yield from rust_enum("host/src/settings/peer.rs", "worker.settings." + name.partition("<")[0], name)
    yield from table("host/src/interfaces/worker.rs", "worker.protocol",
                     r'const \w+: &str = "(streaming\.interfaces\.[^"]+)"')
    path = "host-runtime/crates/core/src/admin/mod.rs"
    for m in matches(path, r'\("(\w+)",\s*(?:p\)\s*if\s*p.starts_with\()?("(/api/plugins/[^"]+)")\)'):
        yield record(path, "host.admin", m[1] + m[3], m)
    yield from rust_enum("groups/src/command.rs", "group.command", "Input")
    yield from rust_enum("groups/src/review.rs", "group.kind", "Kind")
    yield from rust_enum("groups/src/review.rs", "group.schema", "Schema")
    yield from group_methods()
    yield from rust_enum("runtime/src/session/limits.rs", "group.limits.axes", "Axes")
    yield from table("groups/src/broker.rs", "group.service", r"^    fn (\w+)\(",
                     start="impl Services for Connection {", end="\n}")
    yield from table("groups/src/command.rs", "group.operator", r'^\s*\["([^"]+)",[^\]]+\]',
                     start="pub fn command(", end="\n}")
    for path, product in (("runtime/src/lib.rs", "client"), ("host-runtime/src/lib.rs", "host")):
        # A nested verb selects its own deployment and approval path.
        for m in matches(path, r'"([a-z][\w-]+-v\d+)"(?:,\s*"([\w-]+)")?'):
            if m[1].startswith("ui-controller"):
                continue
            family = "group." + product if m[1].startswith("peers-v") else product + ".operator"
            yield record(path, family, m[1] + ("." + m[2] if m[2] else ""), m)
    yield from rust_enum("host/src/session/processing/encoder.rs", "host.capture.status", "CaptureStatus")
    yield from table("groups/src/broker.rs", "group.event", r'^            "(\w+)"[^\n]*=>',
                     start="fn event(", end="\n    }")

def policies():
    yield from table("runtime/src/plugins/authority.rs", "client.grant", r'"([\w.-]+)"',
                     start='let mut callbacks = vec![', end="Ok(Mediator::callbacks(")
    yield from rust_enum("runtime/multiseat/src/policy.rs", "stock.multiseat", "Query")
    yield from rust_enum("plugins/src/viewer.rs", "client.proposal", "Proposal")
    path = "plugins/src/negotiation.rs"
    grants = matches(path, r'#\[serde\(rename = "([^"]+)"\)\]\s*(\w+),',
                     start="pub enum ViewerGrant {", end="\n}")
    if len(grants) != len(list(rust_enum(path, "client.viewer", "ViewerGrant"))):
        raise ValueError("viewer grant lacks a reviewed wire name")
    for m in grants:
        yield record(path, "client.viewer", m[1], m)
    yield from table("runtime/src/lib.rs", "client.controller", r'"(ui-controller[\w-]+)"')
    yield from table("plugins/src/plugins/local.rs", "client.local", r'b.contract [!=]= "([^"]+)"')
    yield from table("host/src/session.rs", "host.session", r'Method::new\([^)]*?,\s*"([^"]+)"\)')
    yield from table("host/src/interfaces/worker/layer.rs", "worker.protocol",
                     r'const \w+: &str = "(streaming\.interface-layer\.[^"]+)"')
    yield from table("host/src/settings/peer.rs", "worker.grant", r'pub const PREFIX: &str = "([^"]+)"')
    yield from table("groups/adapter/include/streaming_peer.h", "group.constant",
                     r"^#define (STREAMING_PEER_\w+) \d+")
    yield from table("client/qt/launcheractions.h", "qt.request", r'submit\("([^"]+)"')
    yield from table("client/qt/streamsettings.h", "qt.policy", r"^inline \w+ (\w+)\([^{]+")
    yield from table("client/qt/sceneprotocol.h", "qt.protocol", r"^inline \w+ (\w+)\([^{]+")
    yield from table("modules/release/build.py", "release", r'yield "([^"]+)",')


def qt(path, prefix):
    # QML properties and invocations are part of the launcher API too. Preserve
    # the class name so unrelated stubs cannot satisfy each other.
    text = source(path)
    if not re.search(r"^\s*(Q_PROPERTY|Q_INVOKABLE|signals:)", text, re.M):
        return
    classes = matches(path, r"^class (\w+)[^{;\n]*:\s*public [\w:]+\s*\{")
    for kind, pattern in (
        ("property", r"^\s*Q_PROPERTY\(\s*[^()]+?(\w+)\s+(?:READ|MEMBER)\b[^)]*\)"),
        ("method", r"^\s*Q_INVOKABLE\s+[\w:<>*&]+\s+(\w+)\s*\([^)]*\)"),
        ("signal", r"^\s*void\s+(\w+)\s*\([^)]*\)\s*;"),
    ):
        items = matches(path, pattern, optional=True)
        if kind != "signal":
            tag = "Q_PROPERTY" if kind == "property" else "Q_INVOKABLE"
            if len(items) != len(matches(path, r"^\s*" + tag + r"\b", optional=True)):
                raise ValueError(f"unparsed {tag} in {path}")
        for m in items:
            owner = next(c for c in reversed(classes) if c.start() < m.start())
            if kind == "signal":
                sections = re.findall(r"^(public|private|protected|signals)(?: slots)?:", text[owner.start():m.start()], re.M)
                if not sections or sections[-1] != "signals":
                    continue
            yield record(path, prefix + "." + owner[1] + "." + kind, m[1], m)


def launcher():
    for path in sorted((ROOT / "client/qt").glob("*.h")):
        yield from qt(path.relative_to(ROOT).as_posix(), "qt")
    if "Tsuki" not in SOURCES:
        return
    root = SOURCES["Tsuki"]
    for glob in ("ui/windows/*.h", "ui/windows/isolated/*.h"):
        for path in sorted(root.glob(glob)):
            yield from qt("Tsuki/" + path.relative_to(root).as_posix(), "tsuki")
    for header, key, name in (("hostbridge", "op", "request"), ("hostbridge", "cmd", "command"),
                              ("workerbridge", "op", "reply")):
        path = f"Tsuki/ui/windows/isolated/{header}.h"
        unique = {}
        for m in matches(path, key + r'\s*==\s*"([^"]+)"'):
            unique.setdefault(m[1], m)
        for token, m in unique.items():
            yield record(path, "tsuki." + name, token, m)
    yield from table("Tsuki/ui/windows/isolated/workerbridge.h", "tsuki.plugin",
                     r'last\s*(?:==|!=)\s*"([^"]+)"', start="Q_INVOKABLE void run(QString action",
                     end="\n  }")
    path = "Tsuki/ui/windows/launcherbroker.h"
    actions = matches(path, r'action\s*==\s*"([^"]+)"', start="void handle(")
    requests = {m[1] for m in matches("client/qt/launcheractions.h", r'submit\("([^"]+)"')}
    if {m[1] for m in actions} != requests:
        raise ValueError(f"launcher action drift: {sorted({m[1] for m in actions} ^ requests)}")
    for m in actions:
        yield record(path, "tsuki.action", m[1], m)
    path = "Tsuki/ui/windows/isolated/calibrationhost.h"
    unique = {}
    for m in matches(path, r'command\s*==\s*"([^"]+)"', start="void handle("):
        unique.setdefault(m[1], m)
    for name, m in unique.items():
        yield record(path, "tsuki.calibration", name, m)


def peers():
    # These are independent C plugins. Check their real exported descriptors
    # against the method branches without executing code from either package.
    for file in sorted((ROOT / "groups/adapter/examples").glob("*.c")):
        path = file.relative_to(ROOT).as_posix()
        descriptors = matches(path, r'TEXT\((\s*"\{(?:\\.|[^"])*"(?:\s*"(?:\\.|[^"])*")*)\)')
        if len(descriptors) != 1:
            raise ValueError(f"expected one inline peer descriptor in {path}")
        obj = json.loads(ast.literal_eval("(" + descriptors[0][1] + ")"))
        methods = matches(path, r'matches\(operation,\s*"([^"]+)"\)')
        by_name = {m[1]: m for m in reversed(methods)}
        if sorted(obj["operations"]) != sorted(by_name):
            raise ValueError(f"example operation drift in {path}")
        for m in by_name.values():
            family = f"{obj['id']}.{obj['major']}.{obj['minor']}"
            yield record(path, family, m[1], m, implementation=where(path, m.start()))


def manifests():
    for project in sorted(SOURCES):
        if project == "Tsuki":
            yield from table("Tsuki/client/src/main.rs", "tsuki.operator", r'"(peers-v\d+)"')
        if project == "Amaterasu":
            directory = "crates/vibeshine-host/src"
            entry = f"{project}/{directory}/main.rs"
            # The linked launcher and the signed entry share the application
            # declaration. Older checkouts still construct it in main.
            if (SOURCES[project] / directory / "application.rs").is_file():
                code_anchor(entry, "mod application;")
                code_anchor(entry, "application::host().run()")
                entry = f"{project}/{directory}/application.rs"
            yield from table(entry, "amaterasu.application",
                             r'^\s*id:\s*"([^"]+)"')
        path = project + "/updates/channels.json"
        modules = json.loads(source(path))["modules"]
        if not modules:
            raise ValueError(f"{path}: empty module list")
        for module in modules:
            name, contract = module["id"], module["contract"]
            targets = sorted(module["targets"])
            if not targets:
                raise ValueError(f"{path}: empty target set for {name}")
            enabled = {os for os in ("linux", "windows") if any(os in t or t == "any" for t in targets)}
            platform = ("both" if len(enabled) == 2 else next(iter(enabled), "other"))
            provider = literal(path, f'"{name}"')
            yield Entry(project.lower() + ".module", name + "@" + contract, provider,
                        ", ".join(targets), f"Select {name} only for the matching update target.",
                        platform=platform)


def contracts():
    """Also watch module coordinates outside the client slot and ABI registries."""
    declarations = {}
    for root in ("modules", "plugins/src", "runtime/src", "client/src", "host/src", "host-plugins/src",
                 "host-runtime/crates", "groups/src", "runtime/native/external"):
        for path in sorted((ROOT / root).rglob("*")):
            if path.suffix not in {".rs", ".h", ".cpp", ".c"} or "test" in path.name:
                continue
            relative = path.relative_to(ROOT)
            if {"target", "examples", "tests", "benches"} & set(relative.parts):
                continue
            path = relative.as_posix()
            text = source(path).split("#[cfg(test)]\nmod tests {")[0]
            for m in re.finditer(r'"([a-z][\w./-]*/\d+)"', text):
                declarations.setdefault(m[1], []).append(where(path, m.start()))
    for name, references in sorted(declarations.items()):
        yield Entry("contract", name, ", ".join(references), name, "")
    yield from table("client/include/stream_provider.h", "contract", r"^// (stream-io/\d+)\.")


def group_methods():
    """Account for independent, typed application-to-group requests."""
    declaration = re.compile(
        r'Method::new\(\s*"streaming\.([\w.\-]+)"\s*,\s*(\d+)\s*,\s*(\d+)'
        r'\s*,\s*"([^"]+)"\s*,?\s*\)'
    )
    for file in sorted((ROOT / "runtime/src").rglob("*.rs")):
        path = file.relative_to(ROOT).as_posix()
        text = source(path)
        if "Method::new" not in text:
            continue
        tokens = {offset for token, offset in code_tokens(text) if token == "Method"}
        for match in declaration.finditer(text):
            if match.start() not in tokens:
                continue
            version = f"{match[2]}.{match[3]}"
            yield record(path, "group." + match[1], match[4], match,
                         f"Invoke streaming.{match[1]} version {version}.")


def wire_entries():
    for extract in (client, cpp_wire, host, policies, environment, launcher, contracts, manifests, peers):
        yield from extract()


def abi_selectors(contracts):
    """Audit additional Rust match arms, reverse calls and generated names.

    Match-arm literals include protocol variants and configuration values as
    well as dispatch methods. Keep them distinct from registered ABI methods.
    Reject additions until the kind has been reviewed, even if a contributor
    forgot to add a public method to the catalog in the first place.
    """
    from .abi import files
    arms = re.compile(r'"([A-Za-z@][\w./:@-]*)"(?=\s*(?:\||=>|if\b[^\n;]*=>))')
    prefixes = re.compile(r'\.(?:starts_with|strip_prefix)\(\s*"([A-Za-z][\w./-]*[./])"')
    # Endpoint implementations also wrap their Peer with protocol-specific
    # helpers. A selector that happens to equal a public method is a separate
    # review where the request travels the other way.
    calls = re.compile(
        r'\.(?:invoke(?:_borrowed|_scoped|_with|_bound)?|send|ack|complete|call|state|'
        r'authorize|cleanup_for|query|service|ask|release|accept|deliver|startup)'
        r'(?:::\s*<[^;{}]+?>)?\(\s*(?:&format!\(\s*)?"([^"\s]+)"'
    )
    names = re.compile(r'format!\(\s*"([A-Za-z{][\w\.\-/{:}]+[./{}][\w\.\-/{:}]*)"')
    for domain, methods in contracts.items():
        known = {x.method for x in methods}
        found = {}
        for path in files(domain):
            body = source(path).split("#[cfg(test)]\nmod tests {")[0]
            for kind, expression in (("selector", arms), ("template", names), ("peer", calls),
                                     ("prefix", prefixes)):
                for m in expression.finditer(body):
                    if kind == "prefix" and any(name.startswith(m[1]) for name in known):
                        # Registered method families and explicit wildcards
                        # already have their end-to-end review in the catalog.
                        continue
                    if kind == "peer" and not m[0].startswith(".invoke") and "." not in m[1]:
                        # Unqualified calls also include local Rust calls and
                        # tests of public methods already in the contract.
                        continue
                    if m[1] in known and kind == "selector":
                        # A session processing publication has the same key
                        # as some local validators. The worker dispatch arm
                        # publishes a callback in the opposite direction.
                        if not re.match(r'"\s*=>\s*add!\s*\(', body[m.end(1):]):
                            continue
                    if kind == "template" and not re.search(r"[./]|^streaming_", m[1]):
                        continue
                    if body[body.rfind("\n", 0, m.start()) + 1:m.start()].lstrip().startswith("//"):
                        continue
                    if kind != "template" or ("peer", m[1]) not in found:
                        if kind == "peer":
                            found.pop(("template", m[1]), None)
                        found[kind, m[1]] = record(path, kind + "." + domain, m[1], m,
                                                   implementation=where(path, m.start()))
        yield from found.values()
