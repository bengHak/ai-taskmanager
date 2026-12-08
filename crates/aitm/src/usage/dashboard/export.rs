use super::{Arc, Query, Row, serialize_rows};
use chrono::NaiveDate;
use serde::Serialize;
use serde_json::json;
use std::{
    io::{BufWriter, Write},
    path::Path,
};

pub struct Export<'a> {
    pub rows: &'a [Arc<Row>],
    pub query: &'a Query,
    pub timezone: &'a str,
    pub collected: i64,
    pub today: NaiveDate,
}

impl Export<'_> {
    pub fn save(&self, path: &Path, csv: bool) -> anyhow::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        self.write(BufWriter::new(temp.as_file_mut()), csv)?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn write(&self, mut out: impl Write, csv: bool) -> anyhow::Result<()> {
        let mut filters = self.query.clone();
        // Search can contain a pasted prompt, credential or absolute path.
        let searched = !filters.search.is_empty();
        filters.search.clear();
        let meta = json!({"version":1,"timezone":self.timezone,"collected_at_ms":self.collected,
            "exported_at":chrono::Utc::now().to_rfc3339(),"local_date_range":filters.period.dates(self.today),
            "filters":filters,"search_applied":searched,"currency":"USD","token_unit":"tokens"});
        if csv {
            writeln!(
                out,
                "name,group_key_json,tokens,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,messages,requests,observed_sessions,estimated_cost_usd,cost_coverage,cache_hit_ratio,period_token_share,top_model,metadata_json\r"
            )?;
            let metadata = field(&meta.to_string());
            for row in self.rows {
                let v = &row.values;
                let number = |x: Option<i64>| x.map(|x| x.to_string()).unwrap_or_default();
                let fields = [
                    field(&row.key.label()),
                    field(&serde_json::to_string(&row.key)?),
                    number(v.tokens),
                    number(v.input),
                    number(v.output),
                    number(v.cache_read),
                    number(v.cache_write),
                    number(v.reasoning),
                    number(v.messages),
                    number(v.requests),
                    v.observed_sessions()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    v.cost_usd.map(|n| n.to_string()).unwrap_or_default(),
                    v.coverage().into(),
                    v.cache_hit_rate.map(|n| n.to_string()).unwrap_or_default(),
                    row.period_token_share
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    field(row.top_model.as_deref().unwrap_or("")),
                ];
                writeln!(out, "{},{metadata}\r", fields.join(","))?;
            }
        } else {
            #[derive(Serialize)]
            struct Document<'a> {
                metadata: serde_json::Value,
                #[serde(serialize_with = "serialize_rows")]
                rows: &'a [Arc<Row>],
            }
            serde_json::to_writer_pretty(
                &mut out,
                &Document {
                    metadata: meta,
                    rows: self.rows,
                },
            )?;
            writeln!(out)?;
        }
        out.flush()?;
        Ok(())
    }
}

fn field(value: &str) -> String {
    let prefix = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}
