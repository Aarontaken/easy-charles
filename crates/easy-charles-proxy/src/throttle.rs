use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use std::sync::RwLock;
use tokio::time::Instant;

use easy_charles_core::throttle::ThrottleConfig;

/// Shared throttle state, cheaply clonable for every stream.
pub(crate) type ThrottleState = Arc<RwLock<ThrottleConfig>>;

/// Wraps an `http_body::Body<Data = Bytes>` and rate-limits the data frames
/// according to the download limit in [`ThrottleConfig`].
pub(crate) struct ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    inner: B,
    state: ThrottleState,
    pending: Option<(Bytes, Instant)>,
}

impl<B> ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    pub fn new(inner: B, state: ThrottleState) -> Self {
        Self {
            inner,
            state,
            pending: None,
        }
    }
}

pub(crate) struct UploadThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    inner: B,
    state: ThrottleState,
    pending: Option<(Bytes, Instant)>,
}

impl<B> UploadThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    pub fn new(inner: B, state: ThrottleState) -> Self {
        Self {
            inner,
            state,
            pending: None,
        }
    }
}

impl<B> Body for UploadThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin + Send + 'static,
    B::Error: Send + 'static,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, B::Error>>> {
        if let Some((ref data, held_since)) = self.pending {
            let ready = match should_upload_throttle(&self.state) {
                Some(bps) => {
                    held_since.elapsed() >= Duration::from_secs_f64(data.len() as f64 / bps as f64)
                }
                None => true,
            };
            if ready {
                let data = self.pending.take().unwrap().0;
                return Poll::Ready(Some(Ok(Frame::data(data))));
            }
            let waker = cx.waker().clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                waker.wake();
            });
            return Poll::Pending;
        }

        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if frame.is_data() {
                    let data = frame.into_data().unwrap();
                    match should_upload_throttle(&self.state) {
                        Some(bps) => {
                            let needed = Duration::from_secs_f64(data.len() as f64 / bps as f64);
                            if needed > Duration::ZERO {
                                self.pending = Some((data, Instant::now()));
                                let delay = needed.min(Duration::from_millis(10));
                                let waker = cx.waker().clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    waker.wake();
                                });
                                return Poll::Pending;
                            }
                        }
                        None => {}
                    }
                    return Poll::Ready(Some(Ok(Frame::data(data))));
                }
                Poll::Ready(Some(Ok(frame)))
            }
            other => other,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.pending.is_none() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl<B> Body for ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin + Send + 'static,
    B::Error: Send + 'static,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, B::Error>>> {
        // Emit a previously buffered throttled frame if enough time passed.
        if let Some((ref data, held_since)) = self.pending {
            let ready = match should_throttle(&self.state, data.len()) {
                Some(bps) => {
                    held_since.elapsed() >= Duration::from_secs_f64(data.len() as f64 / bps as f64)
                }
                None => true,
            };
            if ready {
                let data = self.pending.take().unwrap().0;
                return Poll::Ready(Some(Ok(Frame::data(data))));
            }
            let waker = cx.waker().clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                waker.wake();
            });
            return Poll::Pending;
        }

        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if frame.is_data() {
                    let data = frame.into_data().unwrap();
                    match should_throttle(&self.state, data.len()) {
                        Some(bps) => {
                            let needed = Duration::from_secs_f64(data.len() as f64 / bps as f64);
                            if needed > Duration::ZERO {
                                self.pending = Some((data, Instant::now()));
                                let delay = needed.min(Duration::from_millis(10));
                                let waker = cx.waker().clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    waker.wake();
                                });
                                return Poll::Pending;
                            }
                        }
                        None => {}
                    }
                    return Poll::Ready(Some(Ok(Frame::data(data))));
                }
                Poll::Ready(Some(Ok(frame)))
            }
            other => other,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.pending.is_none() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Returns `Some(bps)` if throttling should be active, `None` otherwise.
fn should_throttle(state: &ThrottleState, _data_len: usize) -> Option<u64> {
    let cfg = match state.read() {
        Ok(g) => g,
        Err(_) => return None,
    };
    if !cfg.enabled {
        return None;
    }
    cfg.download_bps.filter(|b| *b > 0)
}

fn should_upload_throttle(state: &ThrottleState) -> Option<u64> {
    let cfg = match state.read() {
        Ok(g) => g,
        Err(_) => return None,
    };
    if !cfg.enabled {
        return None;
    }
    cfg.upload_bps.filter(|b| *b > 0)
}

pub(crate) async fn delay_before_upstream_request(state: &ThrottleState) {
    let latency_ms = match state.read() {
        Ok(g) if g.enabled => g.latency_ms,
        _ => None,
    };
    if let Some(ms) = latency_ms.filter(|ms| *ms > 0) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::BodyExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn disabled_throttle_passes_frames_immediately() {
        let state = Arc::new(RwLock::new(ThrottleConfig::default()));
        let inner = http_body_util::Full::new(Bytes::from("hello world"));
        let mut body = ThrottledBody::new(inner, state);
        let collected = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(collected, Bytes::from("hello world"));
    }

    #[tokio::test]
    async fn enabled_throttle_delays_frames() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: Some(200),
            upload_bps: None,
            latency_ms: None,
            preset_name: "Custom".into(),
        }));
        let inner = http_body_util::Full::new(Bytes::from(vec![0u8; 200]));
        let mut body = ThrottledBody::new(inner, state);
        let start = tokio::time::Instant::now();
        let mut collected = Vec::new();
        while let Some(frame) = body.frame().await {
            if let Ok(d) = frame.unwrap().into_data() {
                collected.extend_from_slice(&d);
            }
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() > 800,
            "expected >800ms, got {}ms",
            elapsed.as_millis()
        );
        assert_eq!(collected.len(), 200);
    }

    #[tokio::test]
    async fn unlimited_bps_passes_immediately() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: None,
            upload_bps: None,
            latency_ms: None,
            preset_name: "Off".into(),
        }));
        let inner = http_body_util::Full::new(Bytes::from("hello"));
        let mut body = ThrottledBody::new(inner, state);
        let start = tokio::time::Instant::now();
        let frame = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(start.elapsed().as_millis() < 100);
        assert_eq!(frame, Bytes::from("hello"));
    }

    #[tokio::test]
    async fn enabled_upload_throttle_delays_request_frames() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: None,
            upload_bps: Some(200),
            latency_ms: None,
            preset_name: "Custom".into(),
        }));
        let inner = http_body_util::Full::new(Bytes::from(vec![0u8; 200]));
        let mut body = UploadThrottledBody::new(inner, state);
        let start = tokio::time::Instant::now();
        let mut collected = Vec::new();
        while let Some(frame) = body.frame().await {
            if let Ok(d) = frame.unwrap().into_data() {
                collected.extend_from_slice(&d);
            }
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() > 800,
            "expected >800ms, got {}ms",
            elapsed.as_millis()
        );
        assert_eq!(collected.len(), 200);
    }

    #[tokio::test]
    async fn enabled_latency_delays_before_upstream_request() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: None,
            upload_bps: None,
            latency_ms: Some(120),
            preset_name: "Custom".into(),
        }));
        let start = tokio::time::Instant::now();
        delay_before_upstream_request(&state).await;
        assert!(
            start.elapsed().as_millis() >= 100,
            "expected latency delay, got {}ms",
            start.elapsed().as_millis()
        );
    }
}
