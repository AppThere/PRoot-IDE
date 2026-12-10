//! GGUF header reader (INF-010).
//!
//! Reads the metadata key/values and tensor descriptors from the start of a
//! GGUF file. Tensor data is never read, so planning a 12 GB model touches only
//! the first few megabytes. Input is untrusted: every length is bounded before
//! anything is allocated.

use std::collections::BTreeMap;
use std::io::Read;

use thiserror::Error;

const MAGIC: &[u8; 4] = b"GGUF";
/// Longest string accepted (keys, values, tensor names).
const MAX_STRING: u64 = 1 << 20;
/// Most elements accepted in one metadata array (token lists are ~250k).
const MAX_ARRAY: u64 = 1 << 22;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_KVS: u64 = 1 << 16;
const MAX_DIMS: u32 = 8;

#[derive(Debug, Error)]
pub enum GgufError {
    #[error("not a GGUF file")]
    BadMagic,
    #[error("unsupported GGUF version {0}")]
    Version(u32),
    #[error("malformed GGUF: {0}")]
    Malformed(String),
    #[error("unknown tensor type {0}")]
    UnknownTensorType(u32),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// One metadata value. Large arrays (such as vocabularies) keep only their
/// length, since the planner never needs their contents.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    String(String),
    Array { len: u64, items: Vec<Value> },
}

impl Value {
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::U64(v) => Some(v),
            Value::I64(v) if v >= 0 => Some(v as u64),
            Value::F64(v) if v >= 0.0 && v.fract() == 0.0 => Some(v as u64),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
}

/// A ggml tensor type with its quantization block geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TensorType {
    pub id: u32,
    pub name: &'static str,
    /// Elements per block.
    pub block: u64,
    /// Bytes per block.
    pub bytes: u64,
}

impl TensorType {
    pub fn from_id(id: u32) -> Result<Self, GgufError> {
        let (name, block, bytes) = match id {
            0 => ("F32", 1, 4),
            1 => ("F16", 1, 2),
            2 => ("Q4_0", 32, 18),
            3 => ("Q4_1", 32, 20),
            6 => ("Q5_0", 32, 22),
            7 => ("Q5_1", 32, 24),
            8 => ("Q8_0", 32, 34),
            9 => ("Q8_1", 32, 36),
            10 => ("Q2_K", 256, 84),
            11 => ("Q3_K", 256, 110),
            12 => ("Q4_K", 256, 144),
            13 => ("Q5_K", 256, 176),
            14 => ("Q6_K", 256, 210),
            15 => ("Q8_K", 256, 292),
            16 => ("IQ2_XXS", 256, 66),
            17 => ("IQ2_XS", 256, 74),
            18 => ("IQ3_XXS", 256, 98),
            19 => ("IQ1_S", 256, 50),
            20 => ("IQ4_NL", 32, 18),
            21 => ("IQ3_S", 256, 110),
            22 => ("IQ2_S", 256, 82),
            23 => ("IQ4_XS", 256, 136),
            24 => ("I8", 1, 1),
            25 => ("I16", 1, 2),
            26 => ("I32", 1, 4),
            27 => ("I64", 1, 8),
            28 => ("F64", 1, 8),
            29 => ("IQ1_M", 256, 56),
            30 => ("BF16", 1, 2),
            other => return Err(GgufError::UnknownTensorType(other)),
        };
        Ok(Self {
            id,
            name,
            block,
            bytes,
        })
    }

