use crate::{
    app::{ApiError, AppState},
    cloud, thumbnail,
};
use anyhow::{Result, ensure};
use axum::{
    Json,
    body::to_bytes,
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::Value;
use std::{io::ErrorKind, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, mpsc},
    task::JoinSet,
};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const SLOTS: usize = 8;

#[derive(Deserialize)]
struct Request {
    operation: String,
    params: Value,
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

async fn response_frame(id: u64, response: Response) -> Vec<u8> {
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
    let mut frame = Vec::with_capacity(15 + bytes.len());
    frame.extend_from_slice(&((11 + bytes.len()) as u32).to_le_bytes());
    frame.extend_from_slice(&id.to_le_bytes());
    frame.extend_from_slice(&status.to_le_bytes());
    frame.push(mime);
    frame.extend_from_slice(&bytes);
    frame
}

pub(crate) async fn run(
    state: Arc<AppState>,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let shutdown = state.shutdown.clone();
    let (send, mut receive) = mpsc::channel::<Vec<u8>>(SLOTS);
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
                let response = dispatch(state, request).await;
                let frame = response_frame(id, response).await;
                let _ = send.send(frame).await;
            });
        }
        Ok::<(), anyhow::Error>(())
    };
    let write = async {
        while let Some(frame) = receive.recv().await {
            output.write_all(&frame).await?;
            output.flush().await?;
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
        let frame = response_frame(17, response).await;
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
