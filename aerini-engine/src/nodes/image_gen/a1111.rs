use chrono::Utc;
use serde_json::{json, Value};

use crate::error::NodeError;
use crate::model::NodeOutput;
use crate::nodes::util::{
    check_host_ssrf_from_url, read_json_response_capped, SsrfPolicy, MAX_JSON_RESPONSE_BYTES,
};

use super::shared::{mime_to_ext, network_err, strip_data_uri_prefix};

// -- Automatic1111 / Stable Diffusion WebUI -----------------------------------
//
// One POST with batch_size=n. With batch_size > 1 and return_grid on (the
// default) the reply lists the grid image first; info.index_of_first_image says
// where the real images start. Images may carry a data: URI prefix.
// timeout_secs replaces the shared client's 120s for this request only: local
// batches can run longer.
// The server encodes by its samples_format setting, so the file type is read
// from the image bytes. A timeout or cancel only closes the connection: the
// interrupt endpoint stops whatever job is running, possibly someone else's.

pub(super) struct A1111Params {
    pub(super) base_url:        String,
    pub(super) prompt:          String,
    pub(super) negative_prompt: String,
    pub(super) n:               usize,
    pub(super) width:           u32,
    pub(super) height:          u32,
    pub(super) steps:           u32,
    pub(super) cfg_scale:       f64,
    pub(super) username:        Option<String>,
    pub(super) password:        Option<String>,
    pub(super) timeout_secs:    u64,
}

