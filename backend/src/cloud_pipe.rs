use crate::{
    app::{ApiError, AppState},
    cloud,
    cloud_shared_memory::{self as shared, Writer},
    thumbnail,
};
use anyhow::{Result, ensure};
use axum::{
    Json,
    body::{Bytes, to_bytes},
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    io::ErrorKind,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, mpsc},
    task::JoinSet,
};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const SLOTS: usize = 8;
const SHARED_FLAG: u8 = 0x80;

#[derive(Default)]
pub(crate) struct PipeStats {
    shared_responses: AtomicU64,
    shared_bytes: AtomicU64,
    inline_responses: AtomicU64,
    inline_bytes: AtomicU64,
}

impl PipeStats {
    pub(crate) fn snapshot(&self) -> Value {
        serde_json::json!({
            "shared_responses": self.shared_responses.load(Ordering::Relaxed),
            "shared_bytes": self.shared_bytes.load(Ordering::Relaxed),
            "inline_responses": self.inline_responses.load(Ordering::Relaxed),
            "inline_bytes": self.inline_bytes.load(Ordering::Relaxed),
        })
    }
}

#[derive(Deserialize)]
struct Request {
    operation: String,
    params: Value,
    #[serde(default)]
    shared_slot: Option<usize>,
}

async fn read_frame(input: &mut (impl AsyncRead + Unpin)) -> Result<Option<(u64, Request)>> {
    let mut size = [0; 4];
    if input.read(&mut size[..1]).await? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut size[1..]).await?;
    let size = u32::from_le_bytes(size) as usize;
    ensure!((9..=MAX_REQUEST).contains(&size), "IPC 请求长度无效");
    let mut id = [0; 8];
    input.read_exact(&mut id).await?;
    let mut payload = vec![0; size - id.len()];
    input.read_exact(&mut payload).await?;
    Ok(Some((
        u64::from_le_bytes(id),
        serde_json::from_slice(&payload)?,
    )))
}

fn invalid() -> Response {
    ApiError(StatusCode::BAD_REQUEST, "IPC 请求无效".into()).into_response()
}

async fn dispatch(state: Arc<AppState>, request: Request) -> Response {
    match request.operation.as_str() {
        "search" => match serde_json::from_value(request.params) {
            Ok(params) => cloud::export_search(State(state), Json(params))
                .await
                .into_response(),
            Err(_) => invalid(),
        },
        "document" => match serde_json::from_value(request.params) {
            Ok(params) => cloud::export_document(State(state), Query(params))
                .await
                .into_response(),
            Err(_) => invalid(),
        },
        "thumbnail" => match serde_json::from_value(request.params) {
            Ok(params) => thumbnail::export(State(state), Query(params))
                .await
                .into_response(),
            Err(_) => invalid(),
        },
        _ => invalid(),
    }
}

struct Reply {
    id: u64,
    slot: Option<usize>,
    status: u16,
    mime: u8,
    bytes: Bytes,
}

async fn response_frame(id: u64, slot: Option<usize>, response: Response) -> Reply {
    let status = response.status();
    let mime = match response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        Some("application/json") => 1,
        Some("image/png") => 2,
        Some("image/jpeg") => 3,
        _ => 0,
    };
    let limit = if matches!(mime, 2 | 3) {
        thumbnail::MAX_THUMBNAIL
    } else {
        MAX_RESPONSE
    };
    let (status, mime, bytes) = match to_bytes(response.into_body(), limit).await {
        Ok(bytes) => (status.as_u16(), mime, bytes),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            0,
            Default::default(),
        ),
    };
    Reply {
        id,
        slot,
        status,
        mime,
        bytes,
    }
}

async fn write_reply(
    output: &mut (impl AsyncWrite + Unpin),
    mapping: &mut Option<Writer>,
    stats: &PipeStats,
    reply: Reply,
) -> std::io::Result<()> {
    let shared_slot = reply.slot.filter(|slot| {
        reply.bytes.len() >= shared::THRESHOLD
            && mapping
                .as_mut()
                .is_some_and(|mapping| mapping.publish(*slot, reply.id, &reply.bytes))
    });
    let mut header = [0u8; 15];
    let payload_length = if shared_slot.is_some() {
        8
    } else {
        reply.bytes.len()
    };
    header[..4].copy_from_slice(&((11 + payload_length) as u32).to_le_bytes());
    header[4..12].copy_from_slice(&reply.id.to_le_bytes());
    header[12..14].copy_from_slice(&reply.status.to_le_bytes());
    header[14] = reply.mime
        | if shared_slot.is_some() {
            SHARED_FLAG
        } else {
            0
        };
    output.write_all(&header).await?;
    if let Some(slot) = shared_slot {
        let mut descriptor = [0u8; 8];
        descriptor[..4].copy_from_slice(&(slot as u32).to_le_bytes());
        descriptor[4..].copy_from_slice(&(reply.bytes.len() as u32).to_le_bytes());
        output.write_all(&descriptor).await?;
        stats
            .shared_bytes
            .fetch_add(reply.bytes.len() as u64, Ordering::Relaxed);
        stats.shared_responses.fetch_add(1, Ordering::Relaxed);
    } else {
        output.write_all(&reply.bytes).await?;
        stats
            .inline_bytes
            .fetch_add(reply.bytes.len() as u64, Ordering::Relaxed);
        stats.inline_responses.fetch_add(1, Ordering::Relaxed);
    }
    output.flush().await
}

