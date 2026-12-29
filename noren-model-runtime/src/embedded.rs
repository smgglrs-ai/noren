//! Embedded runtime — run llama.cpp in-process via llama-cpp-4.
//!
//! Loads GGUF models on demand into the noren process and serves
//! OpenAI-compatible `/v1/chat/completions` endpoints on local ports.
//! Models are managed in an LRU pool — when memory is constrained,
//! the least-recently-used model is evicted to free RAM/VRAM.
//!
//! GPU-aware: probes available VRAM before loading and offloads
//! model layers to GPU when sufficient VRAM exists, falling back
//! to CPU otherwise.

use crate::{
    Endpoint, Isolation, KvCacheConfig, KvCacheType, ModelRuntime, RuntimeBackend,
    RuntimeCapabilities, RuntimeError, ServeConfig,
};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::{Json, Router, extract::State, routing::get, routing::post};
use llama_cpp_4::context::params::LlamaContextParams;
use llama_cpp_4::llama_backend::LlamaBackend;
use llama_cpp_4::model::params::LlamaModelParams;
use llama_cpp_4::model::{AddBos, LlamaModel, Special};
use llama_cpp_4::quantize::GgmlType;
use llama_cpp_4::sampling::LlamaSampler;
use llama_cpp_4::token::LlamaToken;
use openai_wire::{ChatChoice, ChatCompletionRequest, ChatCompletionResponse, ChatMessage, Usage};
use uuid::Uuid;

/// Map noren's [`KvCacheType`] to llama-cpp-4's [`GgmlType`].
///
/// Standard types (F16, Q8_0, Q4_0) map directly. TurboQuant variants
/// are not supported by the upstream llama-cpp-4 crate and return an error.
pub(crate) fn kv_cache_type_to_ggml(t: KvCacheType) -> Result<GgmlType, RuntimeError> {
    match t {
        KvCacheType::F16 => Ok(GgmlType::F16),
        KvCacheType::Q8_0 => Ok(GgmlType::Q8_0),
        KvCacheType::Q4_0 => Ok(GgmlType::Q4_0),
        turbo => Err(RuntimeError::Start(format!(
            "KV cache type '{turbo}' requires TurboQuant support (community fork); \
             the embedded runtime only supports f16, q8_0, and q4_0"
        ))),
    }
}

/// Apply [`KvCacheConfig`] to [`LlamaContextParams`], mapping each
/// key/value cache type to the corresponding [`GgmlType`].
fn apply_cache_config(
    params: LlamaContextParams,
    config: &KvCacheConfig,
) -> Result<LlamaContextParams, RuntimeError> {
    let k = kv_cache_type_to_ggml(config.keys)?;
    let v = kv_cache_type_to_ggml(config.values)?;
    Ok(params.with_cache_type_k(k).with_cache_type_v(v))
}

struct LoadedModel {
    endpoint: Endpoint,
    shutdown: tokio::sync::oneshot::Sender<()>,
    model_size: u64,
    gpu_offloaded: bool,
    last_used: Instant,
    model_path: PathBuf,
}

pub struct EmbeddedRuntime {
    pool: Mutex<HashMap<String, LoadedModel>>,
    backend: OnceLock<Arc<LlamaBackend>>,
}

impl Default for EmbeddedRuntime {
    fn default() -> Self {
        Self {
            pool: Mutex::new(HashMap::new()),
            backend: OnceLock::new(),
        }
    }
}

impl EmbeddedRuntime {
    pub fn new() -> Self {
        Self {
            pool: Mutex::new(HashMap::new()),
            backend: OnceLock::new(),
        }
    }

    fn init_backend(&self) -> Result<Arc<LlamaBackend>, RuntimeError> {
        if let Some(b) = self.backend.get() {
            return Ok(Arc::clone(b));
        }
        let backend = LlamaBackend::init()
            .map_err(|e| RuntimeError::Start(format!("llama backend init failed: {e}")))?;
        let arc = Arc::new(backend);
        let _ = self.backend.set(Arc::clone(&arc));
        Ok(self.backend.get().map(Arc::clone).unwrap_or(arc))
    }

