use std::io::Read;

use bytes::{BufMut, Bytes, BytesMut};
use flate2::read::GzDecoder;
use market_model::{error::MarketError, venue::VenueId};
use prost::Message;
use smol_str::{SmolStr, format_smolstr};

pub const PACKET_TYPE_REQUEST: u8 = 1;
pub const PACKET_TYPE_RESPONSE: u8 = 2;
pub const PACKET_TYPE_PUSH: u8 = 3;
pub const FLAG_VERIFY: u8 = 0x10;
pub const FLAG_GZIP: u8 = 0x20;
pub const MAX_BODY_BYTES: usize = 0x00FF_FFFF;

pub(crate) const VERIFY_TAIL_BYTES: usize = 24;
pub(crate) const DEFAULT_FRAME_TIMEOUT_MS: u16 = 30_000;

const REQ_HEADER_BYTES: usize = 11;
const RESP_HEADER_BYTES: usize = 10;
const PUSH_HEADER_BYTES: usize = 5;

#[derive(Debug, Eq, PartialEq)]
pub enum DecodedFrame {
    Request {
        cmd: u8,
        req_id: u32,
        timeout_ms: u16,
        body: Bytes,
    },
    Response {
        cmd: u8,
        req_id: u32,
        status: u8,
        body: Bytes,
    },
    Push {
        cmd: u8,
        body: Bytes,
    },
}

pub fn encode_request(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    body: &[u8],
) -> Result<Bytes, MarketError> {
    encode_request_with_limit(cmd, req_id, timeout_ms, body, MAX_BODY_BYTES)
}

pub(crate) fn encode_request_with_limit(
    cmd: u8,
    req_id: u32,
    timeout_ms: u16,
    body: &[u8],
    max_body_bytes: usize,
) -> Result<Bytes, MarketError> {
    let body_len = body.len();
    if body_len > max_body_bytes {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("longbridge request body exceeds max frame size"),
        });
    }
    let mut buf = BytesMut::with_capacity(REQ_HEADER_BYTES + body_len);
    buf.put_u8(PACKET_TYPE_REQUEST);
    buf.put_u8(cmd);
    buf.put_u32(req_id);
    buf.put_u16(timeout_ms);
    buf.put_u8(((body_len >> 16) & 0xFF) as u8);
    buf.put_u8(((body_len >> 8) & 0xFF) as u8);
    buf.put_u8((body_len & 0xFF) as u8);
    buf.extend_from_slice(body);
    Ok(buf.freeze())
}

pub fn decode_frame(raw: &[u8]) -> Result<DecodedFrame, MarketError> {
    decode_frame_with_limit(raw, MAX_BODY_BYTES)
}

pub(crate) fn decode_frame_with_limit(
    raw: &[u8],
    max_body_bytes: usize,
) -> Result<DecodedFrame, MarketError> {
    if raw.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("empty longbridge binary frame"),
        });
    }
    let flags = raw[0];
    let pkt_type = flags & 0x0F;
    let tail_len = if (flags & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let is_gzip = (flags & FLAG_GZIP) != 0;

    match pkt_type {
        PACKET_TYPE_REQUEST => {
            if raw.len() < REQ_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge request frame"),
                });
            }
            let cmd = raw[1];
            let req_id = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]);
            let timeout_ms = u16::from_be_bytes([raw[6], raw[7]]);
            let body_len = read_u24(raw[8], raw[9], raw[10]);
            if REQ_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge request frame length mismatch"),
                });
            }
            let body = decode_body(
                &raw[REQ_HEADER_BYTES..REQ_HEADER_BYTES + body_len],
                is_gzip,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Request {
                cmd,
                req_id,
                timeout_ms,
                body,
            })
        }
        PACKET_TYPE_RESPONSE => {
            if raw.len() < RESP_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge response frame"),
                });
            }
            let cmd = raw[1];
            let req_id = u32::from_be_bytes([raw[2], raw[3], raw[4], raw[5]]);
            let status = raw[6];
            let body_len = read_u24(raw[7], raw[8], raw[9]);
            if RESP_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge response frame length mismatch"),
                });
            }
            let body = decode_body(
                &raw[RESP_HEADER_BYTES..RESP_HEADER_BYTES + body_len],
                is_gzip,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Response {
                cmd,
                req_id,
                status,
                body,
            })
        }
        PACKET_TYPE_PUSH => {
            if raw.len() < PUSH_HEADER_BYTES + tail_len {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("truncated longbridge push frame"),
                });
            }
            let cmd = raw[1];
            let body_len = read_u24(raw[2], raw[3], raw[4]);
            if PUSH_HEADER_BYTES + body_len + tail_len != raw.len() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("longbridge push frame length mismatch"),
                });
            }
            let body = decode_body(
                &raw[PUSH_HEADER_BYTES..PUSH_HEADER_BYTES + body_len],
                is_gzip,
                max_body_bytes,
            )?;
            Ok(DecodedFrame::Push { cmd, body })
        }
        _ => Err(MarketError::Protocol {
            reason: SmolStr::new_static("unknown longbridge packet type"),
        }),
    }
}

fn read_u24(b0: u8, b1: u8, b2: u8) -> usize {
    ((b0 as usize) << 16) | ((b1 as usize) << 8) | (b2 as usize)
}

fn decode_body(slice: &[u8], is_gzip: bool, max_body_bytes: usize) -> Result<Bytes, MarketError> {
    if !is_gzip {
        if slice.len() > max_body_bytes {
            return Err(MarketError::Protocol {
                reason: SmolStr::new_static("longbridge frame body exceeds max size"),
            });
        }
        return Ok(Bytes::copy_from_slice(slice));
    }
    let mut decoder = GzDecoder::new(slice).take((max_body_bytes + 1) as u64);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid gzip longbridge frame body"),
        })?;
    if out.len() > max_body_bytes {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("decompressed longbridge frame body exceeds max size"),
        });
    }
    Ok(Bytes::from(out))
}

pub(crate) fn map_proto_error(cmd: u8, status: u8, body: &[u8]) -> MarketError {
    if cmd == longbridge_proto::control::Command::CmdAuth as u8 {
        return MarketError::CredentialsRequired(VenueId::Longbridge);
    }
    match longbridge_proto::Error::decode(body) {
        Ok(err) => match err.code {
            301606 => MarketError::RateLimited,
            301602 => MarketError::Network {
                reason: format_smolstr!("longbridge server error {}: {}", err.code, err.msg),
                retryable: true,
            },
            _ => MarketError::Protocol {
                reason: format_smolstr!("longbridge error {}: {}", err.code, err.msg),
            },
        },
        Err(_) => MarketError::Protocol {
            reason: format_smolstr!("longbridge cmd {cmd} failed with status {status}"),
        },
    }
}
