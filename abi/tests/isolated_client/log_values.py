"""Compare severity parsing through the embedded host logs ABI without opening a database."""
from module_values import qualify, standalone, write_evidence


def build(target):
    return standalone(target, "host-log-values", "log_values.rs", "log-values")


def verify(result):
    assert result == {"excluded": 18, "levels": [0, 1, 2, 3, 4, 5, 6, None, None, None]}
    return "levels=7 rejected=3 excluded=18 stores=0"


def evidence(path):
    write_evidence(path, "log-values", [
        ("log_values.rs#fn levels(", "abi.logs/", "parse_log_level",
         "Seven named, numeric and numeric string inputs mapped to levels zero through six. "
         "Three invalid inputs were refused. The standalone log parser rejected every storage method and service export."),
    ])


if __name__ == "__main__":
    qualify("log-values", __doc__, build, verify, evidence)
