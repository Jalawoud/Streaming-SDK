"""Use the canonical SDK parsers, including the Clang Windows/non-Windows split."""
from collections import defaultdict
from dataclasses import dataclass
from functools import cache
import json
import os
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
SOURCES = {}
sys.path.insert(0, str(ROOT / "abi/tools"))
import catalog
import inventory
import native_inventory


@dataclass(frozen=True)
class Entry:
    family: str
    name: str
    declaration: str
    signature: str
    observation: str
    implementation: str = ""
    routes: str = ""
    platform: str = "both"
    strategy: str = ""

    @property
    def key(self):
        return f"{self.family}/{self.name}"


@cache
def source(path):
    project, _, rel = path.partition("/")
    return ((SOURCES[project] / rel) if project in SOURCES else ROOT / path).read_text(encoding="utf-8")


def where(path, offset):
    return f"{path}:{source(path).count(chr(10), 0, offset) + 1}"


def literal(path, value):
    i = source(path).find(value)
    if i < 0:
        raise ValueError(f"{path}: missing reviewed source anchor {value!r}")
    return where(path, i)


# Match fragments of C, C++ and Rust source by token. A quoted operation
# selects that complete literal, while a function name found only in a string
# or comment is insufficient. Keep the original offsets for diagnostics.
_CODE = re.compile(
    r'//[^\n]*|/\*[\s\S]*?\*/'
    r'|(?:br|r)(?P<hash>#{0,255})"[\s\S]*?"(?P=hash)'
    r'|R"(?P<tag>[\w]{0,16})\([\s\S]*?\)(?P=tag)"'
    r'|"(?:\\[\s\S]|[^"\\])*"|\'(?:\\.|[^\'\\\n])\''
    r'|\w+|::|->|=>|==|!=|<=|>=|&&|\|\||\S'
)


def code_tokens(text):
    for match in _CODE.finditer(text):
        if not match[0].startswith(("//", "/*")):
            yield match[0], match.start()


@cache
def token_index(path):
    index = defaultdict(list)
    tokens = []
    for word, offset in code_tokens(source(path)):
        index[word].append((len(tokens), offset))
        tokens.append(word)
    return tokens, index


def code_anchor(path, value):
    if Path(path).suffix not in {".rs", ".c", ".cpp", ".h", ".hpp"}:
        return literal(path, value)
    tokens, index = token_index(path)
    query = [token for token, _ in code_tokens(value)]
    if query:
        for start, offset in index.get(query[0], ()):
            if tokens[start:start + len(query)] == query:
                return where(path, offset)
    raise ValueError(f"{path}: missing reviewed source anchor {value!r}")


@cache
def files(domain):
    """Collect implementation files, excluding the endpoint's test modules."""
    if domain == "bridge":
        return ["abi/src/lib.rs"]
    paths = [ROOT / f"abi/src/{domain}.rs", *sorted((ROOT / f"abi/src/{domain}").rglob("*.rs"))]
    return [p.relative_to(ROOT).as_posix() for p in paths if p.is_file()
            and "tests" not in p.parts and not p.stem.startswith(("test", "fixture"))]


@cache
def dispatch(domain, method):
    """Resolve the method selector, including forwarded prefixes and shared handlers."""
    if method == "@close":
        return code_anchor("abi/src/lib.rs", "fn streaming_close_v1")
    if method == "@open" and domain == "bridge":
        return code_anchor("abi/src/lib.rs", '"bridge" => Ok(Box::new(Bridge(')
    if method == "@share.host.video.encoder":
        return code_anchor("abi/src/codecs.rs", "ModuleGrant::share")
    if domain == "clipboard" and method in {"read", "write"}:
        return code_anchor("abi/src/clipboard.rs", f'"clipboard.{method}"')
    for container, prefix in (("broker", "service."), ("packages", "session.service.")):
        if domain == container and method.startswith(prefix) and method != "service.default":
            wrapper = "abi/src/packages/sessions.rs" if domain == "packages" else "abi/src/broker.rs"
            return code_anchor(wrapper, '"service."') + " > " + dispatch(
                "interfaces", method.removeprefix(prefix))
    if method == "@open":
        for path in files(domain):
            tokens, by_token = token_index(path)
            for i, offset in by_token.get("fn", ()):
                if tokens[i + 1:i + 3] == ["open", "("]:
                    return where(path, offset)
        raise ValueError(f"missing ABI open handler for {domain}")
    name = method.removeprefix("@share.").removesuffix("*")
    if domain == "network" and name.endswith("."):
        name = name[:-1]
    # Prefer literal dispatch arms to diagnostic strings and arguments.
    candidates = []
    for path in files(domain):
        tokens, by_token = token_index(path)
        tests = source(path).find("#[cfg(test)]\nmod tests {")
        for i, offset in by_token.get(f'"{name}"', ()):
            if tests >= 0 and offset >= tests:
                continue
            tail = tokens[i + 1:i + 5]
            arm = (tail and tail[0] in {"=>", "|", "if"}) or (
                tail[:1] == [","] and tail[2:] == [")", "=>"])
            candidates.append((0 if arm else 1, where(path, offset)))
    if candidates:
        return min(candidates, key=lambda pair: pair[0])[1]
    for prefix in reversed(list(re.finditer(r"[./]", name))):
        start, end = name[:prefix.end()], name[prefix.end():]
        head = next((p for p in files(domain) if f'"{start}"' in token_index(p)[1]), None)
        tail = next((p for p in files(domain) if f'"{end}"' in token_index(p)[1]), None)
        if head and tail:
            return code_anchor(head, f'"{start}"') + " > " + code_anchor(tail, f'"{end}"')
    raise ValueError(f"{domain}.{method}: no source selector, review the dispatch path")