pub(crate) async fn run(
    state: Arc<AppState>,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    mut mapping: Option<Writer>,
    stats: Arc<PipeStats>,
) -> Result<()> {
    let shutdown = state.shutdown.clone();
    let (send, mut receive) = mpsc::channel::<Reply>(SLOTS);
    let read = async {
        let slots = Arc::new(Semaphore::new(SLOTS));
        let mut tasks = JoinSet::new();
        while let Some((id, request)) = read_frame(&mut input).await? {
            while tasks.try_join_next().is_some() {}
            let permit = slots.clone().acquire_owned().await?;
            let state = state.clone();
            let send = send.clone();
            tasks.spawn(async move {
                let _permit = permit;
                let slot = request.shared_slot;
                let response =
                    match tokio::time::timeout(Duration::from_secs(18), dispatch(state, request))
                        .await
                    {
                        Ok(response) => response,
                        Err(_) => {
                            ApiError(StatusCode::SERVICE_UNAVAILABLE, "云端索引请求超时".into())
                                .into_response()
                        }
                    };
                let frame = response_frame(id, slot, response).await;
                let _ = send.send(frame).await;
            });
        }
        Ok::<(), anyhow::Error>(())
    };
    let write = async {
        while let Some(frame) = receive.recv().await {
            write_reply(&mut output, &mut mapping, &stats, frame).await?;
        }
        Ok::<(), std::io::Error>(())
    };
    tokio::select! {
        result = read => result,
        result = write => match result {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
            result => Ok(result?),
        },
        _ = shutdown.cancelled() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn response_frames_preserve_binary_thumbnail() -> Result<()> {
        let bytes = b"\x89PNG\r\n\x1a\n";
        let response = ([(header::CONTENT_TYPE, "image/png")], bytes.as_slice()).into_response();
        let reply = response_frame(17, None, response).await;
        let mut frame = Vec::new();
        write_reply(&mut frame, &mut None, &PipeStats::default(), reply).await?;
        assert_eq!(
            u32::from_le_bytes(frame[..4].try_into()?) as usize,
            frame.len() - 4
        );
        assert_eq!(u64::from_le_bytes(frame[4..12].try_into()?), 17);
        assert_eq!(u16::from_le_bytes(frame[12..14].try_into()?), 200);
        assert_eq!(frame[14], 2);
        assert_eq!(&frame[15..], bytes);
        Ok(())
    }

    #[tokio::test]
    async fn shared_descriptor_and_inline_fallback() -> Result<()> {
        let mut mapping = Some(Writer::create()?);
        let stats = PipeStats::default();
        let mut frame = Vec::new();
        let bytes = vec![23; shared::THRESHOLD];
        let reply = response_frame(18, Some(2), bytes.clone().into_response()).await;
        write_reply(&mut frame, &mut mapping, &stats, reply).await?;
        assert_eq!(frame.len(), 23);
        assert_eq!(frame[14], SHARED_FLAG);
        assert_eq!(u32::from_le_bytes(frame[15..19].try_into()?), 2);
        assert_eq!(
            u32::from_le_bytes(frame[19..23].try_into()?) as usize,
            bytes.len()
        );
        assert_eq!(stats.snapshot()["shared_responses"], 1);
        frame.clear();
        let reply = response_frame(19, Some(2), bytes.clone().into_response()).await;
        write_reply(&mut frame, &mut mapping, &stats, reply).await?;
        assert_eq!(frame[14], 0);
        assert_eq!(&frame[15..], &bytes);
        assert_eq!(stats.snapshot()["inline_responses"], 1);
        frame.clear();
        let reply = response_frame(20, Some(1), vec![1; 16].into_response()).await;
        write_reply(&mut frame, &mut mapping, &stats, reply).await?;
        assert_eq!(frame.len(), 31);
        assert_eq!(frame[14], 0);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_or_truncated_frame_is_rejected() {
        assert!(
            read_frame(&mut [255, 255, 255, 255].as_slice())
                .await
                .is_err()
        );
        assert!(read_frame(&mut [9, 0].as_slice()).await.is_err());
        assert!(read_frame(&mut [].as_slice()).await.unwrap().is_none());
    }
}
