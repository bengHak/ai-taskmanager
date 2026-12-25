use super::*;
use std::{borrow::Cow, cell::RefCell, collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderIcon {
    Anthropic,
    OpenAi,
    Google,
    Xai,
    DeepSeek,
    Perplexity,
    Meta,
    Qwen,
    Mistral,
    Kimi,
    MiniMax,
    Antigravity,
    Cursor,
    OpenCode,
    Hermes,
    OpenClaw,
    Copilot,
    Orca,
    Generic,
}

impl ProviderIcon {
    pub const ALL: [Self; 19] = [
        Self::Anthropic,
        Self::OpenAi,
        Self::Google,
        Self::Xai,
        Self::DeepSeek,
        Self::Perplexity,
        Self::Meta,
        Self::Qwen,
        Self::Mistral,
        Self::Kimi,
        Self::MiniMax,
        Self::Antigravity,
        Self::Cursor,
        Self::OpenCode,
        Self::Hermes,
        Self::OpenClaw,
        Self::Copilot,
        Self::Orca,
        Self::Generic,
    ];

    #[cfg(test)]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Google => "google",
            Self::Xai => "xai",
            Self::DeepSeek => "deepseek",
            Self::Perplexity => "perplexity",
            Self::Meta => "meta",
            Self::Qwen => "qwen",
            Self::Mistral => "mistral",
            Self::Kimi => "kimi",
            Self::MiniMax => "minimax",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::OpenCode => "opencode",
            Self::Hermes => "hermes",
            Self::OpenClaw => "openclaw",
            Self::Copilot => "copilot",
            Self::Orca => "orca",
            Self::Generic => "generic",
        }
    }

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Anthropic => "providers/anthropic.svg",
            Self::OpenAi => "providers/openai.svg",
            Self::Google => "providers/google.png",
            Self::Xai => "providers/xai.svg",
            Self::DeepSeek => "providers/deepseek.png",
            Self::Perplexity => "providers/perplexity.svg",
            Self::Meta => "providers/meta.svg",
            Self::Qwen => "providers/qwen.png",
            Self::Mistral => "providers/mistral.png",
            Self::Kimi => "providers/kimi.png",
            Self::MiniMax => "providers/minimax.png",
            Self::Antigravity => "providers/antigravity.png",
            Self::Cursor => "providers/cursor.png",
            Self::OpenCode => "providers/opencode.svg",
            Self::Hermes => "providers/hermes.png",
            Self::OpenClaw => "providers/openclaw.png",
            Self::Copilot => "providers/copilot.svg",
            Self::Orca => "providers/orca.svg",
            Self::Generic => "providers/generic.svg",
        }
    }

    /// Subtle, high-contrast brand accent tuned for AITM's dark obsidian surfaces.
    pub const fn color(self) -> u32 {
        match self {
            Self::Anthropic => 0xd97757,
            Self::OpenAi => TEXT,
            Self::Google => 0x7daeff,
            Self::Xai => TEXT,
            Self::DeepSeek => 0x6c8cff,
            Self::Perplexity => 0x4bc8d4,
            Self::Meta => 0x5aa6ff,
            Self::Qwen => 0xa78bfa,
            Self::Mistral => 0xf59e42,
            Self::Kimi => 0x7dd3fc,
            Self::MiniMax => 0xf472b6,
            Self::Antigravity => 0x79b8ff,
            Self::Cursor => 0xcad5e0,
            Self::OpenCode => TEXT,
            Self::Hermes => 0xd9b36c,
            Self::OpenClaw => 0xe87b7b,
            Self::Copilot => TEXT,
            Self::Orca => ACCENT,
            Self::Generic => MUTED,
        }
    }

    pub const fn asset_bytes(self) -> &'static [u8] {
        match self {
            Self::Anthropic => include_bytes!("../assets/providers/anthropic.svg"),
            Self::OpenAi => include_bytes!("../assets/providers/openai.svg"),
            Self::Google => include_bytes!("../assets/providers/google.png"),
            Self::Xai => include_bytes!("../assets/providers/xai.svg"),
            Self::DeepSeek => include_bytes!("../assets/providers/deepseek.png"),
            Self::Perplexity => include_bytes!("../assets/providers/perplexity.svg"),
            Self::Meta => include_bytes!("../assets/providers/meta.svg"),
            Self::Qwen => include_bytes!("../assets/providers/qwen.png"),
            Self::Mistral => include_bytes!("../assets/providers/mistral.png"),
            Self::Kimi => include_bytes!("../assets/providers/kimi.png"),
            Self::MiniMax => include_bytes!("../assets/providers/minimax.png"),
            Self::Antigravity => include_bytes!("../assets/providers/antigravity.png"),
            Self::Cursor => include_bytes!("../assets/providers/cursor.png"),
            Self::OpenCode => include_bytes!("../assets/providers/opencode.svg"),
            Self::Hermes => include_bytes!("../assets/providers/hermes.png"),
            Self::OpenClaw => include_bytes!("../assets/providers/openclaw.png"),
            Self::Copilot => include_bytes!("../assets/providers/copilot.svg"),
            Self::Orca => include_bytes!("../assets/providers/orca.svg"),
            Self::Generic => include_bytes!("../assets/providers/generic.svg"),
        }
    }

    fn from_asset_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.asset_path() == path)
    }
}