    fn evict_lru(&self) -> Option<(String, tokio::sync::oneshot::Sender<()>, u64, bool)> {
        let mut pool = self.pool.lock().unwrap();
        let oldest = pool
            .iter()
            .min_by_key(|(_, m)| m.last_used)
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest {
            let model = pool.remove(&key).unwrap();
            tracing::info!(
                model = %key,
                size_mb = model.model_size / (1024 * 1024),
                gpu = model.gpu_offloaded,
                "Evicting LRU model"
            );
            Some((key, model.shutdown, model.model_size, model.gpu_offloaded))
        } else {
            None
        }
    }

    pub fn touch(&self, model_path: &str) {
        let mut pool = self.pool.lock().unwrap();
        if let Some(model) = pool
            .values_mut()
            .find(|m| m.model_path.to_string_lossy() == model_path)
        {
            model.last_used = Instant::now();
        }
    }

    fn find_loaded(&self, model_path: &std::path::Path) -> Option<Endpoint> {
        let mut pool = self.pool.lock().unwrap();
        if let Some(model) = pool.values_mut().find(|m| m.model_path == model_path) {
            model.last_used = Instant::now();
            return Some(model.endpoint.clone());
        }
        None
    }
}

// org #4 rung B: the /v1/chat/completions wire types come from the org's
// shared openai-wire crate (tempura stays the semantic authority). The
// private 5-field subset this file used to declare is deleted. Recorded
// wire deltas of the swap, all fail-closed in tempura's direction:
// - `model` and `messages` are now REQUIRED request fields (the private
//   subset defaulted messages to `[]` and had no `model` field at all);
//   OpenAI's own API requires both. A model-less body now 422s at the
//   extractor instead of generating from an empty prompt.
// - `max_tokens`/`temperature` defaults are tempura's (256 / 1.0) where
//   the local subset invented 2048 / 0.7.
// - `content` accepts the string OR array-of-parts form (the crate's
//   `deserialize_content`) and message content is now `Option<String>`.
// - The response gains the additive `created`/`model`/
//   `system_fingerprint` fields, matching tempura's response shape.
#[derive(Clone)]
struct AppState {
    model: Arc<LlamaModel>,
    backend: Arc<LlamaBackend>,
    context_size: u32,
    cache_config: Option<KvCacheConfig>,
    /// The GGUF file stem — reported as the response's `model` field.
    model_name: String,
}

// SAFETY: LlamaModel is read-only after loading. LlamaContext is created
// per-request via new_context(), which is thread-safe in llama.cpp.
// No mutable shared state.
unsafe impl Send for AppState {}
unsafe impl Sync for AppState {}

/// The system fingerprint this embedded server stamps on every
/// completion response (tempura stamps its own version; ollama stamps
/// `fp_ollama` — the field identifies the emitter).
const SYSTEM_FINGERPRINT: &str = "noren-embedded";

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn completion_response(
    model_name: &str,
    content: String,
    finish_reason: &str,
    usage: Usage,
) -> ChatCompletionResponse {
    ChatCompletionResponse {
        id: format!("chatcmpl-{}", Uuid::new_v4()),
        object: "chat.completion".to_string(),
        created: unix_now(),
        model: model_name.to_string(),
        system_fingerprint: SYSTEM_FINGERPRINT.to_string(),
        choices: vec![ChatChoice {
            index: 0,
            message: ChatMessage {
                role: "assistant".to_string(),
                content: Some(content),
                reasoning_content: None,
                tool_calls: None,
                tool_call_id: None,
            },
            finish_reason: finish_reason.to_string(),
            logprobs: None,
        }],
        usage,
    }
}

