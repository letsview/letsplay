//! 여러 조각을 한꺼번에 물어 읽는다. 하나씩 물으면 답이 오가는 시간만큼 느리다(먼 서버일수록)
use crate::line::start;
use std::collections::VecDeque;
use std::future::Future;
use std::io::{Error, Read, Result};
use std::sync::mpsc::Receiver;

type Chunk = std::result::Result<Vec<u8>, String>;

pub struct Ahead<A> {
    ask: A,
    at: u64,
    size: u64,
    chunk: u32,
    /// 한꺼번에 물을 수. 탐색하며 조금만 읽고 마는 일이 많아 하나에서 시작해 늘린다
    now: usize,
    most: usize,
    coming: VecDeque<(u32, Receiver<Chunk>)>,
    have: std::io::Cursor<Vec<u8>>,
}

impl<A, F> Ahead<A>
where
    A: Fn(u64, u32) -> F + Send,
    F: Future<Output = Chunk> + Send + 'static,
{
    /// `ask(자리, 길이)` 는 그만큼을 다 준다
    pub fn new(ask: A, from: u64, size: u64, chunk: u32, most: usize) -> Self {
        Self { ask, at: from, size, chunk, now: 1, most, coming: VecDeque::new(), have: Default::default() }
    }
}

impl<A, F> Read for Ahead<A>
where
    A: Fn(u64, u32) -> F + Send,
    F: Future<Output = Chunk> + Send + 'static,
{
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        if self.have.position() == self.have.get_ref().len() as u64 {
            while self.coming.len() < self.now && self.at < self.size {
                let n = (self.size - self.at).min(self.chunk.into()) as u32;
                self.coming.push_back((n, start((self.ask)(self.at, n))));
                self.at += u64::from(n);
            }
            let Some((n, rx)) = self.coming.pop_front() else { return Ok(0) };
            let b = rx.recv().unwrap_or_else(|_| Err("작업이 멈춤".into())).map_err(Error::other)?;
            if b.len() != n as usize {
                return Err(Error::other("파일이 짧아짐"));
            }
            self.now = (self.now * 2).min(self.most);
            self.have = std::io::Cursor::new(b);
        }
        self.have.read(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;

    #[test]
    fn keeps_the_order_while_asking_ahead() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let ask = |at: u64, n: u32| {
            ASKED.fetch_add(1, SeqCst);
            async move {
                tokio::time::sleep(Duration::from_millis(5 - at / 100 % 5)).await; // 뒤의 것이 먼저 온다
                Ok((at..at + u64::from(n)).map(|i| i as u8).collect())
            }
        };
        let mut r = Ahead::new(ask, 30, 2050, 100, 8);
        r.read_exact(&mut [0; 10]).unwrap();
        assert_eq!(ASKED.load(SeqCst), 1, "조금 읽는데 많이 물음");
        let mut b = vec![];
        r.read_to_end(&mut b).unwrap();
        assert!(b.iter().copied().eq((40..2050u64).map(|i| i as u8)));
        assert!(Ahead::new(ask, 9, 9, 100, 8).read(&mut [0; 1]).unwrap() == 0);
        assert!(Ahead::new(|_, _| async { Ok(vec![1]) }, 0, 9, 100, 8).read(&mut [0; 9]).is_err());
    }
}