/// Composite GPUI `AssetSource` serving AITM's embedded provider marks alongside
/// `gpui-kit`'s bundled Lucide icon assets.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(icon) = ProviderIcon::from_asset_path(path) {
            return Ok(Some(Cow::Borrowed(icon.asset_bytes())));
        }
        gpui::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui::assets::AllAssets.list(path)?;
        if path.is_empty() || path == "providers" || path == "providers/" {
            items.extend(
                ProviderIcon::ALL
                    .into_iter()
                    .map(|icon| SharedString::new_static(icon.asset_path())),
            );
        }
        Ok(items)
    }
}

fn tokens_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
}

fn has_token_prefix(text: &str, prefixes: &[&str]) -> bool {
    tokens_of(text).any(|tok| prefixes.iter().any(|prefix| tok.starts_with(prefix)))
}

fn has_exact_token(text: &str, expected: &[&str]) -> bool {
    tokens_of(text).any(|tok| expected.contains(&tok))
}

fn classify_model_slug(slug: &str) -> Option<ProviderIcon> {
    if has_token_prefix(slug, &["claude", "sonnet", "opus", "haiku"]) {
        return Some(ProviderIcon::Anthropic);
    }
    if has_token_prefix(slug, &["gpt", "chatgpt", "codex"])
        || has_exact_token(slug, &["o1", "o3", "o4"])
    {
        return Some(ProviderIcon::OpenAi);
    }
    if has_token_prefix(slug, &["gemini", "gemma"]) {
        return Some(ProviderIcon::Google);
    }
    if has_token_prefix(slug, &["grok"]) {
        return Some(ProviderIcon::Xai);
    }
    if has_token_prefix(slug, &["deepseek"]) {
        return Some(ProviderIcon::DeepSeek);
    }
    if has_token_prefix(slug, &["perplexity", "sonar", "pplx"]) {
        return Some(ProviderIcon::Perplexity);
    }
    if has_token_prefix(slug, &["llama", "codellama"]) {
        return Some(ProviderIcon::Meta);
    }
    if has_token_prefix(slug, &["qwen", "qwq"]) {
        return Some(ProviderIcon::Qwen);
    }
    if has_token_prefix(
        slug,
        &[
            "mistral",
            "codestral",
            "mixtral",
            "devstral",
            "ministral",
            "magistral",
            "pixtral",
        ],
    ) {
        return Some(ProviderIcon::Mistral);
    }
    if has_token_prefix(slug, &["kimi"]) {
        return Some(ProviderIcon::Kimi);
    }
    if has_token_prefix(slug, &["minimax"]) {
        return Some(ProviderIcon::MiniMax);
    }
    None
}

fn classify_provider_segment(segment: &str) -> Option<ProviderIcon> {
    match segment {
        "anthropic" | "claude" => Some(ProviderIcon::Anthropic),
        "openai" | "azure-openai" | "azure_openai" => Some(ProviderIcon::OpenAi),
        "google" | "google-ai" | "google_ai" | "google-genai" | "google-vertex" | "vertex"
        | "vertex_ai" | "vertex-ai" | "gemini" => Some(ProviderIcon::Google),
        "x-ai" | "xai" | "x_ai" | "grok" => Some(ProviderIcon::Xai),
        "deepseek" => Some(ProviderIcon::DeepSeek),
        "perplexity" => Some(ProviderIcon::Perplexity),
        "meta" | "meta-llama" | "meta_llama" => Some(ProviderIcon::Meta),
        "qwen" | "alibaba" | "aliyun" | "dashscope" => Some(ProviderIcon::Qwen),
        "mistral" | "mistralai" | "mistral-ai" | "mistral_ai" => Some(ProviderIcon::Mistral),
        "moonshot" | "moonshotai" | "moonshot-ai" | "kimi" => Some(ProviderIcon::Kimi),
        "minimax" => Some(ProviderIcon::MiniMax),
        _ => {
            // Handle dot- or colon-namespaced model IDs like `us.anthropic.custom-v1`.
            for tok in tokens_of(segment) {
                match tok {
                    "anthropic" => return Some(ProviderIcon::Anthropic),
                    "openai" => return Some(ProviderIcon::OpenAi),
                    "google" => return Some(ProviderIcon::Google),
                    "xai" => return Some(ProviderIcon::Xai),
                    "deepseek" => return Some(ProviderIcon::DeepSeek),
                    "perplexity" => return Some(ProviderIcon::Perplexity),
                    "meta" => return Some(ProviderIcon::Meta),
                    "alibaba" | "dashscope" => return Some(ProviderIcon::Qwen),
                    "mistral" | "mistralai" => return Some(ProviderIcon::Mistral),
                    "moonshot" | "moonshotai" => return Some(ProviderIcon::Kimi),
                    "minimax" => return Some(ProviderIcon::MiniMax),
                    _ => {}
                }
            }
            None
        }
    }
}

