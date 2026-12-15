//! Client identities shared by the monitor and the usage catalog.
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) fn catalog() -> &'static BTreeMap<String, String> {
    static CLIENTS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    CLIENTS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../adapters/tokscale/clients.json"))
            .expect("valid bundled client catalog")
    })
}

pub fn source(client: &str) -> Option<&'static str> {
    Some(match client {
        // Keep the established source keys used for persisted sessions and observer settings.
        "codex" => "Codex",
        "hermes" => "Hermes",
        _ => catalog().get(client)?,
    })
}

pub fn sources() -> impl Iterator<Item = (&'static str, &'static str)> {
    catalog()
        .keys()
        .filter_map(|id| Some((id.as_str(), source(id)?)))
}

pub fn client_id(source_name: &str) -> Option<&'static str> {
    sources().find_map(|(id, src)| (src == source_name).then_some(id))
}

pub(crate) fn provider(name: &str) -> Option<&'static str> {
    let name = name.trim();
    let key = name.to_ascii_lowercase();
    source(&key)
        .or_else(|| {
            catalog()
                .iter()
                .find(|(_, name_in_catalog)| name_in_catalog.eq_ignore_ascii_case(name))
                .and_then(|(id, _)| source(id))
        })
        .or_else(|| {
            let id = match key.as_str() {
                "agy" => "antigravity",
                "auggie" => "augment",
                "github copilot" | "github copilot cli" => "copilot",
                "cursor agent" | "cursor cli" | "cursor-agent" => "cursor",
                "factory droid" => "droid",
                "gajae code" => "gjc",
                "grok-build" => "grok",
                "kimi code" | "kimi-code" => "kimi",
                "kiro cli" | "kiro-cli" => "kiro",
                "minimax-code" => "mcode",
                "omo" | "omo native" | "omo-ai" => "senpi",
                "qodercli" => "qoder",
                _ => return None,
            };
            source(id)
        })
}
