//! Warp's local usage cache reports a snapshot of account or workspace usage.
//! Its sync timestamp and next refresh do not identify the billing period.
use super::{Record, permitted};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Write},
    path::Path,
};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Balance {
    id: Option<String>,
    name: Option<String>,
    requests_used: Option<i64>,
    spend_cents: Option<i64>,
}
impl Balance {
    fn observed(&self) -> bool {
        self.requests_used.is_some_and(|n| n >= 0) || self.spend_cents.is_some_and(|n| n >= 0)
    }
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Cache {
    usage: Balance,
    workspaces: Vec<Balance>,
}

pub(super) fn write(path: &Path, out: &mut impl Write) -> Result<(), Box<dyn std::error::Error>> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let cache: Cache = serde_json::from_reader(file.take(4 * 1024 * 1024))?;
    let mut rows: Vec<_> = cache.workspaces.iter().filter(|w| w.observed()).collect();
    if rows.is_empty() && cache.usage.observed() {
        rows.push(&cache.usage);
    }
    for balance in rows {
        let cost = balance
            .spend_cents
            .filter(|n| *n >= 0)
            .map(|n| n as f64 / 100.);
        let project = balance.id.as_ref().map(|id| {
            let name = balance
                .name
                .as_deref()
                .filter(|s| {
                    permitted(s)
                        && s.len() <= 80
                        && s.chars().all(|c| c.is_alphanumeric() || " _.-".contains(c))
                })
                .unwrap_or("Workspace");
            (format!("{:x}", Sha256::digest(id.as_bytes())), name)
        });
        let row = Record {
            client: "warp",
            model: "aggregate-requests",
            provider: "warp",
            session: None,
            project,
            at: None,
            input: 0,
            output: 0,
            cache_read: 0,
            measured_zero_cache_read: false,
            cache_write: 0,
            reasoning: None,
            messages: balance.requests_used.unwrap_or(0).max(0),
            unknown_requests: balance.requests_used.is_none_or(|n| n < 0),
            cost,
            price: if cost.is_some() {
                "reported"
            } else {
                "unpriced"
            },
            aggregate: true,
        };
        serde_json::to_writer(&mut *out, &row)?;
        writeln!(out)?;
    }
    Ok(())
}