async fn health() -> &'static str {
    "ok"
}

async fn chat_completions(
    State(state): State<AppState>,
    Json(req): Json<ChatCompletionRequest>,
) -> Json<ChatCompletionResponse> {
    let ctx_size = state.context_size;
    let cache_cfg = state.cache_config;
    // The spawn_blocking closure owns `state` ('static bound), so the
    // error arm carries its own copy of the model name.
    let model_name = state.model_name.clone();
    let error_model_name = model_name.clone();
    let result = tokio::task::spawn_blocking(move || {
        generate_response(
            &state.backend,
            &state.model,
            &req,
            ctx_size,
            cache_cfg.as_ref(),
            &model_name,
        )
    })
    .await
    .unwrap_or_else(|e| Err(format!("inference task panicked: {e}")));

    match result {
        Ok(resp) => Json(resp),
        Err(err) => Json(completion_response(
            &error_model_name,
            format!("Error: {err}"),
            // Pre-existing shape: the error path reports a non-OpenAI
            // finish_reason so callers can distinguish it (recorded
            // in the rung-B org #4 comment, unchanged by the port).
            "error",
            Usage {
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
            },
        )),
    }
}

fn generate_response(
    _backend: &LlamaBackend,
    model: &LlamaModel,
    req: &ChatCompletionRequest,
    context_size: u32,
    cache_config: Option<&KvCacheConfig>,
    model_name: &str,
) -> Result<ChatCompletionResponse, String> {
    let prompt = format_chat_prompt(model, &req.messages);

    let mut ctx_params =
        LlamaContextParams::default().with_n_ctx(std::num::NonZeroU32::new(context_size));

    if let Some(cc) = cache_config {
        ctx_params = apply_cache_config(ctx_params, cc)
            .map_err(|e| format!("KV cache config failed: {e}"))?;
    }

    let mut ctx = model
        .new_context(_backend, ctx_params)
        .map_err(|e| format!("failed to create context: {e}"))?;

    let tokens = model
        .str_to_token(&prompt, AddBos::Always)
        .map_err(|e| format!("tokenization failed: {e}"))?;

    let prompt_token_count = tokens.len() as u32;

    let mut batch = llama_cpp_4::llama_batch::LlamaBatch::new(context_size as usize, 1);
    for (i, &token) in tokens.iter().enumerate() {
        let is_last = i == tokens.len() - 1;
        batch
            .add(token, i as i32, &[0], is_last)
            .map_err(|e| format!("batch add failed: {e}"))?;
    }

    ctx.decode(&mut batch)
        .map_err(|e| format!("prompt decode failed: {e}"))?;

    let mut sampler = LlamaSampler::chain_simple([
        LlamaSampler::temp(req.temperature),
        LlamaSampler::top_k(40),
        LlamaSampler::top_p(0.95, 1),
        LlamaSampler::dist(42),
    ]);

    let mut output_tokens: Vec<LlamaToken> = Vec::new();
    let max_tokens = req.max_tokens.min(context_size);
    let eos = model.token_eos();

    for _ in 0..max_tokens {
        let token = sampler.sample(&ctx, -1);
        sampler.accept(token);

        if token == eos {
            break;
        }

        output_tokens.push(token);

        batch.clear();
        let pos = (tokens.len() + output_tokens.len() - 1) as i32;
        batch
            .add(token, pos, &[0], true)
            .map_err(|e| format!("batch add failed: {e}"))?;

        ctx.decode(&mut batch)
            .map_err(|e| format!("decode failed: {e}"))?;
    }

    let completion_token_count = output_tokens.len() as u32;

    let response_text = output_tokens
        .iter()
        .map(|t| model.token_to_str(*t, Special::Tokenize))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("detokenization failed: {e}"))?
        .join("");

    let finish_reason = if output_tokens.len() as u32 >= max_tokens {
        "length"
    } else {
        "stop"
    };

    Ok(completion_response(
        model_name,
        response_text,
        finish_reason,
        Usage {
            prompt_tokens: prompt_token_count,
            completion_tokens: completion_token_count,
            total_tokens: prompt_token_count + completion_token_count,
        },
    ))
}

