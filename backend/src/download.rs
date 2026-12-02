use crate::app::{ApiError, ApiResult, AppState};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const LIFETIME: Duration = Duration::from_secs(120);
const MAX_TICKETS: usize = 16;

#[derive(Serialize)]
pub(crate) struct Ticket {
    id: String,
}

struct Entry {
    response: Response,
    expires: Instant,
    access: Vec<Arc<AtomicBool>>,
}

impl Entry {
    fn valid(&self) -> bool {
        self.expires > Instant::now()
            && self
                .access
                .iter()
                .all(|access| access.load(Ordering::Acquire))
    }
}

#[derive(Default)]
pub(crate) struct DownloadStore {
    entries: Mutex<HashMap<String, Entry>>,
}

impl DownloadStore {
    pub(crate) fn prune(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, entry| entry.valid());
        }
    }

    pub(crate) fn issue(
        &self,
        response: Response,
        access: Option<Arc<AtomicBool>>,
    ) -> ApiResult<Ticket> {
        self.issue_many(response, access.into_iter().collect())
    }

    pub(crate) fn issue_many(&self, response: Response, access: Vec<Arc<AtomicBool>>) -> ApiResult<Ticket> {
        let entry = Entry {
            response,
            expires: Instant::now() + LIFETIME,
            access,
        };
        if !entry.valid() {
            return Err(ApiError(StatusCode::GONE, "资料库已移除".into()));
        }
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "下载服务不可用".into()))?;
        entries.retain(|_, entry| entry.valid());
        if entries.len() >= MAX_TICKETS {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "下载任务繁忙".into(),
            ));
        }
        let id = uuid::Uuid::new_v4().to_string();
        entries.insert(id.clone(), entry);
        Ok(Ticket { id })
    }

    fn take(&self, id: &str) -> ApiResult<Response> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "下载服务不可用".into()))?;
        let entry = entries
            .remove(id)
            .filter(Entry::valid)
            .ok_or_else(|| ApiError(StatusCode::GONE, "下载凭据已失效，请重新发起下载".into()))?;
        Ok(entry.response)
    }
}

pub(crate) async fn redeem(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    state.downloads.take(&id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn tickets_are_single_use_and_revoked_with_root_access() {
        let store = DownloadStore::default();
        let access = Arc::new(AtomicBool::new(true));
        let ticket = store
            .issue(Response::new(Body::from("file")), Some(access.clone()))
            .unwrap();
        assert!(store.take(&ticket.id).is_ok());
        assert!(store.take(&ticket.id).is_err());
        let ticket = store
            .issue(Response::new(Body::empty()), Some(access.clone()))
            .unwrap();
        access.store(false, Ordering::Release);
        assert!(store.take(&ticket.id).is_err());
    }
}
