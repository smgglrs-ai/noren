use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Per-module enablement and configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ModulesConfig {
    /// File indexing and search module (alias: "docs").
    #[serde(default)]
    #[serde(alias = "docs")]
    pub file: Option<FileModuleConfig>,
    /// Git repository operations module.
    #[serde(default)]
    pub git: Option<GitModuleConfig>,
    /// Retrieval-augmented generation module. Behind the default-off
    /// `rag` feature per the konro #1 Phase-2 posture ruling; lean builds
    /// ignore a `[modules.rag]` section exactly as if the crate were cut.
    #[cfg(feature = "rag")]
    #[serde(default)]
    pub rag: Option<RagModuleConfig>,
    /// Voice I/O module (ASR + TTS). Behind the default-off `voice`
    /// feature per the konro #1 Phase-2 posture ruling; lean builds
    /// ignore a `[modules.voice]` section exactly as if the crate
    /// were cut.
    #[cfg(feature = "voice")]
    #[serde(default)]
    pub voice: Option<VoiceModuleConfig>,
    /// Vision/image analysis module. Behind the default-off `vision`
    /// feature per the konro #1 Phase-2 posture ruling; lean builds
    /// ignore a `[modules.vision]` section exactly as if the crate
    /// were cut.
    #[cfg(feature = "vision")]
    #[serde(default)]
    pub vision: Option<VisionModuleConfig>,
    /// MCP server registry and discovery module.
    #[serde(default)]
    pub registry: Option<RegistryModuleConfig>,
    /// Persistent memory module with PII-aware retention.
    #[serde(default)]
    pub memory: Option<MemoryModuleConfig>,
    /// konro org-operations module: the lab lease protocol, the gh
    /// board bus, and persona-gated dispatch as gateway tools
    /// (konro #1 step 2 — the dogfood-wave wiring).
    #[serde(default)]
    pub konro: Option<KonroModuleConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct KonroModuleConfig {
    /// Enable the konro module. Default: true when the section exists.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
    /// Lab lease state dir — the `state` directory the `lab` script
    /// itself uses, so gateway lease claims are the same claims
    /// `lab status` reports. Default: the canonical
    /// `~/Code/github.com/smgglrs-ai/lab/state`.
    #[serde(default)]
    pub lease_state_dir: Option<String>,
    /// Install the org-wide destructive-git shell policy as the
    /// `exec_run` default for callers that are not konro personas
    /// (permission-set agents and free-form capability tokens).
    /// Default: true. Persona-matched callers always get their
    /// persona's own shell policy.
    #[serde(default = "super::default_true")]
    pub exec_shell_policy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MemoryModuleConfig {
    /// PII filter profile for memory ingestion and audit logs.
    /// Uses the same profiles as safety: "standard", "secrets-only", "none".
    /// Default: "standard".
    #[serde(default = "default_pii_filter")]
    pub pii_filter: String,
    /// Auto-delete knowledge entries older than N days.
    /// Default: None (keep forever).
    #[serde(default)]
    pub retention_days: Option<u32>,
    /// Stricter TTL for entries flagged as containing PII.
    /// Default: 30 days.
    #[serde(default = "default_pii_retention_days")]
    pub pii_retention_days: Option<u32>,
    /// Auto-delete audit log entries older than N days.
    /// Default: 365 days (1 year).
    #[serde(default = "default_audit_retention_days")]
    pub audit_retention_days: Option<u32>,
    /// Automatically distill facts from session conversations on session end.
    /// Default: true.
    #[serde(default = "super::default_true")]
    #[allow(dead_code)]
    pub auto_distill: bool,
}

fn default_pii_filter() -> String {
    "standard".to_string()
}

fn default_pii_retention_days() -> Option<u32> {
    Some(30)
}

fn default_audit_retention_days() -> Option<u32> {
    Some(365)
}

impl Default for MemoryModuleConfig {
    fn default() -> Self {
        Self {
            pii_filter: default_pii_filter(),
            retention_days: None,
            pii_retention_days: default_pii_retention_days(),
            audit_retention_days: default_audit_retention_days(),
            auto_distill: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GitModuleConfig {
    /// Enable the git module. Default: true.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg(feature = "vision")]
pub struct VisionModuleConfig {
    /// Enable the vision module. Default: true.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
    /// Name of the vision model in [models.*] config.
    #[serde(default = "default_vision_model")]
    pub model: String,
}

#[cfg(feature = "vision")]
fn default_vision_model() -> String {
    "vision".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg(feature = "rag")]
pub struct RagModuleConfig {
    /// Enable the RAG module. Default: true.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
    /// Database path. Defaults to the same directory as docs, separate file.
    #[serde(default = "default_rag_db_path")]
    #[schemars(default = "schema_default_rag_db_path")]
    pub db: String,
    /// Path to the ONNX cross-encoder model for reranking (optional).
    #[serde(default)]
    pub reranker_model_path: Option<String>,
    /// Path to the tokenizer.json for the cross-encoder model (optional).
    #[serde(default)]
    pub reranker_tokenizer_path: Option<String>,
    /// Query cache TTL in seconds (default: 300). Set to 0 to disable caching.
    #[serde(default = "default_query_cache_ttl_secs")]
    pub query_cache_ttl_secs: u64,
    /// Maximum number of cached query entries (default: 1000).
    #[serde(default = "default_query_cache_max_entries")]
    pub query_cache_max_entries: usize,
}

#[cfg(feature = "rag")]
fn default_query_cache_ttl_secs() -> u64 {
    300
}

#[cfg(feature = "rag")]
fn default_query_cache_max_entries() -> usize {
    1000
}

#[cfg(feature = "rag")]
pub(super) fn default_rag_db_path() -> String {
    noren_auth::paths::resolve_data_file("rag.db")
        .to_string_lossy()
        .into_owned()
}

/// The schema-visible default (portable tilde literal — the schema
/// must not embed the generating user's home; the runtime default
/// resolves the navra→noren migration instead).
#[cfg(feature = "rag")]
pub(super) fn schema_default_rag_db_path() -> String {
    "~/.local/share/noren/rag.db".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg(feature = "voice")]
pub struct VoiceModuleConfig {
    /// Enable the voice module. Default: true.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
    /// Name of the ASR model in [models.*] config.
    #[serde(default = "default_asr_model")]
    pub asr_model: String,
    /// Name of the TTS model in [models.*] config.
    #[serde(default = "default_tts_model")]
    pub tts_model: String,
    /// VAD energy threshold (RMS). Default: 0.01
    #[serde(default = "default_vad_threshold")]
    pub vad_threshold: f32,
    /// Maximum recording duration in seconds (default: 30).
    #[serde(default = "default_max_record_secs")]
    pub max_record_secs: u64,
    /// Silence timeout in milliseconds before auto-stopping recording (default: 1500).
    #[serde(default = "default_silence_timeout_ms")]
    pub silence_timeout_ms: u64,
    /// Default voice for TTS.
    #[serde(default)]
    pub voice: Option<String>,
}

#[cfg(feature = "voice")]
fn default_asr_model() -> String {
    "asr".to_string()
}

#[cfg(feature = "voice")]
fn default_tts_model() -> String {
    "tts".to_string()
}

#[cfg(feature = "voice")]
fn default_vad_threshold() -> f32 {
    0.01
}

#[cfg(feature = "voice")]
fn default_max_record_secs() -> u64 {
    30
}

#[cfg(feature = "voice")]
fn default_silence_timeout_ms() -> u64 {
    1500
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FileModuleConfig {
    /// Enable the file module. Default: true.
    #[serde(default = "super::default_true")]
    #[allow(dead_code)]
    pub enabled: bool,
    /// SQLite database path for the file index.
    #[serde(default = "default_db_path")]
    #[schemars(default = "schema_default_db_path")]
    #[allow(dead_code)]
    pub db: String,
    /// Default root path for file_tree when no path argument is given.
    /// Overrides the top-level `cognitive_core` setting for docs routing.
    #[serde(default)]
    pub default_root: Option<String>,
    /// Directories to watch for auto-reindexing.
    #[serde(default)]
    #[allow(dead_code)]
    pub watch: Vec<String>,
}

pub(super) fn default_db_path() -> String {
    noren_auth::paths::resolve_data_file("index.db")
        .to_string_lossy()
        .into_owned()
}

/// The schema-visible default (portable tilde literal — see
/// schema_default_rag_db_path).
pub(super) fn schema_default_db_path() -> String {
    "~/.local/share/noren/index.db".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RegistryModuleConfig {
    /// Enable the registry module. Default: true.
    #[serde(default = "super::default_true")]
    pub enabled: bool,
    /// Cache TTL for registry responses in seconds (default: 3600 = 1 hour).
    #[serde(default = "default_cache_ttl")]
    pub cache_ttl_secs: u64,
}

fn default_cache_ttl() -> u64 {
    3600
}

impl Default for RegistryModuleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cache_ttl_secs: default_cache_ttl(),
        }
    }
}

impl Default for FileModuleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            db: default_db_path(),
            default_root: None,
            watch: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ApprovalConfig {
    /// Timeout in seconds for human approval responses (default: 300).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// Time-to-live for cached approval grants in seconds (default: 300 = 5 min).
    /// After approval, the agent has this long to retry the operation.
    #[serde(default = "default_grant_ttl")]
    pub grant_ttl_secs: u64,
    /// Notification backend: "dbus" (default) or "none".
    #[serde(default = "default_notify")]
    pub notify: String,
}

fn default_timeout() -> u64 {
    300
}

fn default_grant_ttl() -> u64 {
    300
}

fn default_notify() -> String {
    "dbus".to_string()
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            timeout_secs: default_timeout(),
            grant_ttl_secs: default_grant_ttl(),
            notify: default_notify(),
        }
    }
}
