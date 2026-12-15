//! The built-in model registry: what each model is, where it comes from and
//! how to talk to it. Hashes pin the exact files; downloads are verified.

use serde::Serialize;

use crate::Role;

/// A vision projector shipped alongside a multimodal model.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Mmproj {
    pub file: &'static str,
    pub sha256: &'static str,
    pub size_bytes: u64,
}

/// How a model is served by llama.cpp.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ModelSpec {
    pub id: &'static str,
    pub role: Role,
    pub name: &'static str,
    pub license: &'static str,
    /// Hugging Face repository and file.
    pub repo: &'static str,
    pub file: &'static str,
    pub sha256: &'static str,
    pub size_bytes: u64,
    /// Embedding dimension (embedders).
    pub dim: Option<usize>,
    /// `--pooling` for llama-server, when the GGUF doesn't define it.
    pub pooling: Option<&'static str>,
    /// Prepended to search queries (embedders), e.g. an instruction.
    pub query_prefix: &'static str,
    /// Context window to run with.
    pub context: u32,
    /// Vision projector (multimodal models such as the OCR model).
    pub mmproj: Option<Mmproj>,
    /// Roughly how heavy it is: used to pick a default per machine.
    pub min_profile: Profile,
}

/// Hardware classes (see `detect_profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// CPU-only or little memory: small models, no reranking by default.
    Lite,
    /// Apple Silicon or a capable GPU.
    Standard,
}

pub const QWEN3_EMBEDDING: ModelSpec = ModelSpec {
    id: "qwen3-embedding-0.6b-q8",
    role: Role::Embedder,
    name: "Qwen3-Embedding 0.6B (Q8_0)",
    license: "Apache-2.0",
    repo: "Qwen/Qwen3-Embedding-0.6B-GGUF",
    file: "Qwen3-Embedding-0.6B-Q8_0.gguf",
    sha256: "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439",
    size_bytes: 639_150_592,
    dim: Some(1024),
    pooling: Some("last"),
    query_prefix: QWEN3_QUERY,
    context: 8192,
    mmproj: None,
    min_profile: Profile::Standard,
};

pub const GRANITE_EMBEDDING: ModelSpec = ModelSpec {
    id: "granite-embedding-97m-q8",
    role: Role::Embedder,
    name: "Granite Embedding 97M multilingual (Q8_0)",
    license: "Apache-2.0",
    repo: "mykor/granite-embedding-97m-multilingual-r2-GGUF",
    file: "granite-embedding-97M-multilingual-r2-Q8_0.gguf",
    sha256: "25155b89638e501ac33495fa278d551d7545e1e2f62722a499bba1f064c080f2",
    size_bytes: 115_061_088,
    dim: Some(384),
    pooling: None,
    query_prefix: "",
    context: 8192,
    mmproj: None,
    min_profile: Profile::Lite,
};

/// Baidu Unlimited-OCR (MIT), reads page images. Q5_K_M is the smallest quant
/// with no measured quality loss; Q4 and below degrade badly.
pub const UNLIMITED_OCR: ModelSpec = ModelSpec {
    id: "unlimited-ocr-q5",
    role: Role::Ocr,
    name: "Baidu Unlimited-OCR (Q5_K_M)",
    license: "MIT",
    repo: "vimalnakrani/unlimited-ocr-gguf",
    file: "unlimited-ocr-Q5_K_M.gguf",
    sha256: "8f5c5d7ec2c02888d905ce106c1f198cc85aae210e47b0669c28091d9299db06",
    size_bytes: 2_219_203_488,
    dim: None,
    pooling: None,
    query_prefix: "",
    context: 8192,
    mmproj: Some(Mmproj {
        file: "mmproj-unlimited-ocr-F16.gguf",
        sha256: "75e2a133676a82189b10fb1c55b5b32aedc6ede796dd6d8d7c1f901d20ebc7df",
        size_bytes: 825_245_568,
    }),
    min_profile: Profile::Lite,
};

/// Multilingual and heavier: for Apple Silicon and GPU machines. Not yet
/// evaluated on our test set (a 33M English reranker made results worse, so
/// reranking stays opt-in).
pub const BGE_RERANKER_V2_M3: ModelSpec = ModelSpec {
    id: "bge-reranker-v2-m3-q4",
    role: Role::Reranker,
    name: "BGE Reranker v2 m3, multilingual (Q4_K_M)",
    license: "Apache-2.0",
    repo: "gpustack/bge-reranker-v2-m3-GGUF",
    file: "bge-reranker-v2-m3-Q4_K_M.gguf",
    sha256: "e186a244ed455b4ab66ec64339ce7427a6ae13f5c0b5e544de96e50f0f8b3673",
    size_bytes: 438_376_864,
    dim: None,
    pooling: None,
    query_prefix: "",
    context: 8192,
    mmproj: None,
    min_profile: Profile::Standard,
};

/// The query instruction Qwen3-Embedding is trained with.
const QWEN3_QUERY: &str = "Instruct: Given a question about a document, retrieve the passages that answer it\nQuery: ";

pub const MODELS: &[ModelSpec] = &[QWEN3_EMBEDDING, GRANITE_EMBEDDING, UNLIMITED_OCR, BGE_RERANKER_V2_M3];

pub fn find(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|m| m.id == id)
}

/// The best embedder for a machine of this class.
pub fn default_embedder(profile: Profile) -> &'static ModelSpec {
    match profile {
        Profile::Standard => &QWEN3_EMBEDDING,
        Profile::Lite => &GRANITE_EMBEDDING,
    }
}

/// Classify this machine. Apple Silicon is `Standard`; everything else is
/// `Lite` until GPU detection arrives (Windows machines with a capable GPU
/// can pick a model explicitly).
pub fn detect_profile() -> Profile {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Profile::Standard
    } else {
        Profile::Lite
    }
}

impl ModelSpec {
    pub fn url(&self) -> String {
        format!("https://huggingface.co/{}/resolve/main/{}", self.repo, self.file)
    }

    pub fn path_in(&self, models_dir: &std::path::Path) -> std::path::PathBuf {
        models_dir.join(self.file)
    }

    pub fn mmproj_path_in(&self, models_dir: &std::path::Path) -> Option<std::path::PathBuf> {
        self.mmproj.map(|m| models_dir.join(m.file))
    }

    /// Whether every file the model needs is present.
    pub fn is_downloaded(&self, models_dir: &std::path::Path) -> bool {
        self.path_in(models_dir).is_file() && self.mmproj_path_in(models_dir).is_none_or(|p| p.is_file())
    }

    /// Total download size, projector included.
    pub fn total_bytes(&self) -> u64 {
        self.size_bytes + self.mmproj.map_or(0, |m| m.size_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_consistent() {
        for m in MODELS {
            assert_eq!(find(m.id).unwrap().id, m.id);
            assert_eq!(m.sha256.len(), 64);
            assert!(m.file.ends_with(".gguf"));
            if m.role == Role::Embedder {
                assert!(m.dim.is_some());
            }
        }
        assert_eq!(default_embedder(Profile::Lite).id, GRANITE_EMBEDDING.id);
    }
}
