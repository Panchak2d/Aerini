// Image Generation Node
//
// Providers (config string -> implementation), each in its own file:
//   gpt_image_2 / gpt_image_1 / dalle3 -> OpenAI gpt-image-2. The two older names
//     stay so saved workflows run: OpenAI shut gpt-image-1 down on October 23 2026
//     and DALL-E 3 on May 12 2026. n>1 sends one request per image.
//   nano_banana / imagen4 -> Gemini image model (`model` field). "imagen4" stays as
//     a config name: the Imagen 4 direct API shut down on August 17 2026. Safety
//     blocks and text-only replies arrive as HTTP 200 and become PROMPT_BLOCKED,
//     IMAGE_BLOCKED and NO_IMAGE_RETURNED. gemini-2.5-flash-image's earliest
//     shutdown is March 15 2027 (replacement gemini-3.1-flash-lite-image).
//   flux_pro / flux_2_pro -> Black Forest Labs, async: submit, poll polling_url
//     (the key goes only to an https bfl.ai address), download result.sample
//     (expires in 10 minutes). n>1 loops.
//   a1111 -> Automatic1111 txt2img, local; n is the native batch_size.
//   comfyui -> ComfyUI server, local; the workflow decides how many images it
//     saves, so n is ignored (a log line says so).
// Local providers need no api_key and have their base_url SSRF-checked once.
// Sources: developers.openai.com/api/reference, ai.google.dev/gemini-api/docs
// (deprecations, image-generation), docs.bfl.ml, the Automatic1111 API docs,
// ComfyUI server routes; checked June to November 2026.
//
// Output (DATA CONTRACT):
//   { "files": [{"filename":"...","data":"<raw b64>","mime_type":"image/..."}],
//     "count": N, "source": "<provider-string>" }

mod shared;
mod openai;
mod nanobanana;
mod flux;
mod a1111;
mod comfyui;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::{NodeInput, NodeOutput, NodeType};
use crate::node::{Node, NodePorts, PortArity, PortDefinition, PortPosition};

use self::openai::{gen_gpt_image, GptImageRequest};
use self::nanobanana::{gemini_model_of, gen_nano_banana, GEMINI_MODELS};
use self::flux::{gen_flux, FluxRequest};
use self::a1111::{gen_a1111, A1111Params};
use self::comfyui::gen_comfyui;
use crate::nodes::ai_prompt::extract_port_attachments;
use crate::nodes::util::{cfg_f64_opt, cfg_u64_opt};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

const VALID_PROVIDERS: [&str; 9] = [
    "gpt_image_1", "gpt_image_2", "flux_pro", "flux_2_pro", "nano_banana",
    "imagen4", "dalle3", "a1111", "comfyui",
];

const VALID_PROVIDER_HELP: &str = "gpt_image_1 (->gpt-image-2), gpt_image_2, flux_pro, flux_2_pro, nano_banana, imagen4 (->NanoBanana), dalle3 (->gpt-image-2), a1111, comfyui";

/// Most reference images the OpenAI image edit endpoint takes in one call. The
/// same cap is applied to Gemini, which has no documented limit this node checks.
const MAX_REFERENCE_IMAGES: usize = 16;

fn sends_reference_images(provider: &str) -> bool {
    matches!(provider, "gpt_image_1" | "gpt_image_2" | "dalle3" | "imagen4" | "nano_banana")
}

/// Log line for the two OpenAI names whose model OpenAI has shut down.
fn retired_model_note(provider: &str) -> Option<String> {
    matches!(provider, "gpt_image_1" | "dalle3").then(|| {
        format!("[WARN] {provider} runs gpt-image-2: OpenAI shut gpt-image-1 down on October 23 2026. Choose gpt_image_2 to remove this note.")
    })
}

/// Image type from the first bytes of base64 text: PNG, JPEG, GIF or WebP.
fn sniff_image_mime(b64: &str) -> Option<&'static str> {
    let head = b64.as_bytes().get(..b64.len().min(16) & !3)?;
    let bytes = BASE64.decode(head).ok()?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF8") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Parses the base_url of a local provider: http or https with a host.
