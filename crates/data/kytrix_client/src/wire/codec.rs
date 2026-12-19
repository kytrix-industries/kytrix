use bytes::Bytes;

use crate::wire::schema::{
    ClientFrame, ClientRequest, MAX_CLIENT_WS_FRAME_BYTES, MAX_SERVER_WS_FRAME_BYTES, ServerFrame,
    WireError, deduplicate_topics, validate_server_frame_bounds,
};

pub fn encode_client_frame_into(
    frame: &ClientFrame,
    buf: &mut bitcode::Buffer,
) -> Result<Bytes, WireError> {
    frame.validate_bounds()?;
    let encoded = buf.encode(frame);
    if encoded.len() > MAX_CLIENT_WS_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            actual: encoded.len(),
            max: MAX_CLIENT_WS_FRAME_BYTES,
        });
    }
    Ok(Bytes::copy_from_slice(encoded))
}

pub fn decode_server_frame_with(
    bytes: &[u8],
    buf: &mut bitcode::Buffer,
) -> Result<ServerFrame, WireError> {
    if bytes.len() > MAX_SERVER_WS_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            actual: bytes.len(),
            max: MAX_SERVER_WS_FRAME_BYTES,
        });
    }
    let frame = buf
        .decode::<ServerFrame>(bytes)
        .map_err(|_| WireError::DecodeFailed)?;
    validate_server_frame_bounds(&frame)?;
    Ok(frame)
}

pub fn encode_server_frame_into(frame: &ServerFrame, buf: &mut bitcode::Buffer) -> Bytes {
    Bytes::copy_from_slice(buf.encode(frame))
}

pub fn decode_client_frame_with(
    bytes: &[u8],
    buf: &mut bitcode::Buffer,
) -> Result<ClientFrame, WireError> {
    if bytes.len() > MAX_CLIENT_WS_FRAME_BYTES {
        return Err(WireError::FrameTooLarge {
            actual: bytes.len(),
            max: MAX_CLIENT_WS_FRAME_BYTES,
        });
    }
    let mut frame = buf
        .decode::<ClientFrame>(bytes)
        .map_err(|_| WireError::DecodeFailed)?;
    frame.validate_bounds()?;
    if let ClientRequest::SetSubscriptions { topics } = &mut frame.request {
        deduplicate_topics(topics);
    }
    Ok(frame)
}