/// Resolve a model string (raw or `provider/model` prefixed, case-insensitive)
/// to its model-provider icon.
pub fn classify_model(model: &str) -> Option<ProviderIcon> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    let slug = *segments.last()?;
    if let Some(icon) = classify_model_slug(slug) {
        return Some(icon);
    }
    // Check explicit provider prefixes from innermost to outermost so gateway
    // prefixes like `openrouter/x-ai/custom` resolve to `x-ai`.
    for segment in segments[..segments.len().saturating_sub(1)].iter().rev() {
        if let Some(icon) = classify_provider_segment(segment) {
            return Some(icon);
        }
    }
    classify_provider_segment(slug)
}

/// Resolve an AITM source / client identifier to its provider or tool icon.
pub fn classify_source(source: &str) -> Option<ProviderIcon> {
    let base = source.split(" · ").next().unwrap_or(source).trim();
    if base.is_empty() {
        return None;
    }
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "claude" | "claude code" | "claude_code" | "claude-code" | "anthropic" => {
            return Some(ProviderIcon::Anthropic);
        }
        "codex" | "codex cli" | "codex_cli" | "codex-cli" | "chatgpt" | "openai" => {
            return Some(ProviderIcon::OpenAi);
        }
        "gemini" | "gemini cli" | "gemini_cli" | "gemini-cli" | "google" => {
            return Some(ProviderIcon::Google);
        }
        "grok" | "grok build" | "grok_build" | "grok-build" | "xai" | "x-ai" => {
            return Some(ProviderIcon::Xai);
        }
        "perplexity" => return Some(ProviderIcon::Perplexity),
        "deepseek" | "deepseek harness" | "deepseek_harness" | "deepseek-harness" | "dsh"
        | "dsb" => {
            return Some(ProviderIcon::DeepSeek);
        }
        "meta" | "llama" => return Some(ProviderIcon::Meta),
        "qwen" | "qwen-code" | "qwen cli" | "qwen_cli" | "qwen-cli" | "alibaba" => {
            return Some(ProviderIcon::Qwen);
        }
        "mistral" | "mistral vibe" | "mistral_vibe" | "mistral-vibe" | "vibe" => {
            return Some(ProviderIcon::Mistral);
        }
        "kimi" | "kimi cli" | "kimi_cli" | "kimi-cli" | "kimi code" | "kimi-code" | "moonshot" => {
            return Some(ProviderIcon::Kimi);
        }
        "minimax" | "minimax code" | "minimax-code" | "mcode" => {
            return Some(ProviderIcon::MiniMax);
        }
        "antigravity"
        | "antigravity cli"
        | "antigravity-cli"
        | "antigravity ide extension"
        | "antigravity-extension"
        | "agy" => return Some(ProviderIcon::Antigravity),
        "cursor" | "cursor ide" | "cursor_ide" | "cursor-ide" | "cursor agent" | "cursor-agent"
        | "cursor cli" => return Some(ProviderIcon::Cursor),
        "opencode" | "opencode2" | "open code" | "open-code" | "open_code" | "opencodereview" => {
            return Some(ProviderIcon::OpenCode);
        }
        "hermes" | "hermes agent" | "hermes_agent" | "hermes-agent" | "hermes-acp" => {
            return Some(ProviderIcon::Hermes);
        }
        "openclaw" | "open claw" | "open-claw" | "open_claw" => {
            return Some(ProviderIcon::OpenClaw);
        }
        "copilot" | "copilot cli" | "copilot-cli" | "github copilot" | "github copilot cli" => {
            return Some(ProviderIcon::Copilot);
        }
        "orca" => return Some(ProviderIcon::Orca),
        _ => {}
    }

    let first = tokens_of(&lower).next()?;
    match first {
        "claude" | "anthropic" => Some(ProviderIcon::Anthropic),
        "codex" | "chatgpt" | "openai" => Some(ProviderIcon::OpenAi),
        "gemini" | "google" => Some(ProviderIcon::Google),
        "grok" | "xai" => Some(ProviderIcon::Xai),
        "perplexity" => Some(ProviderIcon::Perplexity),
        "deepseek" => Some(ProviderIcon::DeepSeek),
        "meta" | "llama" => Some(ProviderIcon::Meta),
        "qwen" => Some(ProviderIcon::Qwen),
        "mistral" => Some(ProviderIcon::Mistral),
        "kimi" | "moonshot" => Some(ProviderIcon::Kimi),
        "minimax" => Some(ProviderIcon::MiniMax),
        "antigravity" | "agy" => Some(ProviderIcon::Antigravity),
        "cursor" => Some(ProviderIcon::Cursor),
        "opencode" | "opencode2" | "opencodereview" => Some(ProviderIcon::OpenCode),
        "hermes" => Some(ProviderIcon::Hermes),
        "openclaw" => Some(ProviderIcon::OpenClaw),
        "copilot" => Some(ProviderIcon::Copilot),
        "orca" => Some(ProviderIcon::Orca),
        _ => None,
    }
}