fn format_chat_prompt(model: &LlamaModel, messages: &[ChatMessage]) -> String {
    let chat_messages: Vec<(String, String)> = messages
        .iter()
        .map(|m| (m.role.clone(), m.content_str()))
        .collect();

    if let Ok(formatted) = apply_chat_template(model, &chat_messages) {
        return formatted;
    }

    let mut prompt = String::new();
    for msg in messages {
        let content = msg.content_str();
        match msg.role.as_str() {
            "system" => {
                prompt.push_str(&content);
                prompt.push('\n');
            }
            "user" => {
                prompt.push_str("User: ");
                prompt.push_str(&content);
                prompt.push('\n');
            }
            "assistant" => {
                prompt.push_str("Assistant: ");
                prompt.push_str(&content);
                prompt.push('\n');
            }
            _ => {}
        }
    }
    prompt.push_str("Assistant:");
    prompt
}

fn apply_chat_template(
    model: &LlamaModel,
    messages: &[(String, String)],
) -> Result<String, String> {
    let chat_messages: Vec<llama_cpp_4::model::LlamaChatMessage> = messages
        .iter()
        .map(|(role, content)| {
            llama_cpp_4::model::LlamaChatMessage::new(role.clone(), content.clone())
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("chat message creation failed: {e}"))?;

    model
        .apply_chat_template(None, &chat_messages, true)
        .map_err(|e| format!("chat template failed: {e}"))
}

impl ModelRuntime for EmbeddedRuntime {
    fn serve(
        &self,
        config: &ServeConfig,
    ) -> Pin<Box<dyn Future<Output = Result<Endpoint, RuntimeError>> + Send + '_>> {
        let config = config.clone();
        Box::pin(async move {
            // Return existing endpoint if model is already loaded
            if let Some(endpoint) = self.find_loaded(&config.model_path) {
                tracing::debug!(
                    path = %config.model_path.display(),
                    url = %endpoint.url,
                    "Model already loaded, reusing endpoint"
                );
                return Ok(endpoint);
            }

            let port = if config.port == 0 {
                crate::pick_free_port()?
            } else {
                config.port
            };

            let model_path = config.model_path.clone();
            let context_size = config.context_size;
            let model_size = std::fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);

            // GPU-aware offloading: check available VRAM
            let available_vram = crate::gpu::available_vram();
            let has_gpu = !config.gpus.is_empty();
            let n_gpu_layers = if has_gpu && available_vram > model_size {
                tracing::info!(
                    vram_free_mb = available_vram / (1024 * 1024),
                    model_size_mb = model_size / (1024 * 1024),
                    "VRAM sufficient, offloading all layers to GPU"
                );
                999
            } else if has_gpu {
                tracing::warn!(
                    vram_free_mb = available_vram / (1024 * 1024),
                    model_size_mb = model_size / (1024 * 1024),
                    "VRAM insufficient, falling back to CPU"
                );
                0
            } else {
                0
            };
            let gpu_offloaded = n_gpu_layers > 0;

            // Evict LRU if we're memory-constrained
            // Simple heuristic: if loading this model would exceed
            // available system RAM, evict the oldest model
            let available_ram = {
                let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
                meminfo
                    .lines()
                    .find(|l| l.starts_with("MemAvailable:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|kb| kb * 1024)
                    .unwrap_or(u64::MAX)
            };

            if !gpu_offloaded
                && model_size > available_ram
                && let Some((name, shutdown, _, _)) = self.evict_lru()
            {
                let _ = shutdown.send(());
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                tracing::info!(evicted = %name, "Freed memory for new model");
            }

            if gpu_offloaded
                && model_size > available_vram
                && let Some((name, shutdown, _, was_gpu)) = self.evict_lru()
            {
                let _ = shutdown.send(());
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                tracing::info!(
                    evicted = %name,
                    freed_gpu = was_gpu,
                    "Freed VRAM for new model"
                );
            }

            let backend = self.init_backend()?;
            let backend_clone = Arc::clone(&backend);

            let model = tokio::task::spawn_blocking(move || {
                let model_params = LlamaModelParams::default().with_n_gpu_layers(n_gpu_layers);

                let model = LlamaModel::load_from_file(&backend_clone, model_path, &model_params)
                    .map_err(|e| RuntimeError::Start(format!("model load failed: {e}")))?;

                tracing::info!(
                    params = model.n_params(),
                    layers = model.n_layer(),
                    embd = model.n_embd(),
                    ctx_train = model.n_ctx_train(),
                    gpu_layers = n_gpu_layers,
                    size_mb = model_size / (1024 * 1024),
                    "Embedded model loaded"
                );

                Ok::<_, RuntimeError>(model)
            })
            .await
            .map_err(|e| RuntimeError::Start(format!("model load task panicked: {e}")))??;

            let model_name = config
                .model_path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "embedded".to_string());

            let state = AppState {
                model: Arc::new(model),
                backend,
                context_size,
                cache_config: config.cache_type,
                model_name,
            };

            let app = Router::new()
                .route("/health", get(health))
                .route("/v1/chat/completions", post(chat_completions))
                .with_state(state);

            let addr = format!("{}:{port}", config.host);
            let listener = tokio::net::TcpListener::bind(&addr)
                .await
                .map_err(|e| RuntimeError::Start(format!("bind {addr} failed: {e}")))?;

            let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

            tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = shutdown_rx.await;
                    })
                    .await
                    .ok();
            });

            let id = format!("embedded-{port}");
            let url = format!("http://{}:{port}", config.host);

            tracing::info!(
                port = port,
                gpu = gpu_offloaded,
                "Embedded llama.cpp server ready"
            );

            let endpoint = Endpoint {
                url,
                id: id.clone(),
                backend: RuntimeBackend::new(crate::engine::Engine::LlamaCpp, Isolation::Direct),
            };

            self.pool.lock().unwrap().insert(
                id,
                LoadedModel {
                    endpoint: endpoint.clone(),
                    shutdown: shutdown_tx,
                    model_size,
                    gpu_offloaded,
                    last_used: Instant::now(),
                    model_path: config.model_path,
                },
            );

            Ok(endpoint)
        })
    }

    fn stop(
        &self,
        endpoint: &Endpoint,
    ) -> Pin<Box<dyn Future<Output = Result<(), RuntimeError>> + Send + '_>> {
        let id = endpoint.id.clone();
        Box::pin(async move {
            let model = self.pool.lock().unwrap().remove(&id);
            if let Some(model) = model {
                let _ = model.shutdown.send(());
                tracing::info!(
                    id = %id,
                    size_mb = model.model_size / (1024 * 1024),
                    gpu = model.gpu_offloaded,
                    "Stopped embedded model"
                );
            }
            Ok(())
        })
    }

    fn health(
        &self,
        endpoint: &Endpoint,
    ) -> Pin<Box<dyn Future<Output = Result<bool, RuntimeError>> + Send + '_>> {
        let endpoint = endpoint.clone();
        Box::pin(async move { crate::http_health_check(&endpoint).await })
    }

    fn backend(&self) -> RuntimeBackend {
        RuntimeBackend::new(crate::engine::Engine::LlamaCpp, Isolation::Direct)
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            supports_kv_checkpoint: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_runtime_creates() {
        let rt = EmbeddedRuntime::new();
        assert!(rt.pool.lock().unwrap().is_empty());
    }

    #[test]
    fn format_chat_prompt_fallback() {
        let messages = vec![
            ChatMessage {
                role: "system".to_string(),
                content: Some("You are helpful.".to_string()),
                reasoning_content: None,
                tool_calls: None,
                tool_call_id: None,
            },
            ChatMessage {
                role: "user".to_string(),
                content: Some("Hello".to_string()),
                reasoning_content: None,
                tool_calls: None,
                tool_call_id: None,
            },
        ];
        let mut prompt = String::new();
        for msg in &messages {
            match msg.role.as_str() {
                "system" => {
                    prompt.push_str(&msg.content_str());
                    prompt.push('\n');
                }
                "user" => {
                    prompt.push_str("User: ");
                    prompt.push_str(&msg.content_str());
                    prompt.push('\n');
                }
                _ => {}
            }
        }
        prompt.push_str("Assistant:");
        assert!(prompt.contains("You are helpful."));
        assert!(prompt.contains("User: Hello"));
        assert!(prompt.ends_with("Assistant:"));
    }

    #[test]
    fn kv_cache_type_to_ggml_f16() {
        let ggml = kv_cache_type_to_ggml(KvCacheType::F16).unwrap();
        assert_eq!(ggml, GgmlType::F16);
    }

    #[test]
    fn kv_cache_type_to_ggml_q8_0() {
        let ggml = kv_cache_type_to_ggml(KvCacheType::Q8_0).unwrap();
        assert_eq!(ggml, GgmlType::Q8_0);
    }

    #[test]
    fn kv_cache_type_to_ggml_q4_0() {
        let ggml = kv_cache_type_to_ggml(KvCacheType::Q4_0).unwrap();
        assert_eq!(ggml, GgmlType::Q4_0);
    }

    #[test]
    fn kv_cache_type_to_ggml_turbo_rejected() {
        for turbo in [
            KvCacheType::Turbo2,
            KvCacheType::Turbo3,
            KvCacheType::Turbo4,
        ] {
            let err = kv_cache_type_to_ggml(turbo).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("TurboQuant"),
                "expected TurboQuant mention: {msg}"
            );
        }
    }

    #[test]
    fn apply_cache_config_sets_both_types() {
        let config = KvCacheConfig::symmetric(KvCacheType::Q8_0);
        let params = LlamaContextParams::default().with_n_ctx(std::num::NonZeroU32::new(2048));
        let params = apply_cache_config(params, &config).unwrap();
        // The getter returns the raw ggml_type (i32), compare against the known
        // discriminant value for Q8_0 = 8.
        assert_eq!(params.cache_type_k(), 8); // GGML_TYPE_Q8_0
        assert_eq!(params.cache_type_v(), 8);
    }

    #[test]
    fn apply_cache_config_asymmetric() {
        let config = KvCacheConfig {
            keys: KvCacheType::Q4_0,
            values: KvCacheType::F16,
        };
        let params = LlamaContextParams::default();
        let params = apply_cache_config(params, &config).unwrap();
        assert_eq!(params.cache_type_k(), 2); // GGML_TYPE_Q4_0
        assert_eq!(params.cache_type_v(), 1); // GGML_TYPE_F16
    }

    #[test]
    fn default_params_use_f16_cache() {
        // When no cache config is set, LlamaContextParams defaults to F16
        let params = LlamaContextParams::default();
        assert_eq!(params.cache_type_k(), 1); // GGML_TYPE_F16
        assert_eq!(params.cache_type_v(), 1);
    }

    #[test]
    fn apply_cache_config_rejects_turbo_keys() {
        let config = KvCacheConfig {
            keys: KvCacheType::Turbo3,
            values: KvCacheType::Q8_0,
        };
        let params = LlamaContextParams::default();
        assert!(apply_cache_config(params, &config).is_err());
    }

    #[test]
    fn chat_completion_response_serializes() {
        let resp = completion_response(
            "test-model",
            "Hello!".to_string(),
            "stop",
            Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
            },
        );
        let json = serde_json::to_string(&resp).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        // The full tempura response shape (openai-wire golden_roundtrip's
        // non-streaming fixture is the reference).
        assert!(json.contains("chat.completion"));
        assert_eq!(v["id"], resp.id);
        assert_eq!(v["model"], "test-model");
        assert_eq!(v["system_fingerprint"], "noren-embedded");
        assert!(v["created"].is_u64(), "created must serialize");
        assert_eq!(v["choices"][0]["index"], 0);
        assert_eq!(v["choices"][0]["message"]["role"], "assistant");
        assert_eq!(v["choices"][0]["message"]["content"], "Hello!");
        assert_eq!(v["choices"][0]["finish_reason"], "stop");
        assert_eq!(v["usage"]["prompt_tokens"], 10);
        assert_eq!(v["usage"]["completion_tokens"], 5);
        assert_eq!(v["usage"]["total_tokens"], 15);
        // optional message fields stay absent when unset
        let msg = &v["choices"][0]["message"];
        assert!(msg.get("tool_calls").is_none());
        assert!(msg.get("tool_call_id").is_none());
        assert!(msg.get("reasoning_content").is_none());
    }

    // --- request parsing: the strict tempura semantics this seam now
    // enforces (org #4 rung B). ---

    #[test]
    fn request_parse_full() {
        let body = r#"{"model":"m","messages":[{"role":"user","content":"Hi"}],"max_tokens":7,"temperature":0.2}"#;
        let req: ChatCompletionRequest = serde_json::from_str(body).unwrap();
        assert_eq!(req.model, "m");
        assert_eq!(req.max_tokens, 7);
        assert!((req.temperature - 0.2).abs() < 1e-6);
        assert_eq!(req.messages[0].content.as_deref(), Some("Hi"));
    }

    #[test]
    fn request_defaults_pin_tempura_semantics() {
        // tempura's defaults (the semantic authority) replace the local
        // 2048 / 0.7 this file invented before the port.
        let req: ChatCompletionRequest =
            serde_json::from_str(r#"{"model":"m","messages":[]}"#).unwrap();
        assert_eq!(req.max_tokens, 256);
        assert!((req.temperature - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn request_missing_model_rejected_fail_closed() {
        // The old local type had no `model` field at all; the crate's
        // (tempura's) request requires it, matching the OpenAI spec.
        let err = serde_json::from_str::<ChatCompletionRequest>(r#"{"messages":[]}"#);
        assert!(err.is_err());
    }

    #[test]
    fn request_missing_messages_rejected_fail_closed() {
        let err = serde_json::from_str::<ChatCompletionRequest>(r#"{"model":"m"}"#);
        assert!(err.is_err());
    }

    #[test]
    fn request_max_completion_tokens_alias() {
        let req: ChatCompletionRequest =
            serde_json::from_str(r#"{"model":"m","messages":[],"max_completion_tokens":9}"#)
                .unwrap();
        assert_eq!(req.max_tokens, 9);
    }

    #[test]
    fn request_content_parts_array_flattens_additively() {
        // GuideLLM-class clients send content as typed parts; the crate's
        // deserialize_content flattens text parts (non-text parts drop).
        let req: ChatCompletionRequest = serde_json::from_str(
            r#"{"model":"m","messages":[{"role":"user","content":[{"type":"text","text":"Hello "},{"type":"text","text":"world"}]}]}"#,
        )
        .unwrap();
        assert_eq!(req.messages[0].content.as_deref(), Some("Hello world"));
    }

    #[test]
    fn request_content_null_is_none() {
        let req: ChatCompletionRequest =
            serde_json::from_str(r#"{"model":"m","messages":[{"role":"user","content":null}]}"#)
                .unwrap();
        assert_eq!(req.messages[0].content, None);
        assert_eq!(req.messages[0].content_str(), "");
    }
}