fn local_base_url(raw: &str) -> Result<url::Url, NodeError> {
    let invalid = |why: String| NodeError::unrecoverable(
        "INVALID_BASE_URL",
        format!("{why} (for example http://127.0.0.1:7860)"),
    );
    let parsed = url::Url::parse(raw).map_err(|e| invalid(format!("Invalid base_url: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid(format!("base_url scheme '{}' is not permitted. Use http or https.", parsed.scheme())));
    }
    if parsed.host().is_none() {
        return Err(invalid("base_url has no host".to_string()));
    }
    Ok(parsed)
}

fn unknown_provider(name: &str) -> NodeError {
    NodeError::unrecoverable(
        "UNKNOWN_PROVIDER",
        format!("Unknown provider '{}'. Valid: {}", name, VALID_PROVIDER_HELP),
    )
}

fn provider_of(cfg: &Value) -> Result<&str, NodeError> {
    match cfg["provider"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
        None => Err(NodeError::unrecoverable(
            "MISSING_PROVIDER",
            format!("provider is required. Valid: {}", VALID_PROVIDER_HELP),
        )),
        Some(p) if VALID_PROVIDERS.contains(&p) => Ok(p),
        Some(p) => Err(unknown_provider(p)),
    }
}

fn cfg_clamped_u64(cfg: &Value, key: &str, default: u64, lo: u64, hi: u64) -> Result<u64, NodeError> {
    Ok(cfg_u64_opt(&cfg[key], key)?.unwrap_or(default).clamp(lo, hi))
}

pub struct ImageGenNode;

#[async_trait]
impl Node for ImageGenNode {
    fn type_id(&self) -> &'static str { "image_gen" }
    fn display_name(&self) -> &'static str { "Image Generation" }
    fn node_type(&self) -> NodeType { NodeType::Ai }
    fn version(&self) -> &'static str { "1.0.0" }
    fn description(&self) -> &'static str {
        "Generate images from a text prompt. Cloud: GPT Image 1/2 (OpenAI), Nano Banana/Gemini (Google), Flux Pro/2 Pro (BFL). Local: Automatic1111, ComfyUI."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["provider"],
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Image generation prompt. Required for every provider except comfyui, where the text lives in the workflow JSON."
                },
                "provider": {
                    "type": "string",
                    "enum": ["gpt_image_1", "gpt_image_2", "flux_pro", "flux_2_pro", "imagen4", "nano_banana", "dalle3", "a1111", "comfyui"],
                    "description": "Provider. gpt_image_2 recommended for cloud. a1111/comfyui for local inference. gpt_image_1 and dalle3 run gpt-image-2, because OpenAI shut gpt-image-1 down on 2026-10-23. imagen4/nano_banana -> NanoBanana (legacy aliases)."
                },
                "n": {
                    "type": "number",
                    "description": "Images to generate (1-4, default 1). GPT Image, NanoBanana and Flux send one request per image; a1111 sends one batch. Not used by comfyui: the workflow decides."
                },
                "size": {
                    "type": "string",
                    "description": "GPT Image only. gpt_image_1: 1024x1024|1536x1024|1024x1536|auto. gpt_image_2: WxH divisible by 16, or same presets. Default: 1024x1024"
                },
                "quality": {
                    "type": "string",
                    "enum": ["auto", "low", "medium", "high"],
                    "description": "GPT Image only. Default: auto"
                },
                "model": {
                    "type": "string",
                    "enum": GEMINI_MODELS,
                    "description": "NanoBanana / Gemini only. Default gemini-2.5-flash-image, which Google shuts down on March 15 2027. gemini-nano-banana-2.1 and gemini-3.1-flash-lite-image (1K images only) are Google's replacements; Google's docs do not confirm they work through this node's request, so a refusal comes back as an API error with Google's message."
                },
                "aspect_ratio": {
                    "type": "string",
                    "description": "NanoBanana / Gemini only. Supported: 1:1 1:4 1:8 2:3 3:2 3:4 4:1 4:3 4:5 5:4 8:1 9:16 16:9 21:9. Default: 1:1"
                },
                "width": {
                    "type": "number",
                    "description": "flux_pro: 256-1440 rounded to nearest 32. flux_2_pro: min 64. a1111: 64-2048 rounded to nearest 8. Not used by other providers. Default: 1024 (a1111: 512)"
                },
                "height": {
                    "type": "number",
                    "description": "flux_pro: 256-1440 rounded to nearest 32. flux_2_pro: min 64. a1111: 64-2048 rounded to nearest 8. Not used by other providers. Default: 768 (flux_pro) / 1024 (flux_2_pro) / 512 (a1111)"
                },
                "api_key": {
                    "type": "string",
                    "description": "API key from Connections. OpenAI key for GPT Image; Google AI key for NanoBanana; BFL key for Flux. Not used for a1111 or comfyui."
                },
                "base_url": {
                    "type": "string",
                    "description": "Local provider base URL (a1111/comfyui). e.g. http://127.0.0.1:7860 for a1111, http://127.0.0.1:8188 for comfyui. May embed credentials: http://user:pass@host:port"
                },
                "negative_prompt": {
                    "type": "string",
                    "description": "a1111 only. Things to exclude from the image."
                },
                "steps": {
                    "type": "number",
                    "description": "a1111 only. Sampling steps (1-150, default 20)."
                },
                "cfg_scale": {
                    "type": "number",
                    "description": "a1111 only. Classifier-free guidance scale (default 7.0)."
                },
                "username": {
                    "type": "string",
                    "description": "a1111 only. Basic auth username. Overrides any username in base_url."
                },
                "password": {
                    "type": "string",
                    "description": "a1111 only. Basic auth password. Overrides any password in base_url."
                },
                "timeout_seconds": {
                    "type": "number",
                    "description": "a1111 only. HTTP request timeout in seconds. Raise for large batch_size or high step counts on slower hardware. Default 300, max 1800 (30 min)."
                },
                "workflow": {
                    "type": "object",
                    "description": "comfyui only. Workflow in ComfyUI API format (export via Settings → Enable Dev Mode → Save API Format)."
                }
            }
        })
    }

    fn output_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "files":  { "type": "array",  "description": "Generated images as media objects" },
                "count":  { "type": "number", "description": "Number of images successfully generated" },
                "source": { "type": "string", "description": "Provider string that generated the images" }
            }
        })
    }

    fn ports(&self) -> NodePorts {
        NodePorts {
            inputs: vec![
                PortDefinition { id: "input".to_string(),            label: "In".to_string(),               position: PortPosition::Left,  port_type: None, arity: PortArity::Single },
                PortDefinition { id: "reference_images".to_string(), label: "Reference Images".to_string(), position: PortPosition::Left,  port_type: Some("files".to_string()), arity: PortArity::Single },
            ],
            outputs: vec![
                PortDefinition { id: "output".to_string(), label: "Out".to_string(), position: PortPosition::Right, port_type: None, arity: PortArity::Single },
            ],
        }
    }

    async fn execute(&self, input: NodeInput) -> NodeOutput {
        let cfg = &input.input;

        // Provider first: local providers skip the api_key and comfyui the prompt.
        let provider = match provider_of(cfg) {
            Ok(p)  => p,
            Err(e) => return NodeOutput::failure(e),
        };
        let is_local = matches!(provider, "a1111" | "comfyui");

        let prompt = match cfg["prompt"].as_str() {
            Some(p) if !p.trim().is_empty() => p.to_string(),
            _ => {
                if provider == "comfyui" {
                    String::new()
                } else {
                    return NodeOutput::failure(NodeError::unrecoverable("MISSING_PROMPT", "prompt is required"));
                }
            }
        };

        let api_key = if !is_local {
            match cfg["api_key"].as_str() {
                Some(k) if !k.trim().is_empty() => k.to_string(),
                _ => return NodeOutput::failure(NodeError::unrecoverable("MISSING_API_KEY", "api_key is required -- add one in Connections")),
            }
        } else {
            String::new()
        };

        let n = match cfg_clamped_u64(cfg, "n", 1, 1, 4) {
            Ok(v) => v as usize,
            Err(e) => return NodeOutput::failure(e),
        };

        // The "Reference Images" port arrives as config["reference_images_expr"].
        let ref_images = extract_port_attachments(&cfg["reference_images_expr"]);

        if sends_reference_images(provider) && ref_images.len() > MAX_REFERENCE_IMAGES {
            return NodeOutput::failure(NodeError::unrecoverable(
                "TOO_MANY_REFERENCE_IMAGES",
                format!("{} reference images were given; {} accepts at most {}.", ref_images.len(), provider, MAX_REFERENCE_IMAGES),
            ));
        }

        // Dropping the call on cancel stops polling and, for comfyui, cancels the job.
        let generate = run_provider(provider, cfg, prompt, api_key, n, ref_images);
        match &input.cancel_token {
            Some(token) => tokio::select! {
                _ = token.cancelled() => NodeOutput::failure(NodeError::unrecoverable(
                    crate::executor::CANCEL_ERROR_CODE,
                    "Run cancelled by user",
                )),
                out = generate => out,
            },
            None => generate.await,
        }
    }
}

