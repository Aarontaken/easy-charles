//! SVG QR-code rendering for onboarding URLs (cert download, etc.).

use qrcode::render::svg;
use qrcode::QrCode;

/// Render `text` as a minimal SVG QR code. `module_size` controls the
/// per-cell pixel size; 6 is a reasonable default for phone scanning.
pub fn render_svg(text: &str, module_size: u32) -> Result<String, qrcode::types::QrError> {
    let code = QrCode::new(text)?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(module_size * 21, module_size * 21)
        .quiet_zone(true)
        .dark_color(svg::Color("#1f2937"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_svg_for_url() {
        let svg = render_svg("http://192.168.31.86:8888/cert", 6).expect("qr renders");
        assert!(
            svg.starts_with("<?xml") || svg.starts_with("<svg"),
            "got: {svg:.80}"
        );
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }

    #[test]
    fn fails_on_excessively_long_input() {
        let huge = "a".repeat(10_000);
        assert!(render_svg(&huge, 6).is_err());
    }
}
