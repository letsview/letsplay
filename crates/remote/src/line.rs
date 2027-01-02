//! 서버와의 연결 하나를 나눠 쓴다
use lp_core::PlayError;
use std::future::Future;
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// 이만큼 안 쓰면 끊고, 다시 쓸 때 새로 잇는다. 조용하던 연결은 죽었어도 한참 뒤에야 알게 된다
pub const IDLE: Duration = Duration::from_secs(60);

fn runtime() -> &'static tokio::runtime::Runtime {
    static R: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    R.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("remote").enable_all().build().expect("스레드를 만들지 못함"))
}
/// 시작만 하고, 답은 나중에 받는다
pub fn start<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    runtime().spawn(async move {
        let _ = tx.send(f.await);
    });
    rx
}
/// 끝날 때까지 기다린다. 부르는 쪽이 다른 런타임의 스레드여도 된다(block_on 은 거기서 죽는다)
pub fn wait<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> Result<T, PlayError> {
    start(f).recv().map_err(|_| crate::unreachable("작업이 멈춤"))
}

/// 서버에 한 일이 안 된 까닭
pub enum Fail {
    /// 연결이 죽었다 — 새로 이어 한 번 더 해 볼 만하다
    Lost(String),
    Told(PlayError),
}
impl From<PlayError> for Fail {
    fn from(e: PlayError) -> Self {
        Fail::Told(e)
    }
}
impl From<Fail> for PlayError {
    fn from(f: Fail) -> Self {
        match f {
            Fail::Lost(m) => crate::unreachable(m),
            Fail::Told(e) => e,
        }
    }
}

type Held<C> = Mutex<Option<(Arc<C>, Instant)>>;
pub struct Line<C>(Arc<Held<C>>);
impl<C> Clone for Line<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<C> Default for Line<C> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
}

impl<C: Send + Sync + 'static> Line<C> {
    /// 이은 것이 있으면 그것을, 없으면 `make` 로 이어서
    async fn get<F: Future<Output = Result<C, PlayError>> + Send>(&self, make: impl FnOnce() -> F + Send) -> Result<Arc<C>, PlayError> {
        let mut held = self.0.lock().await;
        if let Some((c, used)) = held.as_mut().filter(|(_, used)| used.elapsed() < IDLE) {
            *used = Instant::now();
            return Ok(c.clone());
        }
        let c = Arc::new(make().await?);
        *held = Some((c.clone(), Instant::now()));
        let (line, mine) = (Arc::downgrade(&self.0), Arc::downgrade(&c));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE).await;
                let Some(line) = line.upgrade() else { return };
                let mut held = line.lock().await;
                match held.as_ref() {
                    Some((c, used)) if std::ptr::eq(Arc::as_ptr(c), mine.as_ptr()) => {
                        if used.elapsed() >= IDLE {
                            *held = None; // 읽는 중인 것은 따로 쥐고 있어 끊기지 않는다
                            return;
                        }
                    }
                    _ => return,
                }
            }
        });
        Ok(c)
    }

    /// 이어서 `job` 을 한다. 도중에 연결이 죽었으면 새로 이어 한 번 더
    pub async fn with<T, F, G>(&self, make: impl Fn() -> F + Send + Sync, job: impl Fn(Arc<C>) -> G + Send + Sync) -> Result<T, PlayError>
    where
        F: Future<Output = Result<C, PlayError>> + Send,
        G: Future<Output = Result<T, Fail>> + Send,
    {
        let c = self.get(&make).await?;
        match job(c.clone()).await {
            Err(Fail::Lost(_)) => {
                {
                    let mut held = self.0.lock().await;
                    if held.as_ref().is_some_and(|(h, _)| Arc::ptr_eq(h, &c)) {
                        *held = None;
                    }
                }
                Ok(job(self.get(&make).await?).await?)
            }
            r => Ok(r?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    #[test]
    fn connects_again_once_when_the_line_is_dead() {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let line = Line::<u32>::default();
        let make = || async { Ok(MADE.fetch_add(1, SeqCst)) };
        let go = |dead: u32| {
            let line = line.clone();
            wait(async move { line.with(make, |c| async move { if *c < dead { Err(Fail::Lost("끊김".into())) } else { Ok(*c) } }).await }).unwrap()
        };
        assert_eq!((go(0).unwrap(), go(0).unwrap()), (0, 0), "이은 것을 다시 쓰지 않음");
        assert_eq!(go(1).unwrap(), 1);
        assert!(go(9).is_err());
        assert_eq!(MADE.load(SeqCst), 3, "죽은 서버에 거듭 이음");
    }
}
