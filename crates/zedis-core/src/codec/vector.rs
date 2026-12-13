// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Little-endian floating-point vector decoding (`float32`, `float64`, `float16`, `bfloat16`).

/// Element width and representation of a little-endian packed vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorElementKind {
    Float32,
    Float64,
    Float16,
    BFloat16,
}

impl VectorElementKind {
    /// Size of one element in bytes.
    pub fn byte_width(self) -> usize {
        match self {
            Self::Float32 => 4,
            Self::Float64 => 8,
            Self::Float16 | Self::BFloat16 => 2,
        }
    }

    /// Short human-readable label for badges and headers.
    pub fn label(self) -> &'static str {
        match self {
            Self::Float32 => "float32 LE",
            Self::Float64 => "float64 LE",
            Self::Float16 => "float16 LE",
            Self::BFloat16 => "bfloat16 LE",
        }
    }
}

/// Summary metrics for a decoded floating-point vector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorStats {
    pub kind: VectorElementKind,
    pub dimensions: usize,
    pub min: f64,
    pub max: f64,
    pub l2_norm: f64,
}

/// Decoded vector payload: summary metrics plus formatted numeric array text.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedVector {
    pub stats: VectorStats,
    pub values: Vec<f64>,
    pub text: String,
}

/// Decodes packed little-endian floats (`float32`, `float64`, `float16`, or `bfloat16`),
/// rejecting empty blobs, misaligned byte lengths, and `NaN` / `Infinity` elements.
pub fn decode(kind: VectorElementKind, bytes: &[u8]) -> Result<DecodedVector, String> {
    if bytes.is_empty() {
        return Err("empty input".to_string());
    }
    let width = kind.byte_width();
    if !bytes.len().is_multiple_of(width) {
        return Err(format!("byte length {} is not divisible by {width}", bytes.len()));
    }

    let dimensions = bytes.len() / width;
    let mut values = Vec::with_capacity(dimensions);
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut max_abs = 0.0_f64;

    for (index, chunk) in bytes.chunks_exact(width).enumerate() {
        let value = decode_element(kind, chunk);
        if !value.is_finite() {
            return Err(format!("non-finite value at index {index}"));
        }
        let normalized = if value == 0.0 { 0.0 } else { value };
        min = min.min(normalized);
        max = max.max(normalized);
        max_abs = max_abs.max(normalized.abs());
        values.push(normalized);
    }

    let l2_norm = compute_l2_norm(&values, max_abs);
    let text = format_values(kind, &values);
    Ok(DecodedVector {
        stats: VectorStats {
            kind,
            dimensions,
            min,
            max,
            l2_norm,
        },
        values,
        text,
    })
}

fn decode_element(kind: VectorElementKind, chunk: &[u8]) -> f64 {
    match kind {
        VectorElementKind::Float32 => {
            let bits = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            f64::from(f32::from_bits(bits))
        }
        VectorElementKind::Float64 => {
            let bits = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            f64::from_bits(bits)
        }
        VectorElementKind::Float16 => f16_to_f64(u16::from_le_bytes([chunk[0], chunk[1]])),
        VectorElementKind::BFloat16 => bf16_to_f64(u16::from_le_bytes([chunk[0], chunk[1]])),
    }
}

/// Converts an IEEE 754 binary16 bit pattern to `f64`.
pub fn f16_to_f64(bits: u16) -> f64 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = (bits >> 10) & 0x1F;
    let mut frac = u32::from(bits & 0x03FF);

    let f32_bits = if exp == 0x1F {
        if frac != 0 {
            return f64::NAN;
        }
        sign | 0x7F80_0000
    } else if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut shifted_exp: u32 = 127 - 14;
            while (frac & 0x0400) == 0 {
                frac <<= 1;
                shifted_exp -= 1;
            }
            frac &= 0x03FF;
            sign | (shifted_exp << 23) | (frac << 13)
        }
    } else {
        let shifted_exp = u32::from(exp) + (127 - 15);
        sign | (shifted_exp << 23) | (frac << 13)
    };

    f64::from(f32::from_bits(f32_bits))
}

/// Converts a bfloat16 bit pattern to `f64`.
pub fn bf16_to_f64(bits: u16) -> f64 {
    f64::from(f32::from_bits(u32::from(bits) << 16))
}

fn compute_l2_norm(values: &[f64], max_abs: f64) -> f64 {
    if max_abs == 0.0 {
        return 0.0;
    }
    let scaled_sum: f64 = values
        .iter()
        .map(|&v| {
            let ratio = v / max_abs;
            ratio * ratio
        })
        .sum();
    max_abs * scaled_sum.sqrt()
}

