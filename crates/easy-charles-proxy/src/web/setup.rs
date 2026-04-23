use std::net::SocketAddr;

use http::{Response, StatusCode};

use crate::addr::suggested_access_addresses;
use crate::ProxyBody;

const SETUP_HTML: &str = include_str!("setup.html");

pub(super) fn render(local_addr: SocketAddr) -> Response<ProxyBody> {
    let addresses = suggested_access_addresses(&local_addr.to_string());
    let current_addr = addresses
        .first()
        .cloned()
        .unwrap_or_else(|| local_addr.to_string());
    let address_list = addresses
        .iter()
        .map(|addr| format!("<li><code>{addr}</code></li>"))
        .collect::<String>();

    let html = SETUP_HTML
        .replace("{{ADDRESS_LIST}}", &address_list)
        .replace("{{CURRENT_ADDR}}", &current_addr)
        .replace("{{PORT}}", &local_addr.port().to_string());

    super::response(StatusCode::OK, "text/html; charset=utf-8", html).unwrap_or_else(|error| {
        super::error_response(error)
    })
}
