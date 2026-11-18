#!/usr/bin/env python3
"""Record real RPC responses from a Bitcoin Core node, anonymised, as test fixtures.

Run it on the node, as a user that can run `bitcoin-cli`:

    python3 record.py --out bitcoindtop-fixtures [--cli bitcoin-cli] [-- extra bitcoin-cli arguments]

It calls every method on bitcoindtop's allowlist once (read-only, like bitcoindtop itself), then,
before anything is written to disk, replaces whatever could identify the node or its peers:

- IPv4 and IPv6 addresses (except loopback and unspecified ones) by documentation addresses
  (RFC 5737, RFC 3849), keeping ports, and the same input always by the same replacement;
- onion and I2P addresses by made-up ones of the same shape;
- home directories and the log path by /home/satoshi/…, AS numbers by 64512, v2 session ids by
  zeros, and the node's own version by the oldest supported one (31.0.0);
- long lists are cut to a few entries, since the tests need the shape, not the volume;
- the node's configuration and its own numbers are replaced by a typical setup with round numbers
  (`generalise`): which networks and indexes it uses, its connections and peers, uptime, traffic,
  size on disk and address counts. Chain and mempool data, which every node sees, are kept.

`record.py --generalise DIR` applies the last step again to files recorded earlier.

Nothing leaves the node: the files are written to --out for you to look through and copy. Only the
Python standard library is used. Each file holds {"method", "params", "result"} or {..., "error"}.
"""

import argparse
import hashlib
import ipaddress
import json
import re
import subprocess
import sys
from pathlib import Path

# How many entries of a long list or object are kept.
KEEP = 8

ONION_RE = re.compile(r"\b[a-z2-7]{56}\.onion\b")
I2P_RE = re.compile(r"\b[a-z2-7]{52}\.b32\.i2p\b")
IPV4_RE = re.compile(r"\b(?:\d{1,3}\.){3}\d{1,3}\b")
IPV6_BRACKET_RE = re.compile(r"\[([0-9A-Fa-f:.]+)\]")
IPV6_BARE_RE = re.compile(r"^[0-9A-Fa-f:]*:[0-9A-Fa-f:]*$")
HOME_RE = re.compile(r"/home/[^/\s\"]+")


class Anonymiser:
    """Replaces identifying values consistently: the same input always gets the same replacement."""

    def __init__(self):
        self.seen = {}

    def _replace(self, kind, value, make):
        key = (kind, value)
        if key not in self.seen:
            self.seen[key] = make(sum(1 for k in self.seen if k[0] == kind) + 1)
        return self.seen[key]

    def ipv4(self, text):
        try:
            ip = ipaddress.IPv4Address(text)
        except ValueError:
            return text
        if ip.is_loopback or ip.is_unspecified:
            return text
        return self._replace("v4", text, lambda n: f"203.0.113.{n % 250 + 1}")

    def ipv6(self, text):
        try:
            ip = ipaddress.IPv6Address(text)
        except ValueError:
            return text
        if ip.is_loopback or ip.is_unspecified:
            return text
        return self._replace("v6", text, lambda n: f"2001:db8::{n:x}")

    def onion(self, match):
        return self._replace("onion", match.group(0), lambda n: fake_name(n, 56) + ".onion")

    def i2p(self, match):
        return self._replace("i2p", match.group(0), lambda n: fake_name(n, 52) + ".b32.i2p")

    def string(self, text):
        text = ONION_RE.sub(self.onion, text)
        text = I2P_RE.sub(self.i2p, text)
        text = HOME_RE.sub("/home/satoshi", text)
        text = IPV6_BRACKET_RE.sub(lambda m: "[" + self.ipv6(m.group(1)) + "]", text)
        text = IPV4_RE.sub(lambda m: self.ipv4(m.group(0)), text)
        address, slash, prefix = text.partition("/")
        if IPV6_BARE_RE.match(address) and address.count(":") >= 2:
            text = self.ipv6(address) + slash + prefix
        return text

    def value(self, key, value):
        if isinstance(value, dict):
            items = list(value.items())
            if len(items) > KEEP * 4 and all(re.fullmatch(r"[0-9a-f]{64}", k) for k, _ in items):
                items = items[:KEEP]  # a verbose mempool: keep a few transactions
            return {k: self.value(k, v) for k, v in items}
        if isinstance(value, list):
            return [self.value(key, v) for v in value[:KEEP]]
        if key == "mapped_as" and isinstance(value, int):
            return 64512
        if key == "session_id" and isinstance(value, str):
            return "0" * len(value)
        if key == "logpath" and isinstance(value, str):
            return "/home/satoshi/.bitcoin/debug.log"
        if isinstance(value, str):
            return self.string(value)
        return value


