use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Condvar;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// うごイラ・アニメーション画像で共通の上限フレーム数
pub(crate) const MAX_MEDIA_FRAMES: usize = 2_000;
/// CPU キャッシュ予算上限（96 MiB）
pub(crate) const MEDIA_CACHE_MAX_BYTES: u64 = 96 * 1024 * 1024;
/// CPU フォールバック経路および `target_box` 未指定時の安全解像度上限（長辺）
pub(crate) const MEDIA_DEFAULT_DOWNSCALE_SIDE: u32 = 1920;

struct ControlState {
    cancelled: bool,
    paused: bool,
}

/// 再生スレッドのキャンセル・一時停止・割り込み可能待機を管理する共通プリミティブ。
pub(crate) struct PlayerControl {
    cancelled: AtomicBool,
    paused: AtomicBool,
    state: Mutex<ControlState>,
    wake_cv: Condvar,
}

impl PlayerControl {
    pub(crate) fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            state: Mutex::new(ControlState {
                cancelled: false,
                paused: false,
            }),
            wake_cv: Condvar::new(),
        }
    }

    #[inline]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            self.wake_cv.notify_all();
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if let Ok(mut state) = self.state.lock() {
            let changed = state.paused != paused;
            state.paused = paused;
            self.paused.store(paused, Ordering::Release);
            if changed && !paused {
                self.wake_cv.notify_all();
            }
        } else {
            self.paused.store(paused, Ordering::Release);
        }
    }

    /// キャンセルで即座に起床できる待機。キャンセル済みなら `false` を返す。
    pub(crate) fn wait_interruptible(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return false;
        }
        if duration.is_zero() {
            return true;
        }
        let Ok(guard) = self.state.lock() else {
            return !self.is_cancelled();
        };
        let (guard, _) = self
            .wake_cv
            .wait_timeout_while(guard, duration, |s| !s.cancelled)
            .unwrap_or_else(|e| e.into_inner());
        !guard.cancelled
    }

    /// 最小化などで一時停止中の間ブロックする。解除・キャンセルの双方で即座に起床する。
    pub(crate) fn wait_while_paused(&self) -> bool {
        if !self.is_paused() {
            return !self.is_cancelled();
        }
        let Ok(guard) = self.state.lock() else {
            return !self.is_cancelled();
        };
        let guard = self
            .wake_cv
            .wait_while(guard, |s| s.paused && !s.cancelled)
            .unwrap_or_else(|e| e.into_inner());
        !guard.cancelled
    }
}

/// 一時停止を考慮しつつ前フレームからの経過時間を調整して待機する。
/// キャンセル済みなら `false` を返す。
pub(crate) fn pace_wait(
    control: &PlayerControl,
    last_present: Option<Instant>,
    prev_delay: Duration,
) -> bool {
    if !control.wait_while_paused() {
        return false;
    }
    if let Some(last) = last_present {
        let elapsed = last.elapsed();
        if elapsed < prev_delay && !control.wait_interruptible(prev_delay - elapsed) {
            return false;
        }
    }
    control.wait_while_paused()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_interruptible_and_paused_handle_zero_and_cancelled() {
        let ctrl = PlayerControl::new();
        assert!(ctrl.wait_interruptible(Duration::ZERO));
        assert!(ctrl.wait_while_paused());
        assert!(pace_wait(&ctrl, None, Duration::from_millis(50)));
        assert!(pace_wait(
            &ctrl,
            Some(Instant::now() - Duration::from_millis(50)),
            Duration::from_millis(10)
        ));

        ctrl.cancel();
        assert!(!ctrl.wait_interruptible(Duration::ZERO));
        assert!(!ctrl.wait_while_paused());
        assert!(!pace_wait(&ctrl, Some(Instant::now()), Duration::from_secs(10)));
    }
}
