#!/usr/bin/env python3
"""Record a sample of a Bitcoin Core node's debug.log, anonymised, as test fixtures.

Run it on the node, next to record.py, as the user that will run bitcoindtop:

    python3 record_log.py --log PATH/TO/debug.log --out bitcoindtop-log.txt

It only reads the log. It first says whether that user can read it and how the file and its
directory are shared, so the README can explain the permissions bitcoindtop needs;
that report is printed, never written. Then it keeps, from the end of the log backwards:

- for each kind of line the Events screen looks for (warnings and errors, new tips, reorganisations,
  stale tips, misbehaving and banned peers, Tor and I2P, startup and shutdown, pruning, disk space),
  the last few lines that look like it, chosen by broad keywords so unknown wordings come along too;
- a few other lines, which must match nothing.

Before anything is written, it replaces whatever could identify the node or its peers, as record.py
does (addresses by documentation ones, onion and I2P names by made-up ones, the same input always by
the same replacement), and also: every absolute path by one under /home/satoshi/.bitcoin, keeping
the file name; the node's version and peers' Core versions by 31.0.0; AS numbers by 64512; bare
IPv6 addresses in the text. Look through the output before copying it. Only the Python standard
library is used.
"""

import argparse
import collections
import grp
import os
import pwd
import re
import stat
import sys
from pathlib import Path

# record.py sits beside this script; found there even when Python runs isolated (-I).
sys.path.insert(0, str(Path(__file__).resolve().parent))
from record import Anonymiser  # noqa: E402

# How many lines of each kind, and of other lines, are kept.
PER_KIND = 12
OTHERS = 40
# How much of the end of the log is looked at.
TAIL_BYTES = 64 * 1024 * 1024
# Lines longer than this are cut, as bitcoindtop cuts them.
LINE_BYTES = 16 * 1024

# Broad keywords for each kind of line, case-insensitive. Deliberately wider than bitcoindtop's
# patterns, so the patterns can be checked against near misses too.
KINDS = {
    "warning-error": r"\[warning\]|\[error\]|\bwarning\b|\berror\b",
    "new-tip": r"UpdateTip|new best",
    "reorg": r"reorg|disconnect ?tip|disconnectblock|rewind|invalidat",
    "stale-tip": r"stale tip|extra outbound",
    "misbehaviour-ban": r"misbehav|discourag|\bban|punish",
    "tor": r"\btor\b|torcontrol|onion",
    "i2p": r"\bi2p\b|\bsam\b",
    "startup": r"Bitcoin Core version|init message|Loading|Loaded|Verifying|Done loading|Starting|Opened|Using data directory|Config file",
    "shutdown": r"Shutdown|shutting down|Interrupting|Stopping",
    "prune": r"prune|pruning",
    "disk": r"disk space|free space|low on disk",
    "flush": r"flush|chainstate",
}
KIND_RE = {kind: re.compile(pattern, re.IGNORECASE) for kind, pattern in KINDS.items()}

# An absolute path; not a user agent such as /Satoshi:31.0.0/, whose name ends at a colon.
ABS_PATH_RE = re.compile(r"(?<![\w.:/])/(?:[^\s\"'/:]+/)*([^\s\"'/:]+)(?![:\w])")
# A Tor service id or an I2P name without its suffix, as Tor's control port messages print them.
SERVICE_ID_RE = re.compile(r"\b(?:[a-z2-7]{56}|[a-z2-7]{52})\b(?!\.)")
VERSION_RE = re.compile(r"(Bitcoin Core version v?)\d+\.\d+(?:\.\d+)?(?:[-\w.]*)")
SATOSHI_RE = re.compile(r"(Satoshi:)\d+\.\d+(?:\.\d+)?")
AS_RE = re.compile(r"\bAS\d+\b")
# A bare IPv6 address in running text: hex groups with at least one letter or "::", so times are left.
BARE_IPV6_RE = re.compile(r"(?<![\w:.])(?:[0-9A-Fa-f]{0,4}:){2,7}[0-9A-Fa-f]{0,4}(?![\w:])")