/// Resolve any `(source, model)` pair to a provider/model icon, giving priority
/// to `model` when recognized and falling back to `source`, then `Generic`.
pub fn resolve(source: &str, model: Option<&str>) -> ProviderIcon {
    model
        .and_then(classify_model)
        .or_else(|| classify_source(source))
        .unwrap_or(ProviderIcon::Generic)
}

/// Resolve `(source, provider, model)` for usage rows that report a separate
/// provider column alongside client and model.
pub fn resolve_with_provider(
    source: &str,
    provider: Option<&str>,
    model: Option<&str>,
) -> ProviderIcon {
    model
        .and_then(classify_model)
        .or_else(|| provider.and_then(|p| classify_model(p).or_else(|| classify_source(p))))
        .or_else(|| classify_source(source))
        .unwrap_or(ProviderIcon::Generic)
}

pub fn session_model(s: &Session) -> Option<&str> {
    s.current_model()
}

pub fn for_session(s: &Session) -> ProviderIcon {
    resolve(source_label(s), session_model(s))
}

/// Controls where a compact session metadata row places its small provider/model
/// icon so multi-provider tools (e.g. OpenCode running Claude, Antigravity
/// running Gemini) show the model's provider mark right beside the model name
/// without duplicating icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaIconPlacement {
    Leading(ProviderIcon),
    BeforeModel {
        tool_icon: Option<ProviderIcon>,
        model_icon: ProviderIcon,
    },
}

pub fn meta_icon_placement(source: &str, model: Option<&str>) -> MetaIconPlacement {
    let model_icon = model.and_then(classify_model);
    let source_icon = classify_source(source);
    if let Some(m_icon) = model_icon {
        if source_icon.is_some_and(|s_icon| s_icon != m_icon) {
            return MetaIconPlacement::BeforeModel {
                tool_icon: source_icon,
                model_icon: m_icon,
            };
        }
        return MetaIconPlacement::Leading(m_icon);
    }
    MetaIconPlacement::Leading(source_icon.unwrap_or(ProviderIcon::Generic))
}

thread_local! {
    // Decode each bundled PNG once. Using the async resource loader can
    // leave newly revealed icons blank until a second frame is requested.
    static COLOR_ICONS: RefCell<HashMap<ProviderIcon, Arc<RenderImage>>> = RefCell::default();
}

fn decode_png(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    Image::from_bytes(ImageFormat::Png, bytes.to_vec())
        .to_image_data(gpui::SvgRenderer::new(Arc::new(AppAssets)))
}

pub fn icon_svg(icon: ProviderIcon, size: f32) -> AnyElement {
    // GPUI SVGs use the foreground as an alpha mask. Orca's bundled
    // favicons instead preserve their own colors and 2px corner radius.
    if icon.asset_path().ends_with(".png") {
        let image = COLOR_ICONS.with_borrow_mut(|cache| {
            cache
                .entry(icon)
                .or_insert_with(|| decode_png(icon.asset_bytes()).expect("validated provider PNG"))
                .clone()
        });
        return img(image)
            .size(px(size))
            .rounded(px(2.))
            .flex_none()
            .into_any_element();
    }
    svg()
        .path(SharedString::new_static(icon.asset_path()))
        .size(px(size))
        .flex_none()
        .text_color(rgb(icon.color()))
        .into_any_element()
}

pub fn source_icon_opt(source: &str, size: f32) -> Option<AnyElement> {
    classify_source(source).map(|icon| icon_svg(icon, size))
}

fn styled_text(text: impl Into<SharedString>, size: f32, color: u32, mono_style: bool) -> Div {
    if mono_style {
        mono(text, size, color)
    } else {
        txt(text, size, color)
    }
}

