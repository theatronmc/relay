use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::Instant,
};

/// A token bucket that may go into debt: a sender over the rate is delayed, never dropped.
pub struct Bucket {
    bytes_per_second: f64,
    burst: f64,
    state: Mutex<(f64, Instant)>,
}

impl Bucket {
    pub fn new(mbit_per_second: f64) -> Self {
        let bytes_per_second = mbit_per_second * 1_000_000.0 / 8.0;
        let burst = bytes_per_second / 10.0;
        Self {
            bytes_per_second,
            burst,
            state: Mutex::new((burst, Instant::now())),
        }
    }

    fn take(&self, bytes: usize) -> Duration {
        let mut state = self.state.lock();
        let (tokens, last) = &mut *state;
        let now = Instant::now();
        *tokens = (*tokens + (now - *last).as_secs_f64() * self.bytes_per_second).min(self.burst);
        *last = now;
        *tokens -= bytes as f64;
        if *tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-*tokens / self.bytes_per_second)
        }
    }

    /// Waits until the bucket can pay for `bytes`.
    pub async fn pay(&self, bytes: usize) {
        let delay = self.take(bytes);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

/// Copies until `reader` ends, holding each chunk back until the bucket can pay for it.
pub async fn copy(
    reader: &mut (impl AsyncRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    bucket: &Bucket,
    counter: &AtomicU64,
) -> std::io::Result<()> {
    let mut buf = vec![0; 16 * 1024];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        bucket.pay(n).await;
        writer.write_all(&buf[..n]).await?;
        writer.flush().await?;
        counter.fetch_add(n as u64, Ordering::Relaxed);
    }
}
