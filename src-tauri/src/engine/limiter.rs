use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

/// 令牌桶限速器。`rate` 为字节/秒,0 表示不限速。
/// 允许透支:先扣除令牌,不足时睡眠补足,因此并发调用的总速率受控。
pub struct Limiter {
    rate: AtomicU64,
    state: Mutex<State>,
}

struct State {
    tokens: f64,
    last: Instant,
}

impl Limiter {
    pub fn new(rate: u64) -> Arc<Self> {
        Arc::new(Self {
            rate: AtomicU64::new(rate),
            state: Mutex::new(State {
                tokens: 0.0,
                last: Instant::now(),
            }),
        })
    }

    pub fn set_rate(&self, rate: u64) {
        self.rate.store(rate, Ordering::Relaxed);
    }

    pub async fn acquire(&self, n: usize) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let wait = {
            let Ok(mut s) = self.state.lock() else { return };
            let now = Instant::now();
            let elapsed = now.duration_since(s.last).as_secs_f64();
            s.last = now;
            s.tokens = (s.tokens + elapsed * rate as f64).min(rate as f64);
            s.tokens -= n as f64;
            if s.tokens < 0.0 {
                Some(Duration::from_secs_f64(-s.tokens / rate as f64))
            } else {
                None
            }
        };
        if let Some(d) = wait {
            tokio::time::sleep(d).await;
        }
    }
}