/// Shared inline provider/model metadata row used across Timeline, Tree List,
/// Compact Rail, and Performance session rows.
#[allow(clippy::too_many_arguments)]
pub fn session_meta_row(
    s: &Session,
    icon_size: f32,
    font_size: f32,
    text_color: u32,
    mono_style: bool,
    include_branch: bool,
    suffix: Option<&str>,
) -> Div {
    let raw_source = source_label(s);
    let source = display_service_name(raw_source);
    let model = session_model(s);
    let branch = include_branch.then(|| branch_label(s)).flatten();
    match meta_icon_placement(raw_source, model) {
        MetaIconPlacement::Leading(icon) => {
            let mut caption = source.into_owned();
            if let Some(m) = model {
                caption.push_str(" · ");
                caption.push_str(m);
            }
            if let Some(b) = branch {
                caption.push_str(" · ");
                caption.push_str(b);
            }
            if let Some(extra) = suffix {
                caption.push_str(" · ");
                caption.push_str(extra);
            }
            row()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .child(icon_svg(icon, icon_size))
                .child(
                    styled_text(caption, font_size, text_color, mono_style)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
        }
        MetaIconPlacement::BeforeModel { model_icon, .. } => {
            let mut trailing = model.unwrap_or_default().to_owned();
            if let Some(b) = branch {
                trailing.push_str(" · ");
                trailing.push_str(b);
            }
            if let Some(extra) = suffix {
                trailing.push_str(" · ");
                trailing.push_str(extra);
            }
            row()
                .w_full()
                .min_w_0()
                .gap(px(4.))
                .child(
                    styled_text(source.into_owned(), font_size, text_color, mono_style)
                        .flex_shrink_1()
                        .max_w(relative(0.45))
                        .min_w_0()
                        .truncate(),
                )
                .child(styled_text("·", font_size, text_color, mono_style))
                .child(icon_svg(model_icon, icon_size))
                .child(
                    styled_text(trailing, font_size, text_color, mono_style)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
        }
    }
}

fn badge_with_icon(
    icon: Option<ProviderIcon>,
    text: impl Into<SharedString>,
    icon_size: f32,
) -> Div {
    row()
        .flex_none()
        .gap(px(5.))
        .px(px(7.))
        .py(px(2.))
        .rounded(px(6.))
        .bg(rgb(HEADER_ELEVATED))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .when_some(icon, |badge, icon| badge.child(icon_svg(icon, icon_size)))
        .child(
            mono(text, 11.5, SUB)
                .font_weight(FontWeight::SEMIBOLD)
                .max_w(px(240.))
                .truncate(),
        )
}

/// Header metadata chips for Session Detail / Inspector:
/// - Single chip `[icon] source · branch` when no model is present.
/// - Two chips `[tool_icon] source · branch` + `[model_icon] model` when a
///   multi-provider tool runs a model from a different provider.
/// - `[icon] source · branch` + subtle `model` chip (without repeating the
///   same icon) when source and model belong to the same provider.
pub fn detail_header_chips(s: &Session, source_text: String, icon_size: f32) -> Vec<Div> {
    let raw_source = source_label(s);
    let model = session_model(s);
    match meta_icon_placement(raw_source, model) {
        MetaIconPlacement::BeforeModel {
            tool_icon,
            model_icon,
        } => {
            let mut chips = vec![badge_with_icon(tool_icon, source_text, icon_size)];
            if let Some(m) = model {
                chips.push(badge_with_icon(Some(model_icon), m.to_owned(), icon_size));
            }
            chips
        }
        MetaIconPlacement::Leading(icon) => {
            let mut chips = vec![badge_with_icon(Some(icon), source_text, icon_size)];
            if let Some(m) = model {
                chips.push(badge_with_icon(None, m.to_owned(), icon_size));
            }
            chips
        }
    }
}

/// Key-value row for `Model` in Local session tracking with small provider icon.
pub fn model_pair(s: &Session, model: &str) -> Div {
    let key_width = style::key_width(locale());
    let icon = resolve(source_label(s), Some(model));
    row()
        .flex_none()
        .py(px(density::PAIR_PY))
        .gap(px(6.))
        .items_center()
        .child(
            txt(tr(Msg::CommonModel), 11.5, MUTED)
                .w(px(key_width))
                .flex_none(),
        )
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(5.))
                .child(icon_svg(icon, 12.))
                .child(
                    txt(model.to_owned(), 12., TEXT)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                ),
        )
}

/// Performance tab expanded session cell showing session title plus provider/model metadata.
pub fn performance_session_cell(s: &Session, name: String) -> Div {
    col()
        .pl(px(20.))
        .flex_1()
        .min_w_0()
        .gap(px(1.))
        .child(
            txt(name, 12.5, TEXT)
                .font_weight(FontWeight::MEDIUM)
                .min_w_0()
                .truncate(),
        )
        .child(session_meta_row(s, 11., 10.5, DIM, true, false, None))
}

/// History table source column cell with the session's provider/model icon.
pub fn history_source_cell(s: &Session, width: f32) -> Div {
    div()
        .w(px(width))
        .flex_none()
        .min_w_0()
        .child(session_meta_row(s, 12., 11.5, SUB, false, false, None))
}