def generalise(method, result):
    """Replaces what describes the node's own setup by a typical one, keeping every field's shape."""
    if method == "getnetworkinfo":
        reachable = {"ipv4": True, "ipv6": False, "onion": True, "i2p": False, "cjdns": False}
        for network in result.get("networks", []):
            name = network.get("name")
            network["reachable"] = reachable.get(name, False)
            network["limited"] = not network["reachable"]
            network["proxy"] = "127.0.0.1:9050" if name == "onion" else ""
            network["proxy_randomize_credentials"] = name == "onion"
        result["localaddresses"] = [{"address": fake_name(100, 56) + ".onion", "port": 8333, "score": 4}]
        result.update(connections=10, connections_in=0, connections_out=10, timeoffset=0)
        result["localservices"] = "0000000000000c09"
        result["localservicesnames"] = ["NETWORK", "WITNESS", "NETWORK_LIMITED", "P2P_V2"]
    elif method == "getindexinfo":
        height = max((i.get("best_block_height", 0) for i in result.values()), default=0)
        return {"coinstatsindex": {"synced": True, "best_block_height": height}}
    elif method == "uptime":
        return 86400
    elif method == "getnettotals":
        result.update(totalbytesrecv=1_000_000_000, totalbytessent=500_000_000)
    elif method == "getblockchaininfo":
        result["size_on_disk"] = 800_000_000_000
    elif method == "getaddrmaninfo":
        counts = {"ipv4": (40000, 2000), "ipv6": (8000, 500), "onion": (12000, 1500), "i2p": (0, 0), "cjdns": (0, 0)}
        for name, (new, tried) in counts.items():
            result[name] = {"new": new, "tried": tried, "total": new + tried}
        new, tried = (sum(c[i] for c in counts.values()) for i in (0, 1))
        result["all_networks"] = {"new": new, "tried": tried, "total": new + tried}
    elif method == "getpeerinfo":
        for n, peer in enumerate(result, start=1):
            peer["id"] = n
            if peer.get("network") in ("onion", "i2p") and peer.get("connection_type") != "block-relay-only":
                # Most peers of a typical node are on IPv4; keep the onion block-relay one.
                peer["network"] = "ipv4"
                peer["addr"] = f"198.51.100.{n}:8333" if not peer.get("inbound") else f"198.51.100.{n}:{40000 + n}"
                peer["addrbind"] = f"192.0.2.1:{50000 + n}" if not peer.get("inbound") else "192.0.2.1:8333"
            peer.pop("addrlocal", None)
    return result


def fake_name(n, length):
    """A made-up base32 name of `length` characters, different for each n."""
    alphabet = "abcdefghijklmnopqrstuvwxyz234567"
    digest = hashlib.sha256(f"bitcoindtop-fixture-{n}".encode()).digest() * 4
    return "".join(alphabet[b % 32] for b in digest[:length])


def cli(args, method, *params):
    """Runs bitcoin-cli and returns ("result", value) or ("error", message)."""
    command = [*args, method, *(json.dumps(p) if not isinstance(p, str) else p for p in params)]
    done = subprocess.run(command, capture_output=True, text=True, timeout=300)
    if done.returncode != 0:
        return "error", done.stderr.strip()[:500]
    text = done.stdout.strip()
    try:
        return "result", json.loads(text)
    except json.JSONDecodeError:
        return "result", text


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--out", type=Path, help="directory for the anonymised files")
    parser.add_argument("--generalise", type=Path, metavar="DIR", help="generalise files recorded earlier")
    parser.add_argument("--cli", default="bitcoin-cli", help="the bitcoin-cli to run")
    parser.add_argument("extra", nargs="*", help="extra bitcoin-cli arguments, after --")
    options = parser.parse_args()
    if options.generalise:
        for path in sorted(options.generalise.glob("*.json")):
            record = json.loads(path.read_text())
            if "result" in record:
                record["result"] = generalise(record["method"], record["result"])
                path.write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")
        return 0
    if not options.out:
        parser.error("--out is required")
    base = [options.cli, *options.extra]
    options.out.mkdir(parents=True, exist_ok=True)

    calls = [
        ("getblockchaininfo",),
        ("getnetworkinfo",),
        ("getmempoolinfo",),
        ("getmininginfo",),
        ("getnettotals",),
        ("getpeerinfo",),
        ("getaddrmaninfo",),
        ("listbanned",),
        ("getindexinfo",),
        ("getzmqnotifications",),
        ("getrpcinfo",),
        ("getprivatebroadcastinfo",),
        ("uptime",),
        ("getchaintips",),
        ("getbestblockhash",),
        ("getmempoolfeeratediagram",),
        ("estimatesmartfee", 2),
        ("estimatesmartfee", 6),
        ("estimatesmartfee", 144),
        ("getblocktemplate", {"rules": ["segwit"]}),
    ]
    # Calls are keyed by their JSON form, since some parameters are dictionaries.
    results = {}

    def run(call):
        results[json.dumps(call)] = cli(base, *call)
        return results[json.dumps(call)]

    for call in calls:
        run(call)

    # Calls that need a block from the answers above.
    kind, best = results[json.dumps(("getbestblockhash",))]
    if kind == "result":
        calls += [("getblockheader", best), ("getblock", best, 1)]
        run(("getblockheader", best))
        kind_b, block = run(("getblock", best, 1))
        if kind_b == "result":
            height = block["height"]
            for call in [("getblockhash", height), ("getblockstats", height)]:
                calls.append(call)
                run(call)

    anonymiser = Anonymiser()
    names = {}
    for call in calls:
        kind, value = results[json.dumps(call)]
        method = call[0]
        names[method] = names.get(method, 0) + 1
        name = method if names[method] == 1 else f"{method}-{names[method]}"
        if method == "getnetworkinfo" and kind == "result":
            # The node's own version is a detail of the machine it was recorded on.
            value = {**value, "version": 310000, "subversion": "/Satoshi:31.0.0/"}
        params = [anonymiser.value("", p) for p in call[1:]]
        anonymised = anonymiser.value("", value)
        if kind == "result":
            anonymised = generalise(method, anonymised)
        record = {"method": method, "params": params, kind: anonymised}
        path = options.out / f"{name}.json"
        path.write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")
        status = "ok" if kind == "result" else "error: " + str(value)[:80]
        print(f"{path.name:36} {path.stat().st_size:>8} bytes  {status}")
    print(f"\n{len(calls)} files in {options.out}; replaced {len(anonymiser.seen)} identifying values.")
    print("Look through them before copying, for example: grep -rn 'onion\\|i2p\\|home' " + str(options.out))


if __name__ == "__main__":
    sys.exit(main())