    /// Bytes needed to store `elements` values of this type.
    pub fn size_of(&self, elements: u64) -> u64 {
        elements.div_ceil(self.block).saturating_mul(self.bytes)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TensorInfo {
    pub name: String,
    pub dims: Vec<u64>,
    pub ty: TensorType,
    pub offset: u64,
}

impl TensorInfo {
    pub fn elements(&self) -> u64 {
        self.dims.iter().fold(1u64, |a, d| a.saturating_mul(*d))
    }
    pub fn bytes(&self) -> u64 {
        self.ty.size_of(self.elements())
    }
    /// The transformer block this tensor belongs to (`blk.N.*`).
    pub fn layer(&self) -> Option<usize> {
        self.name
            .strip_prefix("blk.")?
            .split('.')
            .next()?
            .parse()
            .ok()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gguf {
    pub version: u32,
    pub metadata: BTreeMap<String, Value>,
    pub tensors: Vec<TensorInfo>,
}

impl Gguf {
    pub fn read(mut r: impl Read) -> Result<Self, GgufError> {
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(GgufError::BadMagic);
        }
        let version = read_u32(&mut r)?;
        if !(2..=3).contains(&version) {
            return Err(GgufError::Version(version));
        }
        let n_tensors = bounded(read_u64(&mut r)?, MAX_TENSORS, "tensor count")?;
        let n_kv = bounded(read_u64(&mut r)?, MAX_KVS, "metadata count")?;
        let mut metadata = BTreeMap::new();
        for _ in 0..n_kv {
            let key = read_string(&mut r)?;
            let ty = read_u32(&mut r)?;
            let value = read_value(&mut r, ty, 0)?;
            metadata.insert(key, value);
        }
        let mut tensors = Vec::with_capacity(n_tensors as usize);
        for _ in 0..n_tensors {
            let name = read_string(&mut r)?;
            let n_dims = read_u32(&mut r)?;
            if n_dims > MAX_DIMS {
                return Err(GgufError::Malformed(format!("{n_dims} dimensions")));
            }
            let dims = (0..n_dims)
                .map(|_| read_u64(&mut r))
                .collect::<Result<Vec<_>, _>>()?;
            let ty = TensorType::from_id(read_u32(&mut r)?)?;
            let offset = read_u64(&mut r)?;
            tensors.push(TensorInfo {
                name,
                dims,
                ty,
                offset,
            });
        }
        Ok(Self {
            version,
            metadata,
            tensors,
        })
    }

    pub fn open(path: &std::path::Path) -> Result<Self, GgufError> {
        Self::read(std::io::BufReader::new(std::fs::File::open(path)?))
    }

    pub fn architecture(&self) -> Option<&str> {
        self.metadata.get("general.architecture")?.as_str()
    }

    /// `<arch>.<key>` as an integer.
    pub fn arch_u64(&self, key: &str) -> Option<u64> {
        let arch = self.architecture()?;
        self.metadata.get(&format!("{arch}.{key}"))?.as_u64()
    }
}

fn bounded(v: u64, max: u64, what: &str) -> Result<u64, GgufError> {
    if v > max {
        Err(GgufError::Malformed(format!("{what} {v} exceeds {max}")))
    } else {
        Ok(v)
    }
}

fn read_array<const N: usize>(r: &mut impl Read) -> Result<[u8; N], GgufError> {
    let mut b = [0u8; N];
    r.read_exact(&mut b)?;
    Ok(b)
}
fn read_u32(r: &mut impl Read) -> Result<u32, GgufError> {
    Ok(u32::from_le_bytes(read_array(r)?))
}
fn read_u64(r: &mut impl Read) -> Result<u64, GgufError> {
    Ok(u64::from_le_bytes(read_array(r)?))
}
fn read_string(r: &mut impl Read) -> Result<String, GgufError> {
    let len = bounded(read_u64(r)?, MAX_STRING, "string length")?;
    let mut buf = Vec::with_capacity(len as usize);
    r.take(len).read_to_end(&mut buf)?;
    if buf.len() as u64 != len {
        return Err(GgufError::Malformed("truncated string".into()));
    }
    String::from_utf8(buf).map_err(|_| GgufError::Malformed("string is not UTF-8".into()))
}

/// Arrays longer than this keep only their length.
const KEEP_ITEMS: u64 = 64;

fn read_value(r: &mut impl Read, ty: u32, depth: u8) -> Result<Value, GgufError> {
    Ok(match ty {
        0 => Value::U64(read_array::<1>(r)?[0] as u64),
        1 => Value::I64(read_array::<1>(r)?[0] as i8 as i64),
        2 => Value::U64(u16::from_le_bytes(read_array(r)?) as u64),
        3 => Value::I64(i16::from_le_bytes(read_array(r)?) as i64),
        4 => Value::U64(read_u32(r)? as u64),
        5 => Value::I64(i32::from_le_bytes(read_array(r)?) as i64),
        6 => Value::F64(f32::from_le_bytes(read_array(r)?) as f64),
        7 => Value::Bool(read_array::<1>(r)?[0] != 0),
        8 => Value::String(read_string(r)?),
        9 => {
            if depth > 2 {
                return Err(GgufError::Malformed("arrays nested too deeply".into()));
            }
            let item_ty = read_u32(r)?;
            let len = bounded(read_u64(r)?, MAX_ARRAY, "array length")?;
            let mut items = Vec::new();
            for i in 0..len {
                let v = read_value(r, item_ty, depth + 1)?;
                if i < KEEP_ITEMS {
                    items.push(v);
                }
            }
            Value::Array { len, items }
        }
        10 => Value::U64(read_u64(r)?),
        11 => Value::I64(i64::from_le_bytes(read_array(r)?)),
        12 => Value::F64(f64::from_le_bytes(read_array(r)?)),
        other => return Err(GgufError::Malformed(format!("value type {other}"))),
    })
}

/// Writes a GGUF header. Used by tests and by tooling that fabricates small
/// fixture models; tensor data is not written.
#[derive(Debug, Default)]
pub struct Writer {
    kvs: Vec<(String, WriteValue)>,
    tensors: Vec<(String, Vec<u64>, u32)>,
}

#[derive(Debug, Clone)]
pub enum WriteValue {
    U32(u32),
    U64(u64),
    F32(f32),
    Str(String),
    StrArray(Vec<String>),
}

impl Writer {
    pub fn kv(mut self, key: &str, v: WriteValue) -> Self {
        self.kvs.push((key.into(), v));
        self
    }
    pub fn tensor(mut self, name: &str, dims: &[u64], ty: u32) -> Self {
        self.tensors.push((name.into(), dims.to_vec(), ty));
        self
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        fn s(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut out = Vec::new();
        out.extend(MAGIC);
        out.extend(3u32.to_le_bytes());
        out.extend((self.tensors.len() as u64).to_le_bytes());
        out.extend((self.kvs.len() as u64).to_le_bytes());
        for (k, v) in &self.kvs {
            s(&mut out, k);
            match v {
                WriteValue::U32(x) => {
                    out.extend(4u32.to_le_bytes());
                    out.extend(x.to_le_bytes());
                }
                WriteValue::U64(x) => {
                    out.extend(10u32.to_le_bytes());
                    out.extend(x.to_le_bytes());
                }
                WriteValue::F32(x) => {
                    out.extend(6u32.to_le_bytes());
                    out.extend(x.to_le_bytes());
                }
                WriteValue::Str(x) => {
                    out.extend(8u32.to_le_bytes());
                    s(&mut out, x);
                }
                WriteValue::StrArray(xs) => {
                    out.extend(9u32.to_le_bytes());
                    out.extend(8u32.to_le_bytes());
                    out.extend((xs.len() as u64).to_le_bytes());
                    for x in xs {
                        s(&mut out, x);
                    }
                }
            }
        }
        let mut offset = 0u64;
        for (name, dims, ty) in &self.tensors {
            s(&mut out, name);
            out.extend((dims.len() as u32).to_le_bytes());
            for d in dims {
                out.extend(d.to_le_bytes());
            }
            out.extend(ty.to_le_bytes());
            out.extend(offset.to_le_bytes());
            let elements: u64 = dims.iter().product();
            offset += TensorType::from_id(*ty)
                .map(|t| t.size_of(elements))
                .unwrap_or(0);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inf_010_reads_metadata_and_tensor_sizes() {
        let bytes = Writer::default()
            .kv("general.architecture", WriteValue::Str("llama".into()))
            .kv("llama.block_count", WriteValue::U32(2))
            .kv(
                "llama.attention.layer_norm_rms_epsilon",
                WriteValue::F32(1e-5),
            )
            .kv(
                "tokenizer.ggml.tokens",
                WriteValue::StrArray((0..100).map(|i| format!("t{i}")).collect()),
            )
            .tensor("blk.0.attn_q.weight", &[4096, 4096], 12)
            .tensor("blk.1.ffn_up.weight", &[4096, 11008], 14)
            .tensor("output.weight", &[4096, 32000], 1)
            .to_bytes();
        let g = Gguf::read(&bytes[..]).unwrap();
        assert_eq!(g.architecture(), Some("llama"));
        assert_eq!(g.arch_u64("block_count"), Some(2));
        match &g.metadata["tokenizer.ggml.tokens"] {
            Value::Array { len, items } => {
                assert_eq!(*len, 100);
                assert_eq!(items.len() as u64, KEEP_ITEMS);
            }
            other => panic!("{other:?}"),
        }
        // Q4_K: 256 elements in 144 bytes.
        assert_eq!(g.tensors[0].bytes(), 4096 * 4096 / 256 * 144);
        assert_eq!(g.tensors[0].layer(), Some(0));
        assert_eq!(g.tensors[1].layer(), Some(1));
        assert_eq!(g.tensors[2].layer(), None);
        assert_eq!(g.tensors[2].bytes(), 4096 * 32000 * 2);
    }

    #[test]
    fn rejects_hostile_lengths_without_allocating() {
        let mut bytes = Vec::new();
        bytes.extend(MAGIC);
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(u64::MAX.to_le_bytes()); // key length
        assert!(matches!(
            Gguf::read(&bytes[..]),
            Err(GgufError::Malformed(_))
        ));
        assert!(matches!(
            Gguf::read(&b"GGML...."[..]),
            Err(GgufError::BadMagic)
        ));
        let truncated = &Writer::default()
            .kv("a", WriteValue::Str("hello".into()))
            .to_bytes()[..30];
        assert!(Gguf::read(truncated).is_err());
    }
}
