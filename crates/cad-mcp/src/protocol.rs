//! JSON-RPC 2.0 envelopes for the MCP methods this gateway serves.

use serde::Serialize;
use serde_json::{Value, json};

use crate::error::GatewayError;

pub const JSONRPC: &str = "2.0";
pub const SERVER_NAME: &str = "aicad-mcp";
pub const PROTOCOL_VERSION: &str = "2025-03-26";

#[derive(Debug)]
pub struct RpcRequest {
    pub id: Option<Value>,
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct ReviewRevisions {
    pub branch_revision: u64,
    pub main_revision: u64,
}

pub fn parse_request(line: &str) -> Result<RpcRequest, GatewayError> {
    let value: Value = serde_json::from_str(line)
        .map_err(|err| GatewayError::new("E_JSONRPC_PARSE", err.to_string()))?;
    if value.is_array() {
        return Err(GatewayError::invalid(
            "JSON-RPC batches are not accepted on this gateway",
        ));
    }
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if method.is_empty() {
        return Err(GatewayError::invalid("JSON-RPC method is missing"));
    }
    if value.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC) {
        return Err(GatewayError::invalid("jsonrpc must be \"2.0\""));
    }
    Ok(RpcRequest {
        id: value.get("id").cloned(),
        method,
        params: value.get("params").cloned().unwrap_or(Value::Null),
    })
}

pub fn success(id: &Value, result: Value) -> Value {
    json!({
        "jsonrpc": JSONRPC,
        "id": id,
        "result": result,
    })
}

pub fn failure(id: Option<&Value>, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": JSONRPC,
        "id": id.cloned().unwrap_or(Value::Null),
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

pub fn tool_result(payload: Value, is_error: bool) -> Value {
    tool_result_with_images(payload, Vec::new(), is_error)
}

/// Attach PNG bytes as MCP image blocks, in the order supplied by the caller.
pub fn tool_result_with_images(payload: Value, images: Vec<Vec<u8>>, is_error: bool) -> Value {
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
    let mut content = Vec::with_capacity(1 + images.len());
    content.push(json!({ "type": "text", "text": text }));
    content.extend(images.into_iter().map(
        |png| json!({ "type": "image", "mimeType": "image/png", "data": encode_base64(&png) }),
    ));
    json!({ "content": content, "isError": is_error })
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let symbol = |index: u8| char::from(ALPHABET[usize::from(index)]);
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        encoded.push(symbol(first >> 2));
        encoded.push(symbol(((first & 0b11) << 4) | (second >> 4)));
        encoded.push(if chunk.len() >= 2 {
            symbol(((second & 0b1111) << 2) | (third >> 6))
        } else {
            '='
        });
        encoded.push(if chunk.len() == 3 {
            symbol(third & 0b11_1111)
        } else {
            '='
        });
    }
    encoded
}

/// Rough upper bound for cl100k / o200k on compact JSON.
///
/// Counting one token per three UTF-8 bytes overshoots those encodings for
/// this schema, so a value under 3,500 here is under the V-01 budget.
pub fn estimate_tokens(json: &str) -> usize {
    json.len().div_ceil(3)
}
