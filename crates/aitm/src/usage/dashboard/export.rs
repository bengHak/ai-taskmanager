use super::{Query, Row};
use serde_json::json;

pub fn export(rows: &[Row], query: &Query, timezone: &str, collected: i64, csv: bool) -> String {
    let mut filters = query.clone();
    // Never persist arbitrary typed search text, which can contain raw content.
    let searched = !filters.search.is_empty();
    filters.search.clear();
    let meta = json!({"version":1,"timezone":timezone,"collected_at_ms":collected,
        "exported_at":chrono::Utc::now().to_rfc3339(),"filters":filters,"search_applied":searched,"currency":"USD"});
    if !csv {
        return serde_json::to_string_pretty(&json!({"metadata":meta,"rows":rows})).unwrap();
    }
    fn field(value: &str) -> String {
        let prefix = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            "'"
        } else {
            ""
        };
        format!("\"{prefix}{}\"", value.replace('"', "\"\""))
    }
    let mut out = String::from(
        "name,group_key_json,tokens,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,messages,requests,observed_sessions,estimated_cost_usd,cost_coverage,cache_hit_ratio,metadata_json\r\n",
    );
    let metadata = field(&meta.to_string());
    for row in rows {
        let v = &row.values;
        let number = |x: Option<i64>| x.map(|x| x.to_string()).unwrap_or_default();
        let fields = [
            field(&row.key.label()),
            field(&serde_json::to_string(&row.key).unwrap()),
            number(v.tokens),
            number(v.input),
            number(v.output),
            number(v.cache_read),
            number(v.cache_write),
            number(v.reasoning),
            number(v.messages),
            number(v.requests),
            v.sessions.to_string(),
            v.cost_usd.map(|n| n.to_string()).unwrap_or_default(),
            v.coverage().into(),
            v.cache_hit_rate.map(|n| n.to_string()).unwrap_or_default(),
            metadata.clone(),
        ];
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
}