/// Decodes the `%XX` escapes of a URL's user or password part. The url crate
/// hands those parts back still escaped; anything that is not an escape stays.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = (bytes[i] == b'%' && i + 2 < bytes.len())
            .then(|| {
                let hi = (bytes[i + 1] as char).to_digit(16)?;
                let lo = (bytes[i + 2] as char).to_digit(16)?;
                Some((hi * 16 + lo) as u8)
            })
            .flatten();
        match escape {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn response_read_error(status: u16, e: String) -> NodeError {
    if e.contains("MB limit") {
        return NodeError::unrecoverable(
            "RESPONSE_TOO_LARGE",
            format!(
                "A1111 returned more image data than the {} MB response limit, so every image of this run was discarded. Lower n, width or height. ({})",
                MAX_JSON_RESPONSE_BYTES / (1024 * 1024),
                e
            ),
        );
    }
    crate::nodes::util::provider_error(status, "PARSE_ERROR", e)
}

fn first_real_image_index(json: &Value, images_len: usize) -> usize {
    let info = match &json["info"] {
        Value::String(text) => serde_json::from_str::<Value>(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    match info["index_of_first_image"].as_u64() {
        Some(i) if (i as usize) < images_len => i as usize,
        _ => 0,
    }
}

pub(super) async fn gen_a1111(client: reqwest::Client, p: A1111Params) -> NodeOutput {
    let parsed = match super::local_base_url(&p.base_url) {
        Ok(u)  => u,
        Err(e) => return NodeOutput::failure(e),
    };

    // base_url is the user's explicit choice of a local server, so loopback and
    // private hosts are allowed; link-local, cloud metadata and RFC 6598 stay blocked.
    if let Err(e) = check_host_ssrf_from_url(&p.base_url, SsrfPolicy::AllowLocal).await {
        return NodeOutput::failure(NodeError::unrecoverable("SSRF_BLOCKED", e));
    }

    // Extract URL-embedded credentials; explicit config fields take priority.
    let url_user = percent_decode(parsed.username());
    let url_pass = parsed.password().map(percent_decode);

    let auth_user = p.username.filter(|s| !s.is_empty())
        .or(if url_user.is_empty() { None } else { Some(url_user) });
    let auth_pass = p.password.filter(|s| !s.is_empty()).or(url_pass);

    // Build endpoint URL without embedded credentials.
    let mut clean = parsed.clone();
    clean.set_username("").ok();
    clean.set_password(None).ok();
    let endpoint = format!("{}/sdapi/v1/txt2img", clean.as_str().trim_end_matches('/'));

    let ts   = Utc::now().timestamp_millis();
    let body = json!({
        "prompt":          p.prompt,
        "negative_prompt": p.negative_prompt,
        "width":           p.width,
        "height":          p.height,
        "steps":           p.steps,
        "cfg_scale":       p.cfg_scale,
        "batch_size":      p.n
    });

    let mut req = client.post(&endpoint)
        .json(&body)
        .timeout(std::time::Duration::from_secs(p.timeout_secs));
    if let Some(user) = auth_user {
        req = req.basic_auth(user, auth_pass);
    }

    let resp = match req.send().await {
        Ok(r)  => r,
        Err(e) => return NodeOutput::failure(network_err(e)),
    };

    let status = resp.status().as_u16();
    let json: Value = match read_json_response_capped(resp).await {
        Ok(v)  => v,
        Err(e) => return NodeOutput::failure(response_read_error(status, e)),
    };

    if status >= 400 {
        let detail = json["detail"].as_str()
            .or_else(|| json["error"].as_str())
            .unwrap_or("Unknown error")
            .to_string();
        return NodeOutput::failure(match status {
            401 | 403 => NodeError::unrecoverable(
                "AUTH_FAILED",
                "A1111 authentication failed. Check username/password or --api-auth on the server.",
            ),
            422 => NodeError::unrecoverable("VALIDATION_ERROR", format!("A1111 validation error: {}", detail)),
            _   => NodeError::unrecoverable("API_ERROR", format!("A1111 error {}: {}", status, detail)),
        });
    }

    let images = match json["images"].as_array() {
        Some(arr) if !arr.is_empty() => arr,
        _ => return NodeOutput::failure(NodeError::unrecoverable(
            "EMPTY_RESPONSE",
            "A1111 returned no images",
        )),
    };

    let mut files: Vec<Value>  = Vec::new();
    let mut logs:  Vec<String> = Vec::new();

    let first = first_real_image_index(&json, images.len());
    if first > 0 {
        logs.push(format!("A1111 grid image skipped ({} entries before the first real image)", first));
    }
    let images = &images[first..];

    for (i, item) in images.iter().enumerate() {
        match item.as_str() {
            Some(b64) => {
                let clean_b64 = strip_data_uri_prefix(b64);
                if clean_b64.is_empty() {
                    logs.push(format!("A1111 image {} empty -- skipped", i));
                    continue;
                }
                let mime = super::sniff_image_mime(clean_b64).unwrap_or("image/png");
                let filename = format!("a1111_{}_{}.{}", ts, i, mime_to_ext(mime));
                files.push(json!({
                    "filename":  filename,
                    "data":      clean_b64,
                    "mime_type": mime
                }));
                logs.push(format!("A1111 image {}/{} generated", i + 1, images.len()));
            }
            None => logs.push(format!("A1111 image {} not a string -- skipped", i)),
        }
    }

    if files.is_empty() {
        return NodeOutput::failure_with_logs(
            NodeError::unrecoverable("EMPTY_RESPONSE", "A1111 returned no valid base64 images"),
            logs,
        );
    }

    NodeOutput::success_with_logs(
        json!({ "files": files, "count": files.len(), "source": "a1111" }),
        logs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_entries_before_index_of_first_image_are_skipped() {
        let json = json!({ "images": ["grid", "a", "b"], "info": "{\"index_of_first_image\": 1}" });
        assert_eq!(first_real_image_index(&json, 3), 1);
        let as_object = json!({ "images": ["grid", "a"], "info": { "index_of_first_image": 1 } });
        assert_eq!(first_real_image_index(&as_object, 2), 1);
    }

    #[test]
    fn missing_unreadable_or_out_of_range_info_skips_nothing() {
        for info in [json!(null), json!("not json"), json!("{}"), json!("{\"index_of_first_image\": 0}"), json!("{\"index_of_first_image\": 5}")] {
            let json = json!({ "images": ["a", "b"], "info": info });
            assert_eq!(first_real_image_index(&json, 2), 0, "{}", json["info"]);
        }
    }

    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    use std::sync::{Arc, Mutex};

    async fn capture_mock(body: String) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                log.lock().expect("log").push(String::from_utf8_lossy(&buf[..n]).to_string());
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(raw.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("{port}"), seen)
    }

    fn params(base_url: String) -> A1111Params {
        A1111Params {
            base_url, prompt: "p".into(), negative_prompt: String::new(), n: 1, width: 64, height: 64,
            steps: 1, cfg_scale: 7.0, username: None, password: None, timeout_secs: 10,
        }
    }

    fn client() -> reqwest::Client { reqwest::Client::new() }

    #[test]
    fn percent_escapes_decode_and_stray_percent_signs_stay() {
        assert_eq!(percent_decode("p%40ss%3Aw%2Bd"), "p@ss:w+d");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zzb%4"), "a%zzb%4");
        assert_eq!(percent_decode("%C3%A9"), "é");
    }

    #[tokio::test]
    async fn url_credentials_are_decoded_before_basic_auth() {
        let png = BASE64.encode(b"\x89PNG\r\n\x1a\nxxxx");
        let (port, seen) = capture_mock(format!(r#"{{"images":["{png}"]}}"#)).await;
        let out = gen_a1111(client(), params(format!("http://us%40er:p%40ss%3Aw%2Bd@127.0.0.1:{port}"))).await;
        assert!(out.error.is_none(), "{:?}", out.error);
        let request = seen.lock().expect("log")[0].to_ascii_lowercase();
        let expected = format!("authorization: basic {}", BASE64.encode("us@er:p@ss:w+d")).to_ascii_lowercase();
        assert!(request.contains(&expected), "{request}");
    }

    #[tokio::test]
    async fn the_image_type_follows_the_bytes_not_a_fixed_png() {
        let jpeg = BASE64.encode([0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0]);
        let junk = BASE64.encode(b"not an image at all");
        let (port, _) = capture_mock(format!(r#"{{"images":["{jpeg}","{junk}"]}}"#)).await;
        let out = gen_a1111(client(), params(format!("http://127.0.0.1:{port}"))).await;
        let files = out.output.expect("ok")["files"].clone();
        assert_eq!(files[0]["mime_type"], "image/jpeg");
        assert!(files[0]["filename"].as_str().unwrap().ends_with(".jpg"));
        assert_eq!(files[1]["mime_type"], "image/png");
        assert!(files[1]["filename"].as_str().unwrap().ends_with(".png"));
    }

    #[tokio::test]
    async fn a_reply_over_the_size_cap_is_response_too_large_with_advice() {
        let (port, _) = capture_mock("x".repeat(11 * 1024 * 1024)).await;
        let out = gen_a1111(client(), params(format!("http://127.0.0.1:{port}"))).await;
        let e = out.error.expect("must fail");
        assert_eq!(e.code, "RESPONSE_TOO_LARGE");
        assert!(e.message.contains("Lower n"), "{}", e.message);
    }

    #[tokio::test]
    async fn a_base_url_that_is_not_a_url_is_invalid_base_url_not_an_ssrf_block() {
        for bad in ["not a url", "localhost:7860", "ftp://127.0.0.1"] {
            let e = gen_a1111(client(), params(bad.to_string())).await.error.expect("must fail");
            assert_eq!(e.code, "INVALID_BASE_URL", "{bad}: {}", e.message);
        }
    }
}