def endpoint_gates(text):
    """Read the live endpoint invocation, including multiline Cargo conditions."""
    words = [token for token, _ in code_tokens(text)]
    starts = [i for i, token in enumerate(words)
              if token == "endpoints" and words[i + 1:i + 3] == ["!", "("]]
    if len(starts) != 1:
        raise ValueError("expected one ABI endpoint registration")
    offset = starts[0] + 3
    gates = {"bridge": "all"}
    while offset < len(words):
        if words[offset:offset + 2] == [")", ";"]:
            return gates
        condition = "all"
        if words[offset:offset + 4] == ["#", "[", "cfg", "("]:
            start = offset + 4
            end = words.index("]", start)
            if end <= start + 1 or words[end - 1] != ")":
                raise ValueError("invalid ABI endpoint condition")
            condition = "".join(words[start:end - 1]).replace("=", " = ").replace(",", ", ")
            offset = end + 1
        if offset >= len(words) or not re.fullmatch(r"[a-z_]\w*", words[offset]):
            raise ValueError("expected ABI endpoint name")
        name = words[offset]
        if name in gates:
            raise ValueError(f"duplicate ABI endpoint {name}")
        gates[name] = condition
        offset += 1
        if words[offset:offset + 1] == [","]:
            offset += 1
        elif words[offset:offset + 1] != [")"]:
            raise ValueError(f"expected comma after ABI endpoint {name}")
    raise ValueError("unterminated ABI endpoint registration")


# Exact value-only subsets. Every other operation must still require its owner.
VALUE_PROFILES = {
    "client": ("client", "client-values", {"@open", "mode", "presentation", "session_action", "version"}),
    "logs": ("host-managers", "host-log-values", {"@open", "parse_log_level"}),
}


def role_table(domain, methods, records):
    """Match build.rs declaration order and check the standalone value roles."""
    table = {}
    owner, _, shared = VALUE_PROFILES.get(domain, (None, None, set()))
    for location, (method, role) in records:
        if method in table or role not in inventory.CATALOG_ROLES:
            raise ValueError(f"{location}: duplicate or unknown role")
        if owner:
            expected = "shared" if method in shared else owner
            if role != expected:
                raise ValueError(f"{location}: {domain}.{method} must have role {expected}")
        elif role == "client":
            raise ValueError(f"{location}: unexpected player role in {domain}")
        table[method] = role
    if list(table) != list(methods) or not shared <= table.keys():
        raise ValueError(f"incomplete or reordered ABI role table {domain}.tsv")
    return table


def registration(contracts):
    """Check that linked endpoints and split-role tables match catalog ownership."""
    gates = endpoint_gates(source("abi/src/lib.rs"))
    if set(gates) != contracts.keys():
        raise ValueError(f"registered endpoint drift: {sorted(set(gates) ^ contracts.keys())}")
    roles = {}
    for path in catalog.tables(ROOT / "abi/contracts/roles"):
        if path.stem not in contracts:
            raise ValueError(f"unknown ABI role table {path.name}")
        code_anchor("abi/build.rs", f'role_contract("{path.stem}")')
        code_anchor("abi/src/lib.rs", f'({path.stem}) => {{ include_str!(concat!(env!("OUT_DIR"), "/{path.name}"))')
        methods = (row.method for row in contracts[path.stem])
        roles[path.stem] = role_table(path.stem, methods, catalog.rows(path, 2))
    for role in sorted({role for table in roles.values() for role in table.values()}):
        value = "true" if role == "shared" else f'cfg!(feature = "{role}")'
        code_anchor("abi/build.rs", f'"{role}" => {value}')
    for domain, (owner, profile, _) in VALUE_PROFILES.items():
        if domain not in roles or gates[domain] != f'any(feature = "{owner}", feature = "{profile}")':
            raise ValueError(f"{domain} requires separate {owner} and {profile} roles")
        code_anchor("abi/src/lib.rs", f'({domain}) => {{ #[cfg_attr(not(feature = "{owner}"), '
                    f'path = "{domain}/values.rs")] mod {domain};')
        code_anchor(f"abi/src/{domain}/values.rs", f'#[cfg(not(feature = "{owner}"))] pub fn open(')
    code_anchor("abi/src/viewer.rs", f'#[cfg({gates["client"]})] "runtime.version" =>')
    code_anchor("abi/src/constants.rs", f'#[cfg({gates["client"]})] values!('
                'out, "streaming_client_runtime", crate::client, RUNTIME_VERSION')
    return gates, roles


