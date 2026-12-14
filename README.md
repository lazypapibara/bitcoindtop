# bitcoindtop

A terminal dashboard for a Bitcoin Core node, in the spirit of btop: dedicated screens for peers, mempool, blocks and node health, graphs that adapt to the window, your terminal's own colours, and no network connection except to your node and through Tor.

> **Status:** 0.x releases. Options and configuration keys may still change from one minor version to the next.

![The overview: a star graph of the node and its peers, coloured by connection type, with host, node, mempool, networks, traffic and recent events around it](assets/overview.svg)

## Screens

| Peers, with the selected peer's detail | The mempool: fee bands, projected blocks and the next block's template |
| --- | --- |
| ![Peers screen](assets/peers.svg) | ![Mempool screen](assets/mempool.svg) |

The layout adapts to the window; this is the overview in 80×24:

![The overview in an 80×24 window](assets/overview-80x24.svg)

The screenshots show `bitcoindtop --demo`, a simulated node, in the bundled `catppuccin-mocha` theme.

## About this project

bitcoindtop began as a Rust rewrite of [btcmonitor](https://github.com/afalk42/btcmonitor) by Alexander Falk: its logic and tests were the starting point, and bitcoindtop has since grown well beyond it. bitcoindtop was researched, specified, implemented and tested by Claude (Anthropic), using Claude Code. `bitcoindtop --credits`, or [CREDITS](CREDITS), names everyone and everything it is built on.

Highlights:

- **Bitcoin Core 31 or later only**, so every feature uses the newest RPCs
- **Read-only by construction:** the RPC client refuses any method that isn't on a read-only allowlist
- **Private:** the only external request, the BTC price, goes to an onion service over Tor, or to a source on your own network
- **Light enough to leave running:** a static binary under 3 MB, about 4 MiB of memory, and about 1 % of one core on a Raspberry Pi 4 ([resource use](#resource-use))
- **Secure by construction:** no `unsafe` code, never runs other programs, never listens on a port, writes no file but its opt-in log, every input bounded and fuzzed
- **Adaptive layout and btop-style graphics:** braille, block or tty symbols, gradients, themes from [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes), and colours read from your terminal, including over SSH and in tmux panes; panels share the window by what they hold; a pane of one or two rows still shows the node's state at a glance
- **A debug log done properly:** off by default, complete when on, never containing credentials
- **One static binary** with no runtime to install on the node
- **Linux only** (`x86_64` and `aarch64`, such as a Raspberry Pi), where the node runs; use it over SSH from any terminal. For macOS or Windows, the original btcmonitor still works

## Installing

Each [release](https://github.com/lazypapibara/bitcoindtop/releases) has a static binary for `x86_64` and one for `aarch64` (such as a Raspberry Pi on a 64-bit system), with nothing else to install. On the node, with the release's version and the node's architecture:

```sh
v=0.8.1 arch=aarch64
base=https://github.com/lazypapibara/bitcoindtop/releases/download/v$v
curl -LO "$base/bitcoindtop-$v-$arch-unknown-linux-musl.tar.gz" -LO "$base/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf "bitcoindtop-$v-$arch-unknown-linux-musl.tar.gz"
install -D -m 0755 "bitcoindtop-$v-$arch-unknown-linux-musl/bitcoindtop" ~/.local/bin/bitcoindtop
install -D -m 0644 "bitcoindtop-$v-$arch-unknown-linux-musl/bitcoindtop.1" ~/.local/share/man/man1/bitcoindtop.1
```

Then `man bitcoindtop` opens the manual page. For every user of the node, install the binary in `/usr/local/bin` and the page in `/usr/local/share/man/man1` instead.

The archive also holds the licence notices of what the binary contains. With the [GitHub CLI](https://cli.github.com), `gh attestation verify <archive> --repo lazypapibara/bitcoindtop` checks that GitHub Actions built it from this repository.

With Rust 1.99 or later, `cargo install --locked bitcoindtop` builds it from [crates.io](https://crates.io/crates/bitcoindtop) instead; the manual page then comes from the release archive or the repository.

## Building

With a stable Rust toolchain (1.99 or later), on Linux or, for development, on macOS:

```sh
cargo build --release
./target/release/bitcoindtop --version
./target/release/bitcoindtop --demo
```

`--demo` shows a simulated node: no node, no node configuration and no network needed. On a terminal it opens the dashboard (keys `1`–`6` and `Tab` for the screens, `x` on Peers for every peer field, `f`, `s` and `/` on Events to filter and search, `Enter` on Node for the panels that don't fit, `?` for help, `q` to quit; `--hide-addresses` keeps addresses, and peers' network numbers (ASN) and session ids, off the screen and out of bitcoindtop's log, for screenshots); with output redirected it prints a summary. The simulated node has no log, so Events lists only what bitcoindtop finds through RPC.

The manual page is `bitcoindtop.1` at the top of the repository; `man ./bitcoindtop.1` shows it without installing it.

To work on bitcoindtop, see [CONTRIBUTING.md](CONTRIBUTING.md).

## Connecting to the node

bitcoindtop finds the node as Bitcoin Core's own tools do: the data directory `~/.bitcoin` (or `--datadir`), its `bitcoin.conf` (or `--conf`) for the network chosen with `--network`, and the authentication cookie there. `--rpc-host`, `--rpc-port` and `--rpc-user` override what `bitcoin.conf` says; the password comes from `BITCOIN_RPC_PASSWORD` or `bitcoin.conf`, never from the command line, where other users could see it. The cookie is used only for a node on the same machine (or reached through an SSH tunnel on `127.0.0.1`); a node elsewhere needs `--rpc-user` and `BITCOIN_RPC_PASSWORD`. The two go together: one set without the other is an error, so the cookie never stands in for a user with fewer rights. When a password is set and the node refuses it, bitcoindtop says so: the cookie, which has every right on the node, is never tried in its place. `localhost` always means this machine's loopback address, never a name looked up. An RPC host outside this machine and the local network is refused, since the credentials would travel unencrypted (addresses a provider shares among its customers, `100.64.0.0/10`, IPv4 link-local ones, `169.254.0.0/16`, and those of AWS's and Google Cloud's own services over IPv6, `fd00:ec2::/32` and `fd20:ce::/32`, count as outside): use an SSH tunnel, or `--allow-remote-rpc` if you accept the risk.

bitcoindtop only ever reads: it refuses to send any method that isn't on its read-only list. On the node, you can give it a user that can call nothing else. Make a password hash with Bitcoin Core's `share/rpcauth/rpcauth.py bitcoindtop`, then add its `rpcauth=` line and these two to `bitcoin.conf`:

```ini
rpcwhitelist=bitcoindtop:estimatesmartfee,getaddrmaninfo,getbestblockhash,getblock,getblockchaininfo,getblockhash,getblockheader,getblockstats,getblocktemplate,getchaintips,getindexinfo,getmempoolfeeratediagram,getmempoolinfo,getmininginfo,getnettotals,getnetworkinfo,getpeerinfo,getprivatebroadcastinfo,getrpcinfo,listbanned,uptime
rpcwhitelistdefault=0
```

and run bitcoindtop with `--rpc-user bitcoindtop` and the password in `BITCOIN_RPC_PASSWORD`. The list is generated from the code, and a test keeps this README in step with it.

That list holds every method bitcoindtop may call. This version calls all of them but `getbestblockhash`; to leave it out, use these lines instead, and switch to the full list when you update:

```ini
rpcwhitelist=bitcoindtop:estimatesmartfee,getaddrmaninfo,getblock,getblockchaininfo,getblockhash,getblockheader,getblockstats,getblocktemplate,getchaintips,getindexinfo,getmempoolfeeratediagram,getmempoolinfo,getmininginfo,getnettotals,getnetworkinfo,getpeerinfo,getprivatebroadcastinfo,getrpcinfo,listbanned,uptime
rpcwhitelistdefault=0
```

Run bitcoindtop as an ordinary user, never as root.

With its output redirected, bitcoindtop prints a summary of the node and exits; when the node can't be reached it says why and exits with status 1.

bitcoindtop shows the machine it runs on in its host panels. Run it on the node, over SSH, to see the node's host; through an SSH tunnel from another machine, the host panels show that machine instead.

### The node's log

When the node runs on the same machine, bitcoindtop also reads its log, for the events the Events screen lists: warnings and errors, stale tips, the node starting and stopping, Tor and I2P. It reads only the log where the node's data directory and `bitcoin.conf` put it (`debug.log` in the data directory, or `debuglogfile`), once the node confirms that path (`getrpcinfo`), and only if its lines start with Core's time. It only reads the file, never writes it, and follows it when it is rotated; with `--hide-addresses` it masks the addresses in it too.

A node that runs as its own user usually keeps its log readable by that user only. To let bitcoindtop read it, add your user to the node's group and make the log and its directory readable by the group, for example `0640` for the file and `0750` for the directory. A data directory readable by the group also shows it `bitcoin.conf`, which may hold `rpcpassword`; to avoid that, have the node write its log in a directory of its own, with `debuglogfile=` and an absolute path in `bitcoin.conf`, and open only that one. For a node running as `bitcoin`:

```sh
sudo usermod -aG bitcoin "$USER"   # then log out and in again
```

Without access, the Events screen says why and lists only the events bitcoindtop finds through RPC. Misbehaving peers and pruning appear in the log only with the node's `-debug=net` and `-debug=prune`.

## Configuration file

Every option can also be set in `~/.config/bitcoindtop/config.toml` (or `$XDG_CONFIG_HOME/bitcoindtop/config.toml`), with `_` for `-` and the leading `--` left out:

```toml
rpc_user = "bitcoindtop"
currency = "EUR"
palette_query = false   # the same as --no-palette-query
```

| Key | Value | Default |
| --- | --- | --- |
| `network` | `"mainnet"`, `"testnet"`, `"testnet4"`, `"signet"` or `"regtest"` | `"mainnet"` |
| `datadir` | a path | `~/.bitcoin` |
| `conf` | a path | `bitcoin.conf` in the data directory |
| `rpc_host` | an address | `127.0.0.1` |
| `rpc_port` | a number | from `bitcoin.conf`, or the network's |
| `rpc_user` | a user name | none: the cookie |
| `color` | `"auto"`, `"truecolor"`, `"256"`, `"16"` or `"none"` | `"auto"` |
| `palette_query` | `true` or `false` | `true`; `false` is `--no-palette-query` |
| `theme` | `"terminal"`, a bundled theme, or an `.itermcolors` name or path | `"terminal"` |
| `interval` | milliseconds, 500 to 10000 | `2000` |
| `graph_symbol` | `"braille"`, `"block"` or `"tty"` | `"braille"` |
| `screen` | `"overview"`, `"peers"`, `"mempool"`, `"blocks"`, `"node"` or `"events"` | `"overview"` |
| `hide_addresses` | `true` or `false` | `false` |
| `debug` | `true` or `false` | `false` |
| `log_level` | `"error"`, `"warning"`, `"info"`, `"debug"` or `"trace"` | none: no log |
| `log_file` | a path | none; with a level, `~/.local/state/bitcoindtop/bitcoindtop.log` |
| `tor_proxy` | `"host:port"` | the node's Tor proxy |
| `price_url` | an `http://` URL on a loopback, private or `.onion` address | none: mempool.space's onion service |
| `currency` | `"USD"`, `"EUR"`, `"GBP"`, `"CAD"`, `"CHF"`, `"AUD"` or `"JPY"` | `"USD"` |
| `no_price` | `true` or `false` | `false` |

Values are strings in quotes, whole numbers, or `true` and `false`; `#` starts a comment. Anything else, a key bitcoindtop doesn't know or a value an option wouldn't take is an error that names its line. Options on the command line, then environment variables such as `BITCOIN_RPC_USER`, take precedence over the file; `--no-config` skips it. The RPC password has no key: it comes from `bitcoin.conf`, with its `rpcuser`, or from `BITCOIN_RPC_PASSWORD`, which `rpc_user` needs; and neither `--allow-remote-rpc` nor `--demo` can be set in the file. `--list-themes`, `--credits`, `--help`, `--version` and `--no-config` are actions, not settings, so they have no key either.

## Colours over SSH and in tmux

bitcoindtop picks the most colours your terminal can show and converts its colours to match; most terminals need no setting. It also asks the terminal for its own colours, so the default theme follows your scheme, over SSH too. You can always choose by hand: `--color truecolor|256|16|none`, `NO_COLOR` for no colour, `--no-palette-query` to skip the colour query. Replies that arrive after the short wait are discarded, never taken for key presses: when not every colour came back in time, as in tmux without passthrough, keys other than `q` and Ctrl+C are ignored for the first second.

If your terminal supports truecolor but bitcoindtop shows 256 colours, it isn't telling: terminals announce truecolor with `COLORTERM=truecolor`, and SSH doesn't pass it on by default. Either set `COLORTERM=truecolor` on the node, in your shell's startup file, or have your SSH client send it and the node's SSH server accept it (`SendEnv` and `AcceptEnv` in OpenSSH), or run bitcoindtop with `--color truecolor`.

Inside tmux, bitcoindtop sends truecolor and tmux converts it when needed. To let truecolor and the colour query through to your terminal, tell tmux that your terminal supports RGB colour (its `terminal-features` option) and allow passthrough (`allow-passthrough on`, tmux 3.3 or later). Without passthrough, bitcoindtop still asks tmux itself for the foreground and background, which tmux 3.4 and later answer, so it knows a light background from a dark one.

## Themes

The default theme, `terminal`, uses your terminal's own colours, so it matches whatever scheme the terminal already has. `--theme` picks a bundled theme (`catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `solarized-light`, `solarized-dark`), a `.itermcolors` file by path, or one by name from `~/.config/bitcoindtop/themes/`, such as those of [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes); `--list-themes` lists them. bitcoindtop reads a file's 16 ANSI colours, foreground and background; a file it can't use is reported, and it goes on with `terminal`. Meaning is carried by the 8 normal ANSI colours, since some schemes turn the bright ones into greys.

## Resource use

Measured on a Raspberry Pi 4 at the default intervals: a 2.6 MB binary, about 4 MiB resident, about 0.7 % of one core with the overview open in a 160×48 window and 1.6 % on the Mempool screen, and 13–16 ms to the first frame. bitcoindtop reads only what the screen shows, and draws a frame only when something on it changes.

## Security

Please report a vulnerability privately, through the repository's **Security** tab (*Report a vulnerability*), never in a public issue.

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2025 Alexander Falk for btcmonitor, on which bitcoindtop is based; copyright (c) 2026 lazypapibara.

The release binaries are linked statically, so they contain the libraries bitcoindtop uses, the Rust standard library and musl libc, each under its own licence; every release archive carries their notices in `THIRD-PARTY-LICENSES.txt` and `RUST-STD-COPYRIGHT.html`.
