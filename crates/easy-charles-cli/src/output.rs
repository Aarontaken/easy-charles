use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::model::SessionSummary;

pub fn print_sessions_table(sessions: &[SessionSummary]) {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_header(vec![
            "ID", "Method", "Host", "Path", "Status", "Duration", "Error",
        ]);

    for session in sessions {
        table.add_row(vec![
            session.id.clone(),
            session.method.clone(),
            format!("{}:{}", session.host, session.port),
            session.path.clone(),
            session
                .status_code
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            session
                .duration_ms
                .map(|value| format!("{value}ms"))
                .unwrap_or_else(|| "-".to_string()),
            session.error.clone().unwrap_or_else(|| "-".to_string()),
        ]);
    }

    println!("{table}");
}
