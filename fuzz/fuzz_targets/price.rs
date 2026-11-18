//! Any bytes as a price answer, and any text as a `--price-url` or `--tor-proxy`: parsed or refused,
//! never a crash, and every accepted price finite and positive.

#![no_main]

use bitcoindtop::net::addr;
use bitcoindtop::price::{self, Currency};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(prices) = price::parse_prices(data) {
        for currency in Currency::ALL {
            if let Some(value) = prices.get(currency) {
                assert!(value.is_finite() && value > 0.0);
            }
        }
    }
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(url) = price::parse_price_url(text) {
            assert!(url.path.starts_with('/') && url.port != 0);
        }
        let _ = addr::parse_host_port(text);
    }
});
