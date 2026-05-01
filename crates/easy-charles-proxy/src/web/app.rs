use std::net::SocketAddr;

use http::{Response, StatusCode};

use crate::ProxyBody;

const APP_HTML: &str = include_str!("app.html");
const ICONS_SVG: &str = include_str!("icons.svg");

pub(super) fn render(local_addr: SocketAddr) -> Response<ProxyBody> {
    let app_base = format!("http://{}/app", local_addr);
    let html = APP_HTML
        .replace("{{APP_BASE}}", &app_base)
        .replace("{{ICONS_SVG}}", ICONS_SVG);
    super::response(StatusCode::OK, "text/html; charset=utf-8", html)
        .unwrap_or_else(super::error_response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn render_inlines_icons_sprite_and_app_base() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("http://127.0.0.1:8888/app"),
            "APP_BASE not substituted"
        );
        assert!(html.contains("ic-search"), "icons.svg not inlined");
        assert!(!html.contains("{{ICONS_SVG}}"), "placeholder still present");
        assert!(!html.contains("{{APP_BASE}}"), "placeholder still present");
    }
}
