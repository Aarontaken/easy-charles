use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use bytes::Bytes;
use serde::Serialize;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct MediaBodyStore {
    inner: Arc<MediaBodyStoreInner>,
}

struct MediaBodyStoreInner {
    root: PathBuf,
    max_entry_bytes: usize,
    max_total_bytes: usize,
    max_records: usize,
    state: Mutex<MediaBodyState>,
}

struct MediaBodyState {
    generation: u64,
    records: HashMap<String, MediaBodyRecord>,
    order: VecDeque<String>,
    complete_order: VecDeque<String>,
    total_bytes: usize,
}

struct MediaBodyRecord {
    content_encoding: Option<String>,
    state: MediaBodyRecordState,
}

enum MediaBodyRecordState {
    Capturing,
    Complete { path: PathBuf, size: usize },
    TooLarge { total_size: usize },
    Failed { message: String },
    Evicted { total_size: usize },
}

#[derive(Clone)]
pub(crate) struct StoredMediaBody {
    pub path: PathBuf,
    pub size: usize,
    pub content_encoding: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct MediaBodyStatus {
    pub eligible: bool,
    pub state: &'static str,
    pub stored_size: Option<usize>,
    pub total_size: Option<usize>,
    pub max_size: usize,
    pub message: Option<String>,
}

pub(crate) struct MediaCapture {
    store: MediaBodyStore,
    session_id: String,
    generation: u64,
    path: PathBuf,
    file: Option<tokio::fs::File>,
    observed_size: usize,
    too_large: bool,
    write_error: Option<String>,
    finished: bool,
}

impl MediaBodyStore {
    pub fn new(
        data_dir: &std::path::Path,
        max_entry_bytes: usize,
        max_total_bytes: usize,
        max_records: usize,
    ) -> Result<Self> {
        let root = data_dir.join(format!(
            "media-preview-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root)
            .with_context(|| format!("failed to create media preview cache {}", root.display()))?;
        Ok(Self {
            inner: Arc::new(MediaBodyStoreInner {
                root,
                max_entry_bytes,
                max_total_bytes,
                max_records: max_records.max(1),
                state: Mutex::new(MediaBodyState {
                    generation: 0,
                    records: HashMap::new(),
                    order: VecDeque::new(),
                    complete_order: VecDeque::new(),
                    total_bytes: 0,
                }),
            }),
        })
    }

    pub async fn begin_capture(
        &self,
        session_id: &str,
        content_type: &str,
        content_encoding: Option<&str>,
    ) -> Option<MediaCapture> {
        if !is_media_preview_type(content_type) || self.inner.max_entry_bytes == 0 {
            return None;
        }

        let path = self.inner.root.join(format!("{}.body", Uuid::new_v4()));
        let generation = self.register_capture(
            session_id,
            content_encoding.filter(|value| !value.eq_ignore_ascii_case("identity")),
        );

        match tokio::fs::File::create(&path).await {
            Ok(file) => Some(MediaCapture {
                store: self.clone(),
                session_id: session_id.to_string(),
                generation,
                path,
                file: Some(file),
                observed_size: 0,
                too_large: false,
                write_error: None,
                finished: false,
            }),
            Err(error) => {
                self.record_failed(
                    session_id,
                    generation,
                    format!("failed to create media cache file: {error}"),
                );
                None
            }
        }
    }

    pub fn stored(&self, session_id: &str) -> Option<StoredMediaBody> {
        let state = self.inner.state.lock().expect("media body store poisoned");
        let record = state.records.get(session_id)?;
        let MediaBodyRecordState::Complete { path, size } = &record.state else {
            return None;
        };
        Some(StoredMediaBody {
            path: path.clone(),
            size: *size,
            content_encoding: record.content_encoding.clone(),
        })
    }

    pub fn status(&self, session_id: &str, content_type: Option<&str>) -> MediaBodyStatus {
        let eligible = content_type.is_some_and(is_media_preview_type);
        if !eligible {
            return MediaBodyStatus {
                eligible: false,
                state: "not_eligible",
                stored_size: None,
                total_size: None,
                max_size: self.inner.max_entry_bytes,
                message: None,
            };
        }

        let state = self.inner.state.lock().expect("media body store poisoned");
        let Some(record) = state.records.get(session_id) else {
            return MediaBodyStatus {
                eligible: true,
                state: "missing",
                stored_size: None,
                total_size: None,
                max_size: self.inner.max_entry_bytes,
                message: Some("complete media body was not captured".to_string()),
            };
        };

        let (name, stored_size, total_size, message) = match &record.state {
            MediaBodyRecordState::Capturing => ("capturing", None, None, None),
            MediaBodyRecordState::Complete { size, .. } => {
                ("complete", Some(*size), Some(*size), None)
            }
            MediaBodyRecordState::TooLarge { total_size } => (
                "too_large",
                None,
                Some(*total_size),
                Some(format!(
                    "media body exceeded the per-response limit of {} bytes",
                    self.inner.max_entry_bytes
                )),
            ),
            MediaBodyRecordState::Failed { message } => {
                ("failed", None, None, Some(message.clone()))
            }
            MediaBodyRecordState::Evicted { total_size } => (
                "evicted",
                None,
                Some(*total_size),
                Some("media body was evicted from the bounded cache".to_string()),
            ),
        };
        MediaBodyStatus {
            eligible: true,
            state: name,
            stored_size,
            total_size,
            max_size: self.inner.max_entry_bytes,
            message,
        }
    }

    pub fn clear(&self) {
        let paths = {
            let mut state = self.inner.state.lock().expect("media body store poisoned");
            state.generation = state.generation.wrapping_add(1);
            let paths = state
                .records
                .values()
                .filter_map(|record| match &record.state {
                    MediaBodyRecordState::Complete { path, .. } => Some(path.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            state.records.clear();
            state.order.clear();
            state.complete_order.clear();
            state.total_bytes = 0;
            paths
        };
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn clear_except(&self, keep_ids: &std::collections::HashSet<String>) {
        if keep_ids.is_empty() {
            self.clear();
            return;
        }
        let paths = {
            let mut state = self.inner.state.lock().expect("media body store poisoned");
            let remove_ids = state
                .records
                .keys()
                .filter(|id| !keep_ids.contains(*id))
                .cloned()
                .collect::<Vec<_>>();
            let mut paths = Vec::new();
            for id in remove_ids {
                if let Some(record) = state.records.remove(&id) {
                    if let MediaBodyRecordState::Complete { path, size } = record.state {
                        state.total_bytes = state.total_bytes.saturating_sub(size);
                        paths.push(path);
                    }
                }
            }
            state.order.retain(|id| keep_ids.contains(id));
            state.complete_order.retain(|id| keep_ids.contains(id));
            paths
        };
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }

    fn register_capture(&self, session_id: &str, content_encoding: Option<&str>) -> u64 {
        let mut remove_paths = Vec::new();
        let generation = {
            let mut state = self.inner.state.lock().expect("media body store poisoned");
            if let Some(old) = state.records.remove(session_id) {
                if let MediaBodyRecordState::Complete { path, size } = old.state {
                    state.total_bytes = state.total_bytes.saturating_sub(size);
                    remove_paths.push(path);
                }
            }
            state.records.insert(
                session_id.to_string(),
                MediaBodyRecord {
                    content_encoding: content_encoding.map(ToString::to_string),
                    state: MediaBodyRecordState::Capturing,
                },
            );
            state.order.push_back(session_id.to_string());

            while state.records.len() > self.inner.max_records {
                let Some(oldest) = state.order.pop_front() else {
                    break;
                };
                if oldest == session_id {
                    continue;
                }
                if let Some(old) = state.records.remove(&oldest) {
                    if let MediaBodyRecordState::Complete { path, size } = old.state {
                        state.total_bytes = state.total_bytes.saturating_sub(size);
                        remove_paths.push(path);
                    }
                }
            }
            state.generation
        };
        for path in remove_paths {
            let _ = std::fs::remove_file(path);
        }
        generation
    }

    fn record_complete(
        &self,
        session_id: &str,
        generation: u64,
        path: PathBuf,
        size: usize,
    ) -> bool {
        let mut remove_paths = Vec::new();
        let accepted = {
            let mut state = self.inner.state.lock().expect("media body store poisoned");
            if state.generation != generation || !state.records.contains_key(session_id) {
                false
            } else {
                if let Some(record) = state.records.get_mut(session_id) {
                    record.state = MediaBodyRecordState::Complete {
                        path: path.clone(),
                        size,
                    };
                }
                state.total_bytes = state.total_bytes.saturating_add(size);
                state.complete_order.push_back(session_id.to_string());

                while state.total_bytes > self.inner.max_total_bytes {
                    let Some(oldest) = state.complete_order.pop_front() else {
                        break;
                    };
                    let Some(record) = state.records.get_mut(&oldest) else {
                        continue;
                    };
                    let MediaBodyRecordState::Complete {
                        path: old_path,
                        size: old_size,
                    } = &record.state
                    else {
                        continue;
                    };
                    let old_path = old_path.clone();
                    let old_size = *old_size;
                    record.state = MediaBodyRecordState::Evicted {
                        total_size: old_size,
                    };
                    state.total_bytes = state.total_bytes.saturating_sub(old_size);
                    remove_paths.push(old_path);
                }
                true
            }
        };
        for old_path in remove_paths {
            let _ = std::fs::remove_file(old_path);
        }
        accepted
    }

    fn record_too_large(&self, session_id: &str, generation: u64, total_size: usize) {
        let mut state = self.inner.state.lock().expect("media body store poisoned");
        if state.generation != generation {
            return;
        }
        if let Some(record) = state.records.get_mut(session_id) {
            record.state = MediaBodyRecordState::TooLarge { total_size };
        }
    }

    fn record_failed(&self, session_id: &str, generation: u64, message: String) {
        let mut state = self.inner.state.lock().expect("media body store poisoned");
        if state.generation != generation {
            return;
        }
        if let Some(record) = state.records.get_mut(session_id) {
            record.state = MediaBodyRecordState::Failed { message };
        }
    }
}

impl MediaCapture {
    pub async fn write_chunk(&mut self, chunk: &Bytes) {
        self.observed_size = self.observed_size.saturating_add(chunk.len());
        if self.too_large || self.write_error.is_some() {
            return;
        }
        if self.observed_size > self.store.inner.max_entry_bytes {
            self.too_large = true;
            self.file.take();
            let _ = tokio::fs::remove_file(&self.path).await;
            return;
        }
        if let Some(file) = &mut self.file {
            if let Err(error) = file.write_all(chunk).await {
                self.write_error = Some(format!("failed to write media cache file: {error}"));
                self.file.take();
                let _ = tokio::fs::remove_file(&self.path).await;
            }
        }
    }

    pub async fn finish(mut self, stream_error: Option<String>) {
        let result = if let Some(error) = stream_error.or_else(|| self.write_error.take()) {
            self.file.take();
            let _ = tokio::fs::remove_file(&self.path).await;
            Err(error)
        } else if self.too_large {
            Err(String::new())
        } else {
            if let Some(file) = &mut self.file {
                if let Err(error) = file.flush().await {
                    self.file.take();
                    let _ = tokio::fs::remove_file(&self.path).await;
                    self.finished = true;
                    self.store.record_failed(
                        &self.session_id,
                        self.generation,
                        format!("failed to flush media cache file: {error}"),
                    );
                    return;
                }
            }
            self.file.take();
            Ok(())
        };

        self.finished = true;
        match result {
            Ok(()) => {
                if !self.store.record_complete(
                    &self.session_id,
                    self.generation,
                    self.path.clone(),
                    self.observed_size,
                ) {
                    let _ = tokio::fs::remove_file(&self.path).await;
                }
            }
            Err(_error) if self.too_large => {
                self.store
                    .record_too_large(&self.session_id, self.generation, self.observed_size)
            }
            Err(error) => self
                .store
                .record_failed(&self.session_id, self.generation, error),
        }
    }
}

impl Drop for MediaCapture {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
        self.store.record_failed(
            &self.session_id,
            self.generation,
            "media capture task ended before completion".to_string(),
        );
    }
}

impl Drop for MediaBodyStoreInner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn is_media_preview_type(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    mime.starts_with("image/")
        || mime.starts_with("audio/")
        || mime.starts_with("video/")
        || mime.starts_with("font/")
        || mime == "application/pdf"
        || mime.starts_with("application/font")
        || mime.starts_with("application/x-font")
        || mime == "application/vnd.ms-fontobject"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_webui_media_types() {
        assert!(is_media_preview_type("image/png"));
        assert!(is_media_preview_type("application/pdf; charset=binary"));
        assert!(is_media_preview_type("font/woff2"));
        assert!(!is_media_preview_type("application/json"));
    }

    #[tokio::test]
    async fn completes_and_evicts_bounded_files() {
        let tempdir = tempfile::tempdir().unwrap();
        let store = MediaBodyStore::new(tempdir.path(), 8, 5, 10).unwrap();

        let mut first = store.begin_capture("one", "image/png", None).await.unwrap();
        first.write_chunk(&Bytes::from_static(b"12345")).await;
        first.finish(None).await;
        assert!(store.stored("one").is_some());

        let mut second = store.begin_capture("two", "image/png", None).await.unwrap();
        second.write_chunk(&Bytes::from_static(b"abcde")).await;
        second.finish(None).await;

        assert!(store.stored("one").is_none());
        assert_eq!(store.status("one", Some("image/png")).state, "evicted");
        assert!(store.stored("two").is_some());
    }

    #[tokio::test]
    async fn marks_oversized_capture_without_keeping_partial_file() {
        let tempdir = tempfile::tempdir().unwrap();
        let store = MediaBodyStore::new(tempdir.path(), 4, 10, 10).unwrap();
        let mut capture = store
            .begin_capture("large", "video/mp4", None)
            .await
            .unwrap();
        capture.write_chunk(&Bytes::from_static(b"12345")).await;
        capture.finish(None).await;

        let status = store.status("large", Some("video/mp4"));
        assert_eq!(status.state, "too_large");
        assert_eq!(status.total_size, Some(5));
        assert!(store.stored("large").is_none());
    }
}
