use std::net::SocketAddr;

use http::{Response, StatusCode};

use crate::ProxyBody;

const APP_HTML: &str = include_str!("app.html");

pub(super) fn render(local_addr: SocketAddr) -> Response<ProxyBody> {
    let app_base = format!("http://{}/app", local_addr);
    let html = APP_HTML.replace("{{APP_BASE}}", &app_base);
    super::response(StatusCode::OK, "text/html; charset=utf-8", html)
        .unwrap_or_else(super::error_response)
}