def permissions(log):
    """Prints who can read `log` and its directory, and whether this user can."""
    user = pwd.getpwuid(os.getuid()).pw_name
    groups = sorted({grp.getgrgid(g).gr_name for g in os.getgroups()})
    print(f"running as {user}, in groups: {', '.join(groups)}")
    for path in (log.parent, log):
        try:
            info = path.stat()
        except OSError as error:
            print(f"{path.name or path}: cannot stat ({error.strerror})")
            continue
        owner = pwd.getpwuid(info.st_uid).pw_name
        group = grp.getgrgid(info.st_gid).gr_name
        print(f"{'directory' if path == log.parent else 'log file '}: {stat.filemode(info.st_mode)} owner {owner} group {group}")
    print(f"this user can read the log: {'yes' if os.access(log, os.R_OK) else 'no'}")


def anonymise(anonymiser, line):
    """`line` with whatever could identify the node or its peers replaced."""
    line = VERSION_RE.sub(r"\g<1>31.0.0", line)
    line = SATOSHI_RE.sub(r"\g<1>31.0.0", line)
    line = AS_RE.sub("AS64512", line)
    line = ABS_PATH_RE.sub(lambda m: "/home/satoshi/.bitcoin/" + m.group(1), line)
    line = anonymiser.string(line)
    line = SERVICE_ID_RE.sub(lambda m: service_id(anonymiser, m.group(0)), line)

    def bare(match):
        text = match.group(0)
        if "::" not in text and not re.search(r"[A-Fa-f]", text):
            return text
        return anonymiser.ipv6(text)

    return BARE_IPV6_RE.sub(bare, line)


def service_id(anonymiser, name):
    """The made-up name that `name` gets with its suffix, without the suffix."""
    if len(name) == 56:
        return anonymiser.string(name + ".onion").removesuffix(".onion")
    return anonymiser.string(name + ".b32.i2p").removesuffix(".b32.i2p")


def tail_lines(log):
    """The last TAIL_BYTES of `log` as lines, the first (likely partial) one dropped when cut."""
    with open(log, "rb") as file:
        size = file.seek(0, os.SEEK_END)
        start = max(0, size - TAIL_BYTES)
        file.seek(start)
        data = file.read()
    lines = data.split(b"\n")
    if start > 0 and lines:
        lines = lines[1:]
    return [line[:LINE_BYTES].decode("utf-8", "replace") for line in lines if line.strip()]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--log", type=Path, required=True, help="the node's debug.log")
    parser.add_argument("--out", type=Path, required=True, help="where to write the anonymised sample")
    options = parser.parse_args()
    permissions(options.log)
    if not os.access(options.log, os.R_OK):
        print("cannot read the log as this user; nothing written", file=sys.stderr)
        return 1
    lines = tail_lines(options.log)
    kept = collections.OrderedDict()
    counts = collections.Counter()
    others = 0
    for index in range(len(lines) - 1, -1, -1):
        line = lines[index]
        kinds = [kind for kind, pattern in KIND_RE.items() if pattern.search(line)]
        if kinds:
            wanted = [kind for kind in kinds if counts[kind] < PER_KIND]
            if wanted:
                kept[index] = line
                counts.update(wanted)
        elif others < OTHERS and index % 97 == 0:
            kept[index] = line
            others += 1
    anonymiser = Anonymiser()
    sample = [anonymise(anonymiser, kept[index]) for index in sorted(kept)]
    options.out.write_text("\n".join(sample) + "\n")
    print(f"\n{len(sample)} lines written to {options.out} from the last {len(lines)} lines of the log")
    for kind in KINDS:
        print(f"  {kind:18} {counts[kind]:>3}")
    print(f"  {'other':18} {others:>3}")
    print("Look through it before copying, for example: grep -n -i 'onion\\|i2p\\|home\\|/' " + str(options.out))
    return 0


if __name__ == "__main__":
    sys.exit(main())
