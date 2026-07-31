use std::net::SocketAddr;

use http::{header::CACHE_CONTROL, Response, StatusCode};

use crate::ProxyBody;

const APP_HTML: &str = include_str!("app.html");
const ICONS_SVG: &str = include_str!("icons.svg");

pub(super) fn render(local_addr: SocketAddr) -> Response<ProxyBody> {
    let app_base = format!("http://{}/app", local_addr);
    let throttle_presets =
        serde_json::to_string(&easy_charles_core::throttle::ThrottleConfig::presets())
            .unwrap_or_else(|_| "[]".to_string());
    let html = APP_HTML
        .replace("{{APP_BASE}}", &app_base)
        .replace("{{ICONS_SVG}}", ICONS_SVG)
        .replace("{{THROTTLE_PRESETS}}", &throttle_presets);
    let mut response = super::response(StatusCode::OK, "text/html; charset=utf-8", html)
        .unwrap_or_else(super::error_response);
    response
        .headers_mut()
        .insert(CACHE_CONTROL, "no-store, must-revalidate".parse().unwrap());
    response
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
        assert!(html.contains("ic-arrow-up"), "new icon missing from sprite");
        assert!(!html.contains("{{ICONS_SVG}}"), "placeholder still present");
        assert!(!html.contains("{{APP_BASE}}"), "placeholder still present");
        assert!(
            !html.contains("{{THROTTLE_PRESETS}}"),
            "throttle presets placeholder still present"
        );
    }

    #[tokio::test]
    async fn render_includes_browser_tab_icon() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(r#"rel="icon""#), "favicon link missing");
        assert!(
            html.contains(r#"image/svg+xml"#),
            "favicon should use an SVG icon"
        );
    }

    #[tokio::test]
    async fn json_tree_renders_string_values_as_json_literals() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("renderJsonStringValue(n)"),
            "JSON tree strings should expose escaped characters such as newline as \\n"
        );
        assert!(
            html.contains("escapeHtml(JSON.stringify(display))"),
            "JSON tree string renderer should preserve JSON literal escaping"
        );
    }

    #[tokio::test]
    async fn json_tree_copies_objects_and_arrays_as_json() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("value: node, childrenCount"),
            "complex JSON nodes should retain their original value"
        );
        assert!(
            html.contains("return JSON.stringify(node.value, null, 2)"),
            "complex JSON nodes should copy as formatted JSON"
        );
        assert!(
            !html.contains("? '(complex)'"),
            "complex JSON nodes must not copy the placeholder"
        );
    }

    #[tokio::test]
    async fn json_search_navigates_matches_and_highlights_raw_view() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains(r#"data-jact="search-prev""#)
                && html.contains(r#"data-jact="search-next""#),
            "JSON search should expose previous and next match controls"
        );
        assert!(
            html.contains("stepSearchMatch(e.shiftKey ? -1 : 1)"),
            "Enter and Shift+Enter should navigate JSON search matches"
        );
        assert!(
            html.contains("function renderJsonRawSearch")
                && html.contains("ec-json-text-match")
                && html.contains("data-json-search-match"),
            "raw JSON view should render searchable highlighted matches"
        );
        assert!(
            html.contains("position: sticky; top: -14px; z-index: 5"),
            "JSON search toolbar should stay pinned while the response body scrolls"
        );
        assert!(
            html.contains(r#"aria-autocomplete="list""#)
                && html.contains("function buildJsonSearchSuggestions")
                && html.contains("function rankJsonSearchSuggestions")
                && html.contains("data-json-suggestion-index"),
            "JSON search should provide keyboard-accessible suggestions from keys, paths, and values"
        );
    }

    #[tokio::test]
    async fn request_search_supports_exclusions_globs_suggestions_and_templates() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("function tokenizeSearch")
                && html.contains("function globSearchRegex")
                && html.contains("function matchesSearchClause")
                && html.contains("clause.negative ? !matched : matched"),
            "request search should parse quoted tokens, wildcards, and exclusions"
        );
        assert!(
            html.contains(r#"id="search-panel""#)
                && html.contains("function buildSearchSuggestions")
                && html.contains(r#"aria-autocomplete="list""#)
                && html.contains("if (searchUi.items.length)")
                && html.contains("closeSearchPanel();"),
            "request search should expose keyboard-accessible examples and suggestions"
        );
        assert!(
            html.contains(r#"id="search-save-btn""#)
                && html.contains("searchTemplates/replace")
                && html.contains("function applySearchTemplate"),
            "request filters should be saveable as reusable local templates"
        );
    }

    #[tokio::test]
    async fn detail_tabs_stick_while_request_header_scrolls_away() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains(r#".detail-pane[data-detail-kind="http"] .tabs"#)
                && html.contains("position: sticky; top: 0; z-index: 9"),
            "HTTP detail tabs should stay pinned while the request header scrolls"
        );
        assert!(
            html.contains("function syncHttpDetailStickyMetrics")
                && html.contains("--ec-detail-header-height")
                && html.contains("--ec-detail-tabs-height"),
            "detail sticky offsets should follow the rendered header and tab heights"
        );
        assert!(
            html.contains(
                "const nextScrollTop = Math.min(els.detailPane.scrollTop, tabs.offsetTop)"
            ) && html.contains("min-height: calc(100% - var(--ec-detail-tabs-height, 40px))")
                && html.contains("void els.detailPane.scrollHeight"),
            "switching tabs should reveal the new tab content without restoring the large header"
        );
    }

    #[tokio::test]
    async fn render_sets_no_store_so_browsers_pick_up_changes() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let cache_control = response
            .headers()
            .get(CACHE_CONTROL)
            .expect("Cache-Control header missing")
            .to_str()
            .unwrap();
        assert!(
            cache_control.contains("no-store"),
            "expected no-store, got: {cache_control}"
        );
    }

    #[tokio::test]
    async fn render_includes_mock_studio_and_session_shortcut() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(r#"id="mock-drawer""#));
        assert!(html.contains(r#"id="mock-rules-btn""#));
        assert!(html.contains("openMockStudio(session)"));
        assert!(html.contains("/__easy_charles_api/mocks"));
    }

    #[tokio::test]
    async fn render_includes_structured_multipart_and_image_body_preview() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains("function parseMultipartBody"));
        assert!(html.contains("data-body-kind=\"multipart\""));
        assert!(html.contains("data-part-download"));
        assert!(html.contains("function bodyPreviewBytes"));
        assert!(html.contains("preview.text.startsWith('base64:')"));
    }

    #[tokio::test]
    async fn render_anchors_selected_rows_using_real_layout_geometry() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("overflow-anchor: none"),
            "browser scroll anchoring must not fight the selected-row anchor"
        );
        assert!(
            html.contains("function selectedRowViewportTop(selectedId)"),
            "selected-row anchoring should use rendered DOM geometry"
        );
        assert!(
            html.contains("nextSelectedViewportTop - prevSelectedViewportTop"),
            "incoming sessions should preserve the selected row's viewport position"
        );
    }

    #[tokio::test]
    async fn live_updates_preserve_unchanged_request_row_dom() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(
            html.contains("function reconcileTableRows(sessions)"),
            "request list should reconcile rows by session id"
        );
        assert!(
            html.contains("current?.isEqualNode(candidate)"),
            "unchanged request rows should retain their DOM nodes"
        );
        assert!(
            html.contains("_listPointerDownId != null"),
            "live rendering should defer while a request row is being clicked"
        );
        assert!(
            !html.contains("els.tableBody.innerHTML"),
            "live updates must not replace the entire request list"
        );
        assert!(
            html.contains("position: absolute; top: 100%; left: 0"),
            "cell hover tools should remain offset below the request row"
        );
        assert!(
            html.contains("position: absolute; top: 50%; right: 16px"),
            "row hover actions should remain centered inside the request row"
        );
    }
}
