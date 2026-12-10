//! What the planner needs to know about a model, derived from GGUF metadata
//! (INF-010): per-layer weight bytes, KV bytes per token and MoE geometry.

use serde::{Deserialize, Serialize};

use crate::gguf::{Gguf, GgufError};

/// KV cache storage type (`-ctk`/`-ctv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvType {
    F16,
    Q8_0,
    Q4_0,
}

impl KvType {
    pub const ALL: [KvType; 3] = [KvType::F16, KvType::Q8_0, KvType::Q4_0];

    /// Bytes for `elements` cache values.
    pub fn bytes(self, elements: u64) -> u64 {
        match self {
            KvType::F16 => elements * 2,
            KvType::Q8_0 => elements.div_ceil(32) * 34,
            KvType::Q4_0 => elements.div_ceil(32) * 18,
        }
    }

    pub fn flag(self) -> &'static str {
        match self {
            KvType::F16 => "f16",
            KvType::Q8_0 => "q8_0",
            KvType::Q4_0 => "q4_0",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProfile {
    pub architecture: String,
    /// Weight bytes of each transformer block, including its experts.
    pub layer_bytes: Vec<u64>,
    /// Of `layer_bytes`, the bytes held in MoE expert tensors.
    pub expert_bytes: Vec<u64>,
    /// Parameters per layer (for prompt-processing compute estimates).
    pub layer_params: Vec<u64>,
    /// Token embeddings, output head and norms.
    pub other_bytes: u64,
    /// Bytes of the output head, read for every generated token.
    pub output_bytes: u64,
    pub embedding_length: u64,
    /// K plus V elements per token per layer.
    pub kv_elements_per_token_layer: u64,
    pub train_context: u64,
    pub expert_count: u64,
    pub expert_used_count: u64,
}

impl ModelProfile {
    pub fn from_gguf(g: &Gguf) -> Result<Self, GgufError> {
        let malformed = |m: &str| GgufError::Malformed(m.to_string());
        let architecture = g
            .architecture()
            .ok_or_else(|| malformed("no general.architecture"))?
            .to_string();
        let max_layer = g
            .tensors
            .iter()
            .filter_map(|t| t.layer())
            .max()
            .map(|l| l + 1)
            .unwrap_or(0);
        let n_layers = g
            .arch_u64("block_count")
            .map(|n| n as usize)
            .unwrap_or(max_layer)
            .max(max_layer);
        if n_layers == 0 {
            return Err(malformed("model has no layers"));
        }
        let mut layer_bytes = vec![0u64; n_layers];
        let mut expert_bytes = vec![0u64; n_layers];
        let mut layer_params = vec![0u64; n_layers];
        let (mut other_bytes, mut output_bytes) = (0u64, 0u64);
        for t in &g.tensors {
            match t.layer() {
                Some(l) => {
                    layer_bytes[l] += t.bytes();
                    layer_params[l] += t.elements();
                    if t.name.contains("_exps") {
                        expert_bytes[l] += t.bytes();
                    }
                }
                None => {
                    other_bytes += t.bytes();
                    if t.name.starts_with("output.") && !t.name.contains("norm") {
                        output_bytes += t.bytes();
                    }
                }
            }
        }
        let embedding_length = g
            .arch_u64("embedding_length")
            .ok_or_else(|| malformed("no embedding_length"))?;
        let heads = g.arch_u64("attention.head_count").unwrap_or(1).max(1);
        let kv_heads = g.arch_u64("attention.head_count_kv").unwrap_or(heads);
        let head_dim = embedding_length / heads;
        let k_len = g.arch_u64("attention.key_length").unwrap_or(head_dim);
        let v_len = g.arch_u64("attention.value_length").unwrap_or(head_dim);
        Ok(Self {
            architecture,
            layer_bytes,
            expert_bytes,
            layer_params,
            other_bytes,
            // Tied embeddings reuse token_embd as the head.
            output_bytes: if output_bytes > 0 {
                output_bytes
            } else {
                other_bytes
            },
            embedding_length,
            kv_elements_per_token_layer: kv_heads * (k_len + v_len),
            train_context: g.arch_u64("context_length").unwrap_or(4096),
            expert_count: g.arch_u64("expert_count").unwrap_or(0),
            expert_used_count: g.arch_u64("expert_used_count").unwrap_or(0),
        })
    }

    pub fn n_layers(&self) -> usize {
        self.layer_bytes.len()
    }

    pub fn weight_bytes(&self) -> u64 {
        self.layer_bytes.iter().sum::<u64>() + self.other_bytes
    }

    pub fn is_moe(&self) -> bool {
        self.expert_count > 1 && self.expert_bytes.iter().any(|b| *b > 0)
    }

    /// Fraction of expert weights read per token.
    pub fn active_expert_share(&self) -> f64 {
        if self.is_moe() {
            self.expert_used_count.max(1) as f64 / self.expert_count as f64
        } else {
            1.0
        }
    }

    pub fn kv_bytes_per_layer(&self, ctx: u64, kv: KvType) -> u64 {
        kv.bytes(self.kv_elements_per_token_layer * ctx)
    }

    /// A synthetic dense model, for tests and what-if planning.
    pub fn synthetic_dense(
        params_b: f64,
        bits_per_weight: f64,
        n_layers: usize,
        embedding: u64,
        kv_heads: u64,
        heads: u64,
    ) -> Self {
        let total = (params_b * 1e9 * bits_per_weight / 8.0) as u64;
        let other = total / 20;
        let per_layer = (total - other) / n_layers as u64;
        let params_per_layer = (params_b * 1e9 * 0.95 / n_layers as f64) as u64;
        Self {
            architecture: "synthetic".into(),
            layer_bytes: vec![per_layer; n_layers],
            expert_bytes: vec![0; n_layers],
            layer_params: vec![params_per_layer; n_layers],
            other_bytes: other,
            output_bytes: other / 2,
            embedding_length: embedding,
            kv_elements_per_token_layer: 2 * kv_heads * (embedding / heads),
            train_context: 32768,
            expert_count: 0,
            expert_used_count: 0,
        }
    }

    /// Turns a dense profile into an MoE one where `expert_share` of each
    /// layer's bytes are experts and `used`/`count` are active per token.
    pub fn with_experts(mut self, expert_share: f64, count: u64, used: u64) -> Self {
        self.expert_bytes = self
            .layer_bytes
            .iter()
            .map(|b| (*b as f64 * expert_share) as u64)
            .collect();
        self.expert_count = count;
        self.expert_used_count = used;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::{WriteValue, Writer};

    #[test]
    fn inf_010_profile_from_gguf() {
        let mut w = Writer::default()
            .kv("general.architecture", WriteValue::Str("qwen3moe".into()))
            .kv("qwen3moe.block_count", WriteValue::U32(2))
            .kv("qwen3moe.embedding_length", WriteValue::U32(2048))
            .kv("qwen3moe.attention.head_count", WriteValue::U32(32))
            .kv("qwen3moe.attention.head_count_kv", WriteValue::U32(4))
            .kv("qwen3moe.attention.key_length", WriteValue::U32(128))
            .kv("qwen3moe.attention.value_length", WriteValue::U32(128))
            .kv("qwen3moe.expert_count", WriteValue::U32(128))
            .kv("qwen3moe.expert_used_count", WriteValue::U32(8))
            .tensor("token_embd.weight", &[2048, 1000], 8)
            .tensor("output.weight", &[2048, 1000], 8)
            .tensor("output_norm.weight", &[2048], 0);
        for l in 0..2 {
            w = w
                .tensor(&format!("blk.{l}.attn_q.weight"), &[2048, 4096], 12)
                .tensor(
                    &format!("blk.{l}.ffn_up_exps.weight"),
                    &[2048, 768, 128],
                    12,
                );
        }
        let g = Gguf::read(&w.to_bytes()[..]).unwrap();
        let p = ModelProfile::from_gguf(&g).unwrap();
        assert_eq!(p.n_layers(), 2);
        assert!(p.is_moe());
        assert_eq!(p.active_expert_share(), 8.0 / 128.0);
        assert_eq!(p.kv_elements_per_token_layer, 4 * 256);
        assert_eq!(p.output_bytes, 2048 * 1000 / 32 * 34);
        assert_eq!(p.expert_bytes[0], 2048 * 768 * 128 / 256 * 144);
        assert_eq!(p.kv_bytes_per_layer(1000, KvType::F16), 4 * 256 * 1000 * 2);
    }
}