fn format_values(kind: VectorElementKind, values: &[f64]) -> String {
    const PER_LINE: usize = 8;
    if values.len() <= PER_LINE {
        let joined = values
            .iter()
            .map(|&v| format_scalar(kind, v))
            .collect::<Vec<_>>()
            .join(", ");
        return format!("[{joined}]");
    }
    let mut out = String::from("[\n");
    for (idx, chunk) in values.chunks(PER_LINE).enumerate() {
        out.push_str("  ");
        for (inner, &val) in chunk.iter().enumerate() {
            if inner > 0 {
                out.push_str(", ");
            }
            out.push_str(&format_scalar(kind, val));
        }
        if (idx + 1) * PER_LINE < values.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push(']');
    out
}

fn format_scalar(kind: VectorElementKind, value: f64) -> String {
    match kind {
        VectorElementKind::Float32 | VectorElementKind::Float16 | VectorElementKind::BFloat16 => {
            (value as f32).to_string()
        }
        VectorElementKind::Float64 => value.to_string(),
    }
}

/// Formats compact vector metrics for inline badges and captions.
pub fn format_summary_number(value: f64) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    let abs = normalized.abs();
    if abs >= 10_000.0 || (abs > 0.0 && abs < 1e-4) {
        format!("{normalized:.4e}")
    } else {
        let s = format!("{normalized:.4}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_params::{ParamKind, encode_param};

    #[test]
    fn decodes_float32_and_float64_vectors_with_stats() {
        let f32_bytes = encode_param(ParamKind::Float32, "[3, 4]").expect("encode f32");
        let decoded = decode(VectorElementKind::Float32, &f32_bytes).expect("decode f32");
        assert_eq!(decoded.stats.dimensions, 2);
        assert!((decoded.stats.min - 3.0).abs() < 1e-6);
        assert!((decoded.stats.max - 4.0).abs() < 1e-6);
        assert!((decoded.stats.l2_norm - 5.0).abs() < 1e-6);
        assert_eq!(decoded.text, "[3, 4]");

        let f64_bytes = encode_param(ParamKind::Float64, "[-1.5, 2.5]").expect("encode f64");
        let decoded = decode(VectorElementKind::Float64, &f64_bytes).expect("decode f64");
        assert_eq!(decoded.stats.dimensions, 2);
        assert_eq!(decoded.stats.min, -1.5);
        assert_eq!(decoded.stats.max, 2.5);
        assert!((decoded.stats.l2_norm - (1.5_f64.hypot(2.5))).abs() < 1e-12);
    }

    #[test]
    fn decodes_f16_and_bf16_roundtrip_and_subnormals() {
        let f16_bytes = encode_param(ParamKind::Float16, "[1.0, -2.5, 0.0]").expect("encode f16");
        let decoded = decode(VectorElementKind::Float16, &f16_bytes).expect("decode f16");
        assert_eq!(decoded.values, vec![1.0, -2.5, 0.0]);

        // Smallest positive f16 subnormal: 0x0001 -> 2^-24
        let subnormal = decode(VectorElementKind::Float16, &[0x01, 0x00]).expect("subnormal f16");
        assert!((subnormal.values[0] - 2.0_f64.powi(-24)).abs() < 1e-12);

        let bf16_bytes = encode_param(ParamKind::BFloat16, "[1.5, -0.25]").expect("encode bf16");
        let decoded = decode(VectorElementKind::BFloat16, &bf16_bytes).expect("decode bf16");
        assert_eq!(decoded.values, vec![1.5, -0.25]);
    }

    #[test]
    fn rejects_empty_misaligned_and_non_finite_vectors() {
        assert!(decode(VectorElementKind::Float32, &[]).is_err());
        assert!(decode(VectorElementKind::Float32, &[1, 2, 3]).is_err());
        assert!(decode(VectorElementKind::Float64, &[0; 12]).is_err());

        let nan_f32 = f32::NAN.to_le_bytes();
        assert!(decode(VectorElementKind::Float32, &nan_f32).is_err());

        let inf_f64 = f64::INFINITY.to_le_bytes();
        assert!(decode(VectorElementKind::Float64, &inf_f64).is_err());

        // f16 NaN: 0x7E00
        assert!(decode(VectorElementKind::Float16, &[0x00, 0x7E]).is_err());
        // bf16 +Inf: 0x7F80
        assert!(decode(VectorElementKind::BFloat16, &[0x80, 0x7F]).is_err());
    }

    #[test]
    fn large_finite_float64_norm_does_not_overflow() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&3e200_f64.to_le_bytes());
        bytes.extend_from_slice(&4e200_f64.to_le_bytes());
        let decoded = decode(VectorElementKind::Float64, &bytes).expect("large f64");
        assert!(decoded.stats.l2_norm.is_finite());
        assert!((decoded.stats.l2_norm - 5e200).abs() / 5e200 < 1e-12);
    }
}
