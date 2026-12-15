use std::collections::HashMap;
use super::{AuthStyle, Capability, ProviderRecord};

const TEXT: &[Capability] = &[Capability::TextGen];
const IMAGE: &[Capability] = &[Capability::ImageGen];
const OPENAI_URL: &str = "https://api.openai.com/v1";
const GEMINI_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const BFL_URL: &str = "https://api.bfl.ai";

fn record(
    id: &'static str,
    display_name: &'static str,
    capabilities: &'static [Capability],
    default_base_url: &'static str,
    auth_style: AuthStyle,
    requires_key: bool,
) -> ProviderRecord {
    ProviderRecord { id, display_name, capabilities, default_base_url, auth_style, requires_key, extra_headers: &[] }
}

/// The built-in provider records. Ids match the values stored in workflow JSON, so never rename one.
///
/// `dalle3`, `gpt_image_1` and `imagen4` name models retired upstream; the ids stay registered so
/// saved workflows still resolve.
pub(super) fn built_in() -> HashMap<&'static str, ProviderRecord> {
    let goog = || AuthStyle::HeaderKey("x-goog-api-key");
    let anthropic = ProviderRecord {
        extra_headers: &[("anthropic-version", "2023-06-01")],
        ..record("anthropic", "Anthropic", TEXT, "https://api.anthropic.com", AuthStyle::HeaderKey("x-api-key"), true)
    };
    [
        record("openai", "OpenAI", TEXT, OPENAI_URL, AuthStyle::BearerToken, false),
        anthropic,
        record("gemini", "Google Gemini", &[Capability::TextGen, Capability::ImageGen], GEMINI_URL, goog(), true),
        record("local", "Local Model (local)", TEXT, "", AuthStyle::BearerToken, false),
        record("gpt_image_1", "GPT Image 1", IMAGE, OPENAI_URL, AuthStyle::BearerToken, true),
        record("gpt_image_2", "GPT Image 2", IMAGE, OPENAI_URL, AuthStyle::BearerToken, true),
        record("dalle3", "DALL-E 3 (legacy alias → GPT Image 1)", IMAGE, OPENAI_URL, AuthStyle::BearerToken, true),
        record("nano_banana", "NanoBanana (Gemini Flash Image)", IMAGE, GEMINI_URL, goog(), true),
        record("imagen4", "Imagen 4 (legacy alias → NanoBanana)", IMAGE, GEMINI_URL, goog(), true),
        record("flux_pro", "FLUX1.1 [pro]", IMAGE, BFL_URL, AuthStyle::HeaderKey("x-key"), true),
        record("flux_2_pro", "FLUX.2 [pro]", IMAGE, BFL_URL, AuthStyle::HeaderKey("x-key"), true),
        record("a1111", "Automatic1111 (local)", IMAGE, "", AuthStyle::BasicAuth, false),
        record("comfyui", "ComfyUI (local)", IMAGE, "", AuthStyle::None, false),
    ]
    .into_iter()
    .map(|r| (r.id, r))
    .collect()
}
