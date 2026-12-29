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

//! Pure-Rust wrapper re-encoding for exact-inverse compression and Base64 layers.

use std::fmt;
use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use lz4_flex::block::compress_prepend_size;
use lz4_flex::frame::FrameEncoder as Lz4FrameEncoder;
use ruzstd::encoding::{CompressionLevel, compress_to_vec as zstd_compress_to_vec};
use snap::write::FrameEncoder as SnapFrameEncoder;

use super::format::WrapperLayer;

/// Error returned when a wrapper chain cannot be re-encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    UnsupportedLayer(WrapperLayer),
    Io(String),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLayer(layer) => write!(f, "wrapper layer {} cannot be re-encoded", layer.label()),
            Self::Io(msg) => write!(f, "wrapper encode failed: {msg}"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Returns `true` when `layer` has a pure-Rust encoder that preserves its
/// detected framing/alphabet variant.
pub fn layer_is_encodable(layer: &WrapperLayer) -> bool {
    !matches!(layer, WrapperLayer::SnappyXerial)
}

/// Encodes `payload` through `layers` (outermost first), applying the
/// innermost layer first.
pub fn encode_layers(layers: &[WrapperLayer], payload: &[u8]) -> Result<Vec<u8>, EncodeError> {
    let mut buf = payload.to_vec();
    for layer in layers.iter().rev() {
        buf = encode_one_layer(*layer, &buf)?;
    }
    Ok(buf)
}

fn encode_one_layer(layer: WrapperLayer, data: &[u8]) -> Result<Vec<u8>, EncodeError> {
    match layer {
        WrapperLayer::Gzip => {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).map_err(|e| EncodeError::Io(e.to_string()))?;
            enc.finish().map_err(|e| EncodeError::Io(e.to_string()))
        }
        WrapperLayer::Zlib => {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).map_err(|e| EncodeError::Io(e.to_string()))?;
            enc.finish().map_err(|e| EncodeError::Io(e.to_string()))
        }
        WrapperLayer::Zstd => Ok(zstd_compress_to_vec(data, CompressionLevel::Fastest)),
        WrapperLayer::SnappyFramed => {
            let mut enc = SnapFrameEncoder::new(Vec::new());
            enc.write_all(data).map_err(|e| EncodeError::Io(e.to_string()))?;
            enc.into_inner().map_err(|e| EncodeError::Io(e.to_string()))
        }
        WrapperLayer::Lz4Frame => {
            let mut enc = Lz4FrameEncoder::new(Vec::new());
            enc.write_all(data).map_err(|e| EncodeError::Io(e.to_string()))?;
            enc.finish().map_err(|e| EncodeError::Io(e.to_string()))
        }
        WrapperLayer::Lz4Block => Ok(compress_prepend_size(data)),
        WrapperLayer::Base64 { url_safe, padded } => {
            let encoded = match (url_safe, padded) {
                (false, true) => STANDARD.encode(data),
                (false, false) => STANDARD_NO_PAD.encode(data),
                (true, true) => URL_SAFE.encode(data),
                (true, false) => URL_SAFE_NO_PAD.encode(data),
            };
            Ok(encoded.into_bytes())
        }
        WrapperLayer::SnappyXerial => Err(EncodeError::UnsupportedLayer(layer)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{DataFormat, DecodeFormat, NoopViewer, decode_value, peel_inner_bytes};

    #[test]
    fn layer_encodability_covers_all_variants() {
        for layer in [
            WrapperLayer::Gzip,
            WrapperLayer::Zlib,
            WrapperLayer::Zstd,
            WrapperLayer::SnappyFramed,
            WrapperLayer::Lz4Frame,
            WrapperLayer::Lz4Block,
            WrapperLayer::Base64 {
                url_safe: false,
                padded: true,
            },
            WrapperLayer::Base64 {
                url_safe: false,
                padded: false,
            },
            WrapperLayer::Base64 {
                url_safe: true,
                padded: true,
            },
            WrapperLayer::Base64 {
                url_safe: true,
                padded: false,
            },
        ] {
            assert!(layer_is_encodable(&layer), "{layer:?} should be encodable");
        }
        assert!(!layer_is_encodable(&WrapperLayer::SnappyXerial));
        assert_eq!(
            encode_layers(&[WrapperLayer::SnappyXerial], b"hello"),
            Err(EncodeError::UnsupportedLayer(WrapperLayer::SnappyXerial))
        );
    }

    #[test]
    fn round_trips_every_single_encodable_layer_through_decode_value() {
        // Length 23 (`% 3 == 2`) forces `=` padding when padded, and byte values
        // include `0xfb`/`0xff` or plain JSON so standard/url-safe alphabets are tested.
        let json_payload = br#"{"hello":"world","n":1}"#;
        for layer in [
            WrapperLayer::Gzip,
            WrapperLayer::Zlib,
            WrapperLayer::Zstd,
            WrapperLayer::SnappyFramed,
            WrapperLayer::Lz4Frame,
            WrapperLayer::Lz4Block,
        ] {
            let encoded = encode_layers(&[layer], json_payload).expect("encode compression");
            let decoded = decode_value(&encoded, DecodeFormat::Auto, 1000, true, &NoopViewer);
            assert!(!decoded.truncated, "{layer:?} must not truncate");
            assert_eq!(decoded.layers, vec![layer], "{layer:?} layer mismatch");
            assert_eq!(decoded.inner_format, DataFormat::Json, "{layer:?} inner_format");
            assert_eq!(
                peel_inner_bytes(&encoded, &decoded.layers).as_deref(),
                Some(json_payload.as_slice()),
                "{layer:?} peeled payload mismatch"
            );
        }

        // Base64 variants with payload containing binary-free text producing `+`/`/` or `-`/`_`
        // is verified below, and plain UTF-8 JSON round-trips with exact padding when len % 3 != 0.
        let text_14 = b"hello world 14";
        for padded in [true, false] {
            let layer = WrapperLayer::Base64 {
                url_safe: false,
                padded,
            };
            let encoded = encode_layers(&[layer], text_14).expect("encode base64");
            let decoded = decode_value(&encoded, DecodeFormat::Auto, 1000, true, &NoopViewer);
            assert!(!decoded.truncated);
            assert_eq!(decoded.layers, vec![layer]);
            assert_eq!(decoded.inner_format, DataFormat::Text);
            assert_eq!(decoded.text.as_deref(), Some("hello world 14"));
        }

        // Text with bytes whose base64 uses index 62 (`+` vs `-`) and 63 (`/` vs `_`), len 13 (% 3 == 1).
        let text_with_url_chars = "??>>hello????".as_bytes();
        for url_safe in [false, true] {
            for padded in [true, false] {
                let layer = WrapperLayer::Base64 { url_safe, padded };
                let encoded = encode_layers(&[layer], text_with_url_chars).expect("encode base64 variant");
                let decoded = decode_value(&encoded, DecodeFormat::Auto, 1000, true, &NoopViewer);
                assert!(!decoded.truncated);
                assert_eq!(decoded.layers, vec![layer], "variant {layer:?}");
                assert_eq!(decoded.inner_format, DataFormat::Text);
                assert_eq!(decoded.text.as_deref(), Some("??>>hello????"));
            }
        }
    }

    #[test]
    fn round_trips_two_layer_chains_and_empty_zstd() {
        let json_payload = br#"{"nested":true,"count":42}"#;
        let chains = [
            vec![
                WrapperLayer::Base64 {
                    url_safe: false,
                    padded: true,
                },
                WrapperLayer::Gzip,
            ],
            vec![
                WrapperLayer::Base64 {
                    url_safe: true,
                    padded: false,
                },
                WrapperLayer::Lz4Block,
            ],
            vec![WrapperLayer::Gzip, WrapperLayer::Zlib],
            vec![
                WrapperLayer::Zstd,
                WrapperLayer::Base64 {
                    url_safe: false,
                    padded: true,
                },
            ],
            vec![WrapperLayer::SnappyFramed, WrapperLayer::Lz4Frame],
        ];

        for chain in chains {
            let encoded = encode_layers(&chain, json_payload).expect("encode chain");
            let decoded = decode_value(&encoded, DecodeFormat::Auto, 1000, true, &NoopViewer);
            assert!(!decoded.truncated, "{chain:?}");
            assert_eq!(decoded.inner_format, DataFormat::Json, "{chain:?}");
            assert_eq!(decoded.layers.len(), chain.len(), "{chain:?}");
            for (expected, actual) in chain.iter().zip(decoded.layers.iter()) {
                match (expected, actual) {
                    (WrapperLayer::Base64 { .. }, WrapperLayer::Base64 { .. }) => {
                        // When encoded bytes happen to be alphanumeric or len % 3 == 0,
                        // both variants are valid representations of the same Base64 text.
                        assert_eq!(
                            encode_layers(&decoded.layers, json_payload).expect("re-encode"),
                            encoded
                        );
                    }
                    _ => assert_eq!(expected, actual, "layer mismatch in {chain:?}"),
                }
            }
            assert_eq!(
                peel_inner_bytes(&encoded, &decoded.layers).as_deref(),
                Some(json_payload.as_slice())
            );
        }

        // Empty payload under zstd produces a valid empty frame and decodes back to empty text.
        let zstd_empty = encode_layers(&[WrapperLayer::Zstd], b"").expect("zstd empty");
        let decoded = decode_value(&zstd_empty, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(decoded.layers, vec![WrapperLayer::Zstd]);
        assert_eq!(decoded.inner_format, DataFormat::Text);
        assert_eq!(decoded.text.as_deref(), Some(""));

        // Explicit 2-layer `url-safe unpadded base64 -> lz4 block` with unambiguous `-`/`_` and `% 3 != 0` length.
        let lz4_chain = [
            WrapperLayer::Base64 {
                url_safe: true,
                padded: false,
            },
            WrapperLayer::Lz4Block,
        ];
        let payload_with_url_chars = br#"{"msg":"??>>hello????"}"#;
        let encoded = encode_layers(&lz4_chain, payload_with_url_chars).expect("encode url-safe lz4 block");
        let b64_text = std::str::from_utf8(&encoded).expect("base64 ascii");
        assert!(!b64_text.contains('='));
        assert!(b64_text.contains('-') || b64_text.contains('_'));
        let decoded = decode_value(&encoded, DecodeFormat::Auto, 1000, true, &NoopViewer);
        assert_eq!(decoded.layers, lz4_chain);
        assert_eq!(decoded.inner_format, DataFormat::Json);
        assert!(!decoded.truncated);
    }
}