def abi_entries(contracts):
    gates, roles = registration(contracts)
    for domain, entries in contracts.items():
        stem = f"abi/contracts/{domain}.tsv"
        for i, row in enumerate(entries, 1):
            role = gates[domain]
            if domain in roles:
                role += ", role " + roles[domain][row.method]
            if domain == "viewer" and row.method == "runtime.version":
                role += ", requires " + gates["client"]
            yield Entry("abi." + domain, row.method, f"{stem}:{i}",
                        f"{row.request} -> {row.reply} [{role}]", row.description,
                        dispatch(domain, row.method), f"{domain}.{row.method}")
        yield Entry("abi." + domain, "@close", literal("abi/include/streaming.h", "streaming_close_v1("),
                    f"handle -> released [{gates[domain]}]", f"Release the {domain} endpoint on its owner thread.",
                    dispatch(domain, "@close"), f"{domain}.@close")


def native_entries():
    offsets, constants = {}, {}
    _, exports, found, common = native_inventory.scan_headers(os.environ.get("CLANG", "clang"),
                                                              locations=offsets, constants=constants)
    # Clang reports a byte offset and the headers can contain UTF-8 comments.
    locations = {}
    for item, offset in offsets.items():
        line = (ROOT / item.header).read_bytes().count(b"\n", 0, offset) + 1
        locations[item.header, item.symbol, item.signature] = f"{item.header}:{line}"
    for item in native_inventory.check(found, exports):
        symbol, header = item["symbol"], item["header"]
        location = locations[header, symbol, item["signature"]]
        yield Entry("native." + item["group"], symbol, location,
                    item["signature"], item["note"], routes=",".join(item["routes"]),
                    platform=item["platform"], strategy=item["strategy"])
    for item, platform in sorted(common.items()):
        yield Entry("abi-c." + item.group, item.symbol, locations[item.header, item.symbol, item.signature],
                    item.signature, "", platform=platform)
    for (header, name), offset in sorted(constants.items()):
        raw = (ROOT / header).read_bytes()
        line = raw.count(b"\n", 0, offset) + 1
        value = re.split(r"[,}\n]", raw[offset:offset+180].decode(errors="replace"), 1)[0].strip()
        yield Entry("enum." + Path(header).stem, name, f"{header}:{line}", value, "")
    # Numeric flags defined by the preprocessor do not appear as EnumConstantDecl.
    # The peer header is already audited by its own explicit constant registry.
    for header in sorted(native_inventory.public_headers(ROOT)):
        if header == "groups/adapter/include/streaming_peer.h":
            continue
        for m in re.finditer(r"^#define\s+([A-Z]\w+)[ \t]+((?:U?INT\d+_C\()?\(?\d[^\n]*)",
                             source(header), re.MULTILINE):
            yield Entry("macro." + Path(header).stem, m[1], where(header, m.start()),
                        " ".join(m[2].split()), "")


def rust_entries(contracts, inventories):
    """Track parity obligations, including platform-specific type supplements."""
    base, _ = catalog.read_parity(contracts, True)
    supplements = catalog.target_mappings(contracts, True)
    values = catalog.value_mappings(contracts, True)
    spans = defaultdict(set)
    if inventories:
        catalog.check_inventory(inventories, base, contracts, supplements, values)
        for filename in inventories:
            data = json.loads(filename.read_bytes())
            for record in data["operations"] + data["values"]:
                if record["file"] and record["begin"]:
                    triple = data["crates"][record["crate"]]["target"]
                    symbol = record.get("operation", record.get("symbol"))
                    spans[catalog.platform(triple), symbol].add(f'{record["file"]}:{record["begin"]}')
    types = {
        folder.name: catalog.read_mapping_files(contracts, True, catalog.tables(folder))[0]
        for folder in sorted((ROOT / "abi/parity/types").iterdir()) if folder.is_dir()
    }
    for family, tables in (("rust", {"base": base, **supplements}), ("value", values),
                           ("type", types)):
        for platform, table in sorted(tables.items()):
            baseline = platform in {"base", "public"}
            for (crate, name), mapping in sorted(table.items()):
                locations = sorted(spans["linux" if baseline else platform, name])
                path = Path(mapping.location.split(":")[0]).relative_to(ROOT)
                line = mapping.location.rsplit(":", 1)[1]
                reference = f"{path.as_posix()}:{line}"
                trace = mapping.route.split(".", 1)
                yield Entry(f"{family}.{platform}", name, ", ".join(locations) or reference,
                            f"{crate} {mapping.strategy}", mapping.notes,
                            f"{reference} > {dispatch(*trace)}", mapping.route,
                            "both" if baseline else platform, mapping.strategy)