/// Calls the chosen provider. Early returns are the provider's own config errors.
async fn run_provider(
    provider: &str,
    cfg: &Value,
    prompt: String,
    api_key: String,
    n: usize,
    ref_images: Vec<Value>,
) -> NodeOutput {
    match provider {
        // -- NanoBanana / Gemini -----------------------------------------
        // "imagen4" is a legacy config alias preserved for saved-workflow compat.
        "imagen4" | "nano_banana" => {
            let model = match gemini_model_of(cfg) {
                Ok(m)  => m,
                Err(e) => return NodeOutput::failure(e),
            };
            let aspect = cfg["aspect_ratio"].as_str().unwrap_or("1:1").to_string();
            gen_nano_banana(crate::provider::shared_remote_ai_client(), model, &prompt, n, &aspect, &api_key, &ref_images, provider).await
        }

        // -- OpenAI GPT Image 2 ------------------------------------------
        // "gpt_image_1" and "dalle3" are older names for the same call.
        // output.source preserves the config name for workflow compat.
        "gpt_image_1" | "gpt_image_2" | "dalle3" => {
            let size    = cfg["size"].as_str().unwrap_or("1024x1024").to_string();
            let quality = cfg["quality"].as_str().unwrap_or("auto").to_string();
            let mut out = gen_gpt_image(crate::provider::shared_remote_ai_client(), GptImageRequest {
                model: "gpt-image-2", source: provider, prompt: &prompt, n, size: &size, quality: &quality, api_key: &api_key, ref_images: &ref_images,
            }).await;
            if let Some(note) = retired_model_note(provider) {
                out.logs.insert(0, note);
            }
            out
        }

        // -- BFL FLUX1.1 [pro] -------------------------------------------
        "flux_pro" => {
            let raw_w = match cfg_clamped_u64(cfg, "width", 1024, 256, 1440) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let raw_h = match cfg_clamped_u64(cfg, "height", 768, 256, 1440) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            // flux-pro-1.1 requires width and height as multiples of 32
            let width  = round_to_multiple(raw_w, 32);
            let height = round_to_multiple(raw_h, 32);
            let mut out = gen_flux(crate::provider::shared_remote_ai_client(), FluxRequest {
                endpoint: "/v1/flux-pro-1.1", source: "flux_pro", prompt: &prompt, width, height, api_key: &api_key,
            }, n).await;
            if !ref_images.is_empty() {
                out.logs.insert(0, "[WARN] reference_images ignored: flux_pro does not support image input. Use nano_banana or gpt_image_2 for image editing.".to_string());
            }
            out
        }

        // -- BFL FLUX.2 [pro] --------------------------------------------
        "flux_2_pro" => {
            let width = match cfg_clamped_u64(cfg, "width", 1024, 64, 4096) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let height = match cfg_clamped_u64(cfg, "height", 1024, 64, 4096) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let mut out = gen_flux(crate::provider::shared_remote_ai_client(), FluxRequest {
                endpoint: "/v1/flux-2-pro", source: "flux_2_pro", prompt: &prompt, width, height, api_key: &api_key,
            }, n).await;
            if !ref_images.is_empty() {
                out.logs.insert(0, "[WARN] reference_images ignored: this node does not send reference images to flux_2_pro. Use nano_banana or gpt_image_2 for image editing.".to_string());
            }
            out
        }

        // -- Automatic1111 / Stable Diffusion WebUI (local) ---------------
        "a1111" => {
            let base_url = match cfg["base_url"].as_str() {
                Some(u) if !u.trim().is_empty() => u.trim().to_string(),
                _ => return NodeOutput::failure(NodeError::unrecoverable(
                    "MISSING_BASE_URL",
                    "base_url is required for a1111 (e.g. http://127.0.0.1:7860)",
                )),
            };
            let neg       = cfg["negative_prompt"].as_str().unwrap_or("").to_string();
            let raw_w = match cfg_clamped_u64(cfg, "width", 512, 64, 2048) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let raw_h = match cfg_clamped_u64(cfg, "height", 512, 64, 2048) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let width  = round_to_multiple(raw_w, 8);
            let height = round_to_multiple(raw_h, 8);
            let size_note = ((width, height) != (raw_w, raw_h)).then(|| {
                format!("a1111 size {raw_w}x{raw_h} adjusted to {width}x{height} (multiple of 8)")
            });
            let steps = match cfg_clamped_u64(cfg, "steps", 20, 1, 150) {
                Ok(v) => v as u32,
                Err(e) => return NodeOutput::failure(e),
            };
            let cfg_scale = match cfg_f64_opt(&cfg["cfg_scale"], "cfg_scale") {
                Ok(v) => v.unwrap_or(7.0),
                Err(e) => return NodeOutput::failure(e),
            };
            let username  = cfg["username"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
            let password  = cfg["password"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
            let timeout_secs = match cfg_clamped_u64(cfg, "timeout_seconds", 300, 10, 1800) {
                Ok(v) => v,
                Err(e) => return NodeOutput::failure(e),
            };
            let mut out = gen_a1111(crate::provider::shared_ai_client(), A1111Params {
                base_url, prompt, negative_prompt: neg, n, width, height, steps, cfg_scale, username, password, timeout_secs,
            }).await;
            if let Some(note) = size_note {
                out.logs.insert(0, note);
            }
            if !ref_images.is_empty() {
                out.logs.insert(0, "[WARN] reference_images ignored: a1111 txt2img does not support image input. Use nano_banana or gpt_image_2 for image editing.".to_string());
            }
            out
        }

        // -- ComfyUI (local) ---------------------------------------------
        "comfyui" => {
            let base_url = match cfg["base_url"].as_str() {
                Some(u) if !u.trim().is_empty() => u.trim().to_string(),
                _ => return NodeOutput::failure(NodeError::unrecoverable(
                    "MISSING_BASE_URL",
                    "base_url is required for comfyui (e.g. http://127.0.0.1:8188)",
                )),
            };
            let workflow = match cfg.get("workflow") {
                Some(w) if !w.is_null() && w.as_object().map(|m| !m.is_empty()).unwrap_or(false) => w.clone(),
                _ => return NodeOutput::failure(NodeError::unrecoverable(
                    "MISSING_WORKFLOW",
                    "workflow is required for comfyui -- export your workflow in API format via Settings → Enable Dev Mode → Save (API Format)",
                )),
            };
            let mut out = gen_comfyui(crate::provider::shared_ai_client(), &base_url, workflow).await;
            if n > 1 {
                out.logs.insert(0, "[WARN] n ignored: comfyui returns the images its workflow saves. Set the batch size inside the workflow.".to_string());
            }
            if !ref_images.is_empty() {
                out.logs.insert(0, "[WARN] reference_images ignored: comfyui does not support image input via this port. Embed image nodes directly in your ComfyUI workflow JSON.".to_string());
            }
            out
        }

        other => NodeOutput::failure(unknown_provider(other)),
    }
}

/// Nearest multiple of `step`; a tie rounds up.
fn round_to_multiple(raw: u32, step: u32) -> u32 {
    ((raw + step / 2) / step) * step
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_round_to_the_nearest_multiple_and_ties_go_up() {
        assert_eq!(round_to_multiple(515, 8), 512);
        assert_eq!(round_to_multiple(516, 8), 520);
        assert_eq!(round_to_multiple(512, 8), 512);
        assert_eq!(round_to_multiple(64, 8), 64);
        assert_eq!(round_to_multiple(1439, 32), 1440);
        assert_eq!(round_to_multiple(1423, 32), 1408);
        assert_eq!(round_to_multiple(1424, 32), 1440);
        assert_eq!(round_to_multiple(1440, 32), 1440);
    }

    use super::*;
    use crate::model::ExecutionContext;

    async fn run(cfg: Value) -> NodeOutput {
        ImageGenNode
            .execute(NodeInput {
                resolved_credentials: std::collections::HashMap::new(),
                cancel_token: None,
                node_id:      "test_node".to_string(),
                workflow_id:  String::new(),
                execution_id: "exec".to_string(),
                input:        cfg,
                context:      ExecutionContext::default(),
            })
            .await
    }

    fn code(out: &NodeOutput) -> String {
        out.error.as_ref().expect("must fail").code.clone()
    }

    #[tokio::test]
    async fn an_unknown_provider_is_reported_before_the_missing_key_and_names_the_valid_ones() {
        let out = run(json!({ "provider": "dall-e", "prompt": "a cat" })).await;
        assert_eq!(code(&out), "UNKNOWN_PROVIDER");
        let e = out.error.unwrap();
        assert!(!e.recoverable);
        assert!(e.message.contains("dall-e") && e.message.contains("gpt_image_1") && e.message.contains("comfyui"), "{}", e.message);
    }

    #[tokio::test]
    async fn a_missing_or_blank_provider_fails_instead_of_defaulting() {
        for cfg in [json!({ "prompt": "a cat", "api_key": "k" }), json!({ "provider": "  ", "prompt": "a cat", "api_key": "k" })] {
            let out = run(cfg).await;
            assert_eq!(code(&out), "MISSING_PROVIDER");
            assert!(out.error.unwrap().message.contains("gpt_image_1"));
        }
    }

    #[tokio::test]
    async fn a_known_provider_still_gets_the_prompt_and_key_checks() {
        assert_eq!(code(&run(json!({ "provider": "flux_pro" })).await), "MISSING_PROMPT");
        assert_eq!(code(&run(json!({ "provider": "flux_pro", "prompt": "a cat" })).await), "MISSING_API_KEY");
    }

    #[tokio::test]
    async fn an_unknown_gemini_model_fails_before_any_request_is_sent() {
        let out = run(json!({ "provider": "nano_banana", "prompt": "a cat", "api_key": "k", "model": "gemini-9" })).await;
        assert_eq!(code(&out), "UNKNOWN_MODEL");
    }

    #[test]
    fn every_schema_provider_is_known_and_prompt_is_not_required_by_the_schema() {
        let schema = ImageGenNode.input_schema();
        let listed: Vec<&str> = schema["properties"]["provider"]["enum"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert_eq!(listed.len(), VALID_PROVIDERS.len());
        assert!(listed.iter().all(|p| VALID_PROVIDERS.contains(p)));
        assert_eq!(schema["required"], json!(["provider"]));
    }

    #[test]
    fn the_image_type_is_read_from_the_first_bytes() {
        let enc = |b: &[u8]| BASE64.encode(b);
        assert_eq!(sniff_image_mime(&enc(b"\x89PNG\r\n\x1a\nabcd")), Some("image/png"));
        assert_eq!(sniff_image_mime(&enc(&[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3])), Some("image/jpeg"));
        assert_eq!(sniff_image_mime(&enc(b"GIF89a....")), Some("image/gif"));
        assert_eq!(sniff_image_mime(&enc(b"RIFF\0\0\0\0WEBPVP8 ")), Some("image/webp"));
        assert_eq!(sniff_image_mime(&enc(b"plain text, not an image")), None);
        assert_eq!(sniff_image_mime(""), None);
        assert_eq!(sniff_image_mime("é!"), None);
    }

    #[test]
    fn a_local_base_url_must_be_http_or_https_with_a_host() {
        assert!(local_base_url("http://127.0.0.1:7860").is_ok());
        assert!(local_base_url("https://gpu.lan/x").is_ok());
        for bad in ["", "127.0.0.1:7860", "localhost:7860", "ftp://host", "file:///tmp/x"] {
            assert_eq!(local_base_url(bad).expect_err(bad).code, "INVALID_BASE_URL", "{bad}");
        }
    }

    #[tokio::test]
    async fn more_than_sixteen_reference_images_fail_before_any_request() {
        let refs: Vec<Value> = (0..17).map(|_| json!({ "data": "AAAA", "mime_type": "image/png" })).collect();
        for provider in ["gpt_image_2", "nano_banana"] {
            let out = run(json!({ "provider": provider, "prompt": "p", "api_key": "k", "reference_images_expr": refs })).await;
            assert_eq!(code(&out), "TOO_MANY_REFERENCE_IMAGES", "{provider}");
        }
        assert!(!sends_reference_images("flux_pro") && !sends_reference_images("a1111") && !sends_reference_images("comfyui"));
    }

    #[test]
    fn only_the_two_retired_openai_names_carry_the_model_note() {
        for p in ["gpt_image_1", "dalle3"] {
            let note = retired_model_note(p).expect(p);
            assert!(note.contains(p) && note.contains("gpt-image-2"), "{note}");
        }
        assert!(retired_model_note("gpt_image_2").is_none());
    }

    #[tokio::test]
    async fn a_cancelled_run_ends_at_once_while_the_server_is_still_working() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            let _held = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let token = tokio_util::sync::CancellationToken::new();
        let canceller = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            canceller.cancel();
        });
        let started = std::time::Instant::now();
        let out = ImageGenNode
            .execute(NodeInput {
                resolved_credentials: std::collections::HashMap::new(),
                cancel_token: Some(token),
                node_id: "n".to_string(),
                workflow_id: String::new(),
                execution_id: "e".to_string(),
                input: json!({ "provider": "a1111", "prompt": "p", "base_url": format!("http://127.0.0.1:{port}") }),
                context: ExecutionContext::default(),
            })
            .await;
        assert_eq!(code(&out), crate::executor::CANCEL_ERROR_CODE);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
