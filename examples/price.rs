//! Fetches the price once and prints it: to check the price source and the Tor route by hand.
//!
//! Takes the same price options as bitcoindtop:
//!
//! ```text
//! price --tor-proxy 127.0.0.1:9050 [--currency EUR]
//! price --price-url http://10.0.0.5:3006
//! ```
//!
//! Built for the node with
//! `cargo build --release --example price --target aarch64-unknown-linux-musl`.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Instant;

use bitcoindtop::cli::{self, Command};
use bitcoindtop::log;
use bitcoindtop::net::connector::Connector;
use bitcoindtop::net::socks::Credentials;
use bitcoindtop::price::{self, Currency, Route};

/// Fetches and prints the price, or the reason it failed.
fn main() -> ExitCode {
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Run(options)) => options,
        Ok(_) => {
            return print(
                &mut io::stderr(),
                "usage: price --tor-proxy HOST:PORT | --price-url URL\n",
                ExitCode::from(2),
            );
        }
        Err(error) => return print(&mut io::stderr(), &format!("price: {error}\n"), ExitCode::from(2)),
    };
    let route = Route::from_options(&options.price);
    if let Route::Off(_) = route {
        return print(&mut io::stderr(), &format!("{route}\n"), ExitCode::FAILURE);
    }
    let connector = Connector::new(route.endpoints());
    let credentials = match Credentials::random() {
        Ok(credentials) => credentials,
        Err(error) => {
            return print(&mut io::stderr(), &format!("price: no random source: {error}\n"), ExitCode::FAILURE);
        }
    };
    let start = Instant::now();
    let result = price::fetch(&connector, &route, &credentials);
    let elapsed = start.elapsed();
    match result {
        Ok(prices) => {
            let mut text =
                format!("{route}\nfetched in {elapsed:.1?}; quoted at {} (seconds since 1970)\n", prices.time);
            for currency in Currency::ALL {
                if let Some(value) = prices.get(currency) {
                    let marker = if currency == options.price.currency { "  <- --currency" } else { "" };
                    text.push_str(&format!("{currency} {value}{marker}\n"));
                }
            }
            print(&mut io::stdout(), &text, ExitCode::SUCCESS)
        }
        Err(error) => print(
            &mut io::stderr(),
            &format!("{route}\nfailed after {elapsed:.1?}: {}\n", log::chain(&error)),
            ExitCode::FAILURE,
        ),
    }
}

/// Writes `text` to `out` and returns `code`, or a failure if the output can't be written.
fn print(out: &mut impl Write, text: &str, code: ExitCode) -> ExitCode {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}
