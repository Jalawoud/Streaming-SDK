"""Summarize checked ABI results without recording caller input or returned data."""


def category(expected):
    """Mirror Scenario.run's comparison, including weak or empty expectations."""
    if expected is bool:
        return "boolean-type"
    if expected is int:
        return "positive-clock"
    if callable(expected):
        return "predicate"
    if isinstance(expected, tuple):
        return "header-and-bytes" if expected[1] else "header-only"
    if isinstance(expected, bytes):
        return "exact-bytes" if expected else "empty"
    if expected is None:
        return "null"
    if isinstance(expected, bool):
        return "true" if expected else "false"
    if isinstance(expected, (int, float)):
        return "exact-number" if expected else "zero"
    if isinstance(expected, dict):
        if expected.keys() == {"Err"}:
            return "expected-refusal"
        if expected.keys() == {"Ok"}:
            return "success-" + category(expected["Ok"])
        if expected.keys() == {"disposition"}:
            return "completion-only"
    if isinstance(expected, (dict, list, str)):
        kind = {dict: "object", list: "array", str: "string"}[type(expected)]
        return ("exact-" if expected else "empty-") + kind
    raise ValueError(f"unclassified expected ABI result type {type(expected).__name__}")


def record(path, scenario, contract_name):
    # Called after the entire trace is checked and the consumer exits cleanly.
    # This is a language conformance record. It cannot establish isolation.
    with path.open("a", encoding="utf-8") as output:
        for event, index in sorted(scenario.call_events.items()):
            method = scenario.calls[index]
            file, line = scenario.locations[index]
            if index in scenario.failures:
                kind = "error-" + scenario.expected[event][1].decode("ascii")
            else:
                kind = category(scenario.expected[event - 1][1])
            print(scenario.domain, contract_name(method), f"{file}:{line}", kind,
                  file=output, sep="\t")