/// Needs Attention overlay inline source/model caption with small provider icon.
#[cfg(target_os = "macos")]
pub fn attention_source_caption(s: &Session, source_display: String, active: bool) -> Div {
    let text_color = if active { ACCENT } else { MUTED };
    let model = session_model(s);
    match meta_icon_placement(source_label(s), model) {
        MetaIconPlacement::Leading(icon) => {
            let label = match model {
                Some(m) => format!("{source_display} · {m}"),
                None => source_display,
            };
            row()
                .flex_shrink_0()
                .max_w(px(200.))
                .min_w_0()
                .gap(px(4.))
                .child(icon_svg(icon, 11.5))
                .child(mono(label, 11.5, text_color).min_w_0().truncate())
        }
        MetaIconPlacement::BeforeModel { model_icon, .. } => row()
            .flex_shrink_0()
            .max_w(px(220.))
            .min_w_0()
            .gap(px(4.))
            .child(mono(source_display, 11.5, text_color).flex_shrink_0())
            .child(mono("·", 11.5, text_color))
            .child(icon_svg(model_icon, 11.5))
            .child(
                mono(model.unwrap_or_default().to_owned(), 11.5, text_color)
                    .min_w_0()
                    .truncate(),
            ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AppAssets, MetaIconPlacement, ProviderIcon, classify_model, classify_source,
        meta_icon_placement, resolve, resolve_with_provider,
    };
    use gpui::AssetSource;
    use std::sync::Arc;

    #[test]
    fn classifies_all_supported_model_families_raw_and_provider_prefixed() {
        let cases = [
            // Anthropic / Claude
            ("claude-sonnet-4-6", Some(ProviderIcon::Anthropic)),
            ("anthropic/claude-sonnet-4-6", Some(ProviderIcon::Anthropic)),
            ("ANTHROPIC/CLAUDE-OPUS-4-1", Some(ProviderIcon::Anthropic)),
            ("claude-3-5-haiku-20241022", Some(ProviderIcon::Anthropic)),
            ("sonnet-4.5", Some(ProviderIcon::Anthropic)),
            ("opus", Some(ProviderIcon::Anthropic)),
            ("haiku", Some(ProviderIcon::Anthropic)),
            (
                "openrouter/anthropic/claude-3.7-sonnet",
                Some(ProviderIcon::Anthropic),
            ),
            ("vertex_ai/claude-sonnet-4-5", Some(ProviderIcon::Anthropic)),
            (
                "bedrock/us.anthropic.claude-sonnet-4-5-v1:0",
                Some(ProviderIcon::Anthropic),
            ),
            ("anthropic/internal-preview", Some(ProviderIcon::Anthropic)),
            // OpenAI / GPT / Codex / o-series
            ("gpt-5.3-codex", Some(ProviderIcon::OpenAi)),
            ("openai/gpt-5.3-codex", Some(ProviderIcon::OpenAi)),
            ("GPT-4O-MINI", Some(ProviderIcon::OpenAi)),
            ("chatgpt-4o-latest", Some(ProviderIcon::OpenAi)),
            ("codex-mini-latest", Some(ProviderIcon::OpenAi)),
            ("o1", Some(ProviderIcon::OpenAi)),
            ("o1-preview", Some(ProviderIcon::OpenAi)),
            ("o3", Some(ProviderIcon::OpenAi)),
            ("o3-mini-high", Some(ProviderIcon::OpenAi)),
            ("o4-mini", Some(ProviderIcon::OpenAi)),
            ("openai/o3-pro", Some(ProviderIcon::OpenAi)),
            ("ft:gpt-4o-2024-08-06:org::id", Some(ProviderIcon::OpenAi)),
            ("openai/custom-eval", Some(ProviderIcon::OpenAi)),
            // Google / Gemini / Gemma
            ("gemini-2.5-pro", Some(ProviderIcon::Google)),
            ("google/gemini-2.5-pro", Some(ProviderIcon::Google)),
            ("GEMINI-3-FLASH", Some(ProviderIcon::Google)),
            ("gemma-3-27b-it", Some(ProviderIcon::Google)),
            ("google/custom-internal", Some(ProviderIcon::Google)),
            // xAI / Grok
            ("grok-3", Some(ProviderIcon::Xai)),
            ("x-ai/grok-3", Some(ProviderIcon::Xai)),
            ("xai/grok-4-fast", Some(ProviderIcon::Xai)),
            ("x-ai/beta-next", Some(ProviderIcon::Xai)),
            // DeepSeek
            ("deepseek-r1", Some(ProviderIcon::DeepSeek)),
            ("deepseek/deepseek-r1", Some(ProviderIcon::DeepSeek)),
            ("DeepSeek-V3-0324", Some(ProviderIcon::DeepSeek)),
            // Perplexity / Sonar
            ("sonar", Some(ProviderIcon::Perplexity)),
            ("sonar-pro", Some(ProviderIcon::Perplexity)),
            ("perplexity/sonar", Some(ProviderIcon::Perplexity)),
            (
                "perplexity/sonar-reasoning-pro",
                Some(ProviderIcon::Perplexity),
            ),
            // Meta / Llama
            ("llama-4-maverick", Some(ProviderIcon::Meta)),
            ("meta/llama-4", Some(ProviderIcon::Meta)),
            (
                "meta-llama/Llama-3.3-70B-Instruct",
                Some(ProviderIcon::Meta),
            ),
            ("codellama-34b", Some(ProviderIcon::Meta)),
            ("meta/custom-weights", Some(ProviderIcon::Meta)),
            // Qwen / Alibaba
            ("qwen3-coder", Some(ProviderIcon::Qwen)),
            ("qwen/qwen3-coder", Some(ProviderIcon::Qwen)),
            ("alibaba/qwen-max", Some(ProviderIcon::Qwen)),
            ("qwq-32b", Some(ProviderIcon::Qwen)),
            // Mistral
            ("mistral-large-latest", Some(ProviderIcon::Mistral)),
            ("mistral/devstral", Some(ProviderIcon::Mistral)),
            ("codestral-2501", Some(ProviderIcon::Mistral)),
            ("mixtral-8x22b", Some(ProviderIcon::Mistral)),
            ("devstral-small-2505", Some(ProviderIcon::Mistral)),
            ("mistralai/ministral-8b", Some(ProviderIcon::Mistral)),
            // Kimi / MiniMax
            ("moonshot/kimi-k2", Some(ProviderIcon::Kimi)),
            ("minimax/minimax-m1", Some(ProviderIcon::MiniMax)),
            // Unrecognized / no false positives on substrings containing o1/o3/o4
            ("", None),
            ("   ", None),
            ("fixture-model", None),
            ("foo1-proto3-v04", None),
            ("custom-local-v1", None),
        ];
        for (model, expected) in cases {
            assert_eq!(classify_model(model), expected, "classify_model({model:?})");
        }
    }

    #[test]
    fn classifies_sources_and_falls_back_when_model_missing_or_unknown() {
        let cases = [
            ("Claude Code", None, ProviderIcon::Anthropic),
            ("Claude Code · 예시", None, ProviderIcon::Anthropic),
            ("claude_code", None, ProviderIcon::Anthropic),
            ("Claude · 1234abcd", None, ProviderIcon::Anthropic),
            ("Codex", None, ProviderIcon::OpenAi),
            ("Codex CLI", Some("fixture-model"), ProviderIcon::OpenAi),
            ("ChatGPT · Demo", None, ProviderIcon::OpenAi),
            ("Gemini · 예시", None, ProviderIcon::Google),
            ("Gemini CLI", None, ProviderIcon::Google),
            ("Antigravity", None, ProviderIcon::Antigravity),
            ("Antigravity IDE Extension", None, ProviderIcon::Antigravity),
            ("Grok · 예시", None, ProviderIcon::Xai),
            ("Grok Build", None, ProviderIcon::Xai),
            ("Perplexity", None, ProviderIcon::Perplexity),
            ("DeepSeek Harness", None, ProviderIcon::DeepSeek),
            ("dsh", None, ProviderIcon::DeepSeek),
            ("dsb", None, ProviderIcon::DeepSeek),
            ("opencode2", None, ProviderIcon::OpenCode),
            ("qwen-code", None, ProviderIcon::Qwen),
            ("Orca", Some("gemini-3-pro"), ProviderIcon::Google),
            ("Orca", Some("claude-sonnet-4"), ProviderIcon::Anthropic),
            ("Orca", Some("gpt-5.3-codex"), ProviderIcon::OpenAi),
            ("Orca", Some("llama-3"), ProviderIcon::Meta),
            ("Orca", Some("sonar"), ProviderIcon::Perplexity),
            ("Qwen CLI", None, ProviderIcon::Qwen),
            ("Mistral Vibe", None, ProviderIcon::Mistral),
            ("vibe", None, ProviderIcon::Mistral),
            ("Cursor IDE", None, ProviderIcon::Cursor),
            ("cursor", None, ProviderIcon::Cursor),
            ("OpenCode", None, ProviderIcon::OpenCode),
            ("Hermes", None, ProviderIcon::Hermes),
            ("OpenClaw · 예시", None, ProviderIcon::OpenClaw),
            ("Copilot CLI", None, ProviderIcon::Copilot),
            ("Kimi CLI", None, ProviderIcon::Kimi),
            ("MiniMax Code", None, ProviderIcon::MiniMax),
            ("Orca", None, ProviderIcon::Orca),
            // Unknown source & unknown/missing model -> Generic
            ("CustomBot", None, ProviderIcon::Generic),
            ("CustomBot", Some("unknown-v1"), ProviderIcon::Generic),
            ("", None, ProviderIcon::Generic),
        ];
        for (source, model, expected) in cases {
            assert_eq!(
                resolve(source, model),
                expected,
                "resolve({source:?}, {model:?})"
            );
        }
        assert_eq!(classify_source("Chrome 전체"), None);
        assert_eq!(classify_source("Chrome (all)"), None);
    }

    #[test]
    fn multi_provider_tools_prioritize_model_provider_and_place_icon_by_model() {
        assert_eq!(
            resolve("OpenCode", Some("claude-sonnet-4-6")),
            ProviderIcon::Anthropic
        );
        assert_eq!(
            meta_icon_placement("OpenCode", Some("claude-sonnet-4-6")),
            MetaIconPlacement::BeforeModel {
                tool_icon: Some(ProviderIcon::OpenCode),
                model_icon: ProviderIcon::Anthropic,
            }
        );

        assert_eq!(
            resolve("Antigravity", Some("gemini-3-pro")),
            ProviderIcon::Google
        );
        assert_eq!(
            meta_icon_placement("Antigravity", Some("gemini-3-pro")),
            MetaIconPlacement::BeforeModel {
                tool_icon: Some(ProviderIcon::Antigravity),
                model_icon: ProviderIcon::Google,
            }
        );

        assert_eq!(resolve("Cursor IDE", Some("gpt-5")), ProviderIcon::OpenAi);
        assert_eq!(
            meta_icon_placement("Cursor IDE", Some("gpt-5")),
            MetaIconPlacement::BeforeModel {
                tool_icon: Some(ProviderIcon::Cursor),
                model_icon: ProviderIcon::OpenAi,
            }
        );

        // Same provider tool + model keeps one leading icon without duplication.
        assert_eq!(
            meta_icon_placement("Codex", Some("gpt-5.3-codex")),
            MetaIconPlacement::Leading(ProviderIcon::OpenAi)
        );
        assert_eq!(
            meta_icon_placement("Claude Code", Some("claude-opus-4-1")),
            MetaIconPlacement::Leading(ProviderIcon::Anthropic)
        );
        // Unrecognized model on Codex falls back to single leading Codex/OpenAI icon.
        assert_eq!(
            meta_icon_placement("Codex", Some("fixture-model")),
            MetaIconPlacement::Leading(ProviderIcon::OpenAi)
        );
        // Unknown tool with recognized model uses model icon as leading mark.
        assert_eq!(
            meta_icon_placement("CustomCLI", Some("deepseek/deepseek-r1")),
            MetaIconPlacement::Leading(ProviderIcon::DeepSeek)
        );
    }

    #[test]
    fn resolve_with_provider_handles_usage_entries() {
        assert_eq!(
            resolve_with_provider("opencode", Some("anthropic"), Some("claude-sonnet-4-6")),
            ProviderIcon::Anthropic
        );
        assert_eq!(
            resolve_with_provider("opencode", Some("openai"), Some("custom-fine-tune")),
            ProviderIcon::OpenAi
        );
        assert_eq!(
            resolve_with_provider("cursor", Some("x-ai"), Some("grok-3")),
            ProviderIcon::Xai
        );
        assert_eq!(
            resolve_with_provider("warp", None, None),
            ProviderIcon::Generic
        );
        assert_eq!(
            resolve_with_provider("gemini", None, Some("aggregate-requests")),
            ProviderIcon::Google
        );
    }

    #[test]
    fn every_embedded_provider_mark_decodes_with_visible_pixels_in_gpui() {
        let assets = Arc::new(AppAssets);
        let renderer = gpui::SvgRenderer::new(assets.clone());
        let listed = assets.list("providers").expect("list providers assets");

        for icon in ProviderIcon::ALL {
            let path = icon.asset_path();
            assert!(
                listed.iter().any(|entry| entry.as_ref() == path),
                "asset list missing {path}"
            );
            let bytes = assets
                .load(path)
                .expect("asset load")
                .unwrap_or_else(|| panic!("missing embedded provider mark for {:?}", icon));
            let image = if path.ends_with(".png") {
                assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
                let image = super::decode_png(&bytes).expect("provider PNG must decode");
                let size = if icon == ProviderIcon::Kimi { 28 } else { 64 };
                assert_eq!(image.as_bytes(0).unwrap().len(), size * size * 4, "{path}");
                image
            } else {
                let text = std::str::from_utf8(&bytes).expect("utf-8 SVG");
                assert!(
                    text.contains("<svg")
                        && text.contains("viewBox=\"0 0 ")
                        && !text.contains("<image")
                        && !text.contains("href="),
                    "invalid SVG wrapper for {}",
                    icon.slug()
                );
                renderer
                    .render_single_frame(&bytes, 2.)
                    .unwrap_or_else(|err| panic!("usvg/resvg failed for {}: {err}", icon.slug()))
            };
            let raw = image
                .as_bytes(0)
                .unwrap_or_else(|| panic!("no raster frame for {}", icon.slug()));
            // BGRA pixels: alpha is byte 3 of each 4-byte pixel.
            let visible_pixels = raw
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 16)
                .count();
            assert!(
                visible_pixels >= 40,
                "provider icon {} rasterized almost blank ({visible_pixels} visible pixels)",
                icon.slug()
            );
        }

        // Verify fallback delegation to gpui-kit's Lucide icons remains intact.
        let lucide = assets
            .load("icons/activity.svg")
            .expect("load lucide icon")
            .expect("bundled lucide icon must remain available");
        assert!(
            std::str::from_utf8(&lucide)
                .expect("utf-8")
                .contains("<svg")
        );
    }
}
