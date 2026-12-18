use anyhow::{Result, ensure};
use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use tokio_util::codec::LengthDelimitedCodec;
use uuid::Uuid;

pub const SUBPROTOCOL: &str = "superjar-terminal.v1";
pub const MAX_INPUT: usize = 64 * 1024;
pub const MAX_CONTROL: usize = 8 * 1024;
pub const DATA: u8 = 1;
pub const JSON: u8 = 2;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    pub fn validate(self) -> Result<Self> {
        ensure!(
            (1..=500).contains(&self.cols) && (1..=500).contains(&self.rows),
            "invalid size"
        );
        Ok(self)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Attach {
        nonce: String,
        #[serde(flatten)]
        size: Size,
    },
    Resize {
        #[serde(flatten)]
        size: Size,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerRequest {
    List,
    Create { id: Uuid },
    Terminate { id: Uuid },
    Attach { id: Uuid, size: Size },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerReply {
    Ok,
    Ended,
    Sessions { ids: Vec<Uuid> },
    Error,
}

pub fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .max_frame_length(MAX_INPUT + 1)
        .new_codec()
}

pub fn json_frame<T: Serialize>(value: &T) -> Result<Bytes> {
    let json = serde_json::to_vec(value)?;
    ensure!(json.len() <= MAX_CONTROL, "oversized control");
    Ok(data_frame(JSON, &json))
}

pub fn data_frame(kind: u8, data: &[u8]) -> Bytes {
    let mut frame = BytesMut::with_capacity(data.len() + 1);
    frame.extend_from_slice(&[kind]);
    frame.extend_from_slice(data);
    frame.freeze()
}

pub fn parse_json<T: serde::de::DeserializeOwned>(frame: &[u8]) -> Result<T> {
    ensure!(
        frame.first() == Some(&JSON) && frame.len() <= MAX_CONTROL + 1,
        "invalid control frame"
    );
    Ok(serde_json::from_slice(&frame[1..])?)
}

pub fn tmux_name(id: Uuid) -> String {
    format!("sj-{}", id.simple())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dimensions_and_control() {
        assert!(Size { cols: 0, rows: 10 }.validate().is_err());
        assert!(
            Size {
                cols: 500,
                rows: 500
            }
            .validate()
            .is_ok()
        );
        let msg = Control::Resize {
            size: Size { cols: 80, rows: 24 },
        };
        assert!(matches!(
            parse_json::<Control>(&json_frame(&msg).unwrap()).unwrap(),
            Control::Resize { .. }
        ));
        assert!(parse_json::<Control>(&data_frame(DATA, b"invalid")).is_err());
    }
}
