//! A BEP 19 adapter for rqbit's piece scheduler. Each loopback connection is one
//! HTTP worker. rqbit selects and verifies pieces for both sources and is the only
//! writer. No second downloader races the torrent client for the same files.
use std::{
    io::SeekFrom,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use sha1::{Digest, Sha1};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    hub::{Hub, Snapshot},
    metainfo::{PIECE, Torrent},
    storage::Files,
};

#[derive(Default)]
pub struct Counters {
    pub delivered: AtomicU64,
    pub http: AtomicU64,
    pub live: AtomicU32,
    pub error: Mutex<Option<String>>,
}

pub struct WebSeed {
    pub hub: Hub,
    pub snapshot: Snapshot,
    pub files: Files,
    pub torrent: Torrent,
    pub client_id: [u8; 20],
    pub counters: Arc<Counters>,
}

impl WebSeed {
    pub async fn listen(
        self: &Arc<Self>,
        cancel: CancellationToken,
        delay: Duration,
    ) -> Result<SocketAddr> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    connection = listener.accept() => {
                        let Ok((socket, _)) = connection else {break};
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = this.serve(socket, delay) => {}
                        }
                    }
                }
            }
        });
        Ok(addr)
    }

    // A v1 piece may span files. Range coordinates always refer to one file.
    pub async fn piece(&self, index: usize) -> Result<Vec<u8>> {
        ensure!(
            index < self.torrent.info.pieces.len() / 20,
            "Invalid piece index"
        );
        let start = (index * PIECE) as u64;
        let end = (start + PIECE as u64).min(self.snapshot.total());
        let mut data = Vec::with_capacity((end - start) as usize);
        let mut base = 0;
        for (file, entry) in self.snapshot.files.iter().zip(&self.files.entries) {
            let limit = base + file.size;
            if start < limit && end > base {
                let offset = start.saturating_sub(base);
                let len = end.min(limit) - base - offset;
                if entry.read_only {
                    let mut local = tokio::fs::File::open(&entry.path).await?;
                    local.seek(SeekFrom::Start(offset)).await?;
                    let at = data.len();
                    data.resize(at + len as usize, 0);
                    local.read_exact(&mut data[at..]).await?;
                } else {
                    let bytes = self
                        .hub
                        .range(&self.snapshot, file, offset, offset + len - 1)
                        .await?;
                    self.counters.http.fetch_add(len, Ordering::Relaxed);
                    data.extend_from_slice(&bytes);
                }
            }
            base = limit;
            if base >= end {
                break;
            }
        }
        ensure!(
            Sha1::digest(&data)[..] == self.torrent.info.pieces[20 * index..20 * index + 20],
            "WebSeed piece {index} does not match the torrent"
        );
        Ok(data)
    }

    async fn fetch(&self, index: usize) -> Result<Vec<u8>> {
        for attempt in 0..3 {
            match self.piece(index).await {
                Ok(data) => {
                    *self.counters.error.lock().unwrap() = None;
                    return Ok(data);
                }
                Err(e) => {
                    *self.counters.error.lock().unwrap() = Some(format!("{e:#}"));
                    if attempt == 2 {
                        return Err(e);
                    }
                    sleep(Duration::from_secs(1 << attempt)).await;
                }
            }
        }
        unreachable!()
    }

    async fn serve(&self, mut socket: TcpStream, delay: Duration) -> Result<()> {
        socket.set_nodelay(true)?;
        let mut hello = [0; 68];
        timeout(Duration::from_secs(5), socket.read_exact(&mut hello)).await??;
        ensure!(
            &hello[..20] == b"\x13BitTorrent protocol"
                && hello[28..48] == self.torrent.hash()?
                && hello[48..] == self.client_id,
            "Expected a local connection for this transfer"
        );
        hello[20..28].fill(0);
        hello[48..].copy_from_slice(&librqbit::generate_azereus_style(*b"WS", (0, 1, 0, 0)).0);
        socket.write_all(&hello).await?;
        self.counters.live.fetch_add(1, Ordering::Relaxed);
        let result = self.send_blocks(&mut socket, delay).await;
        self.counters.live.fetch_sub(1, Ordering::Relaxed);
        result
    }

    async fn send_blocks(&self, socket: &mut TcpStream, delay: Duration) -> Result<()> {
        let count = self.torrent.info.pieces.len() / 20;
        let mut bits = vec![0xff; count.div_ceil(8)];
        if !count.is_multiple_of(8) {
            *bits.last_mut().unwrap() <<= 8 - count % 8;
        }
        socket.write_u32((1 + bits.len()) as u32).await?;
        socket.write_u8(5).await?; // bitfield
        socket.write_all(&bits).await?;
        sleep(delay).await; // give actual peers first choice
        socket.write_all(&[0, 0, 0, 1, 1]).await?; // unchoke

        let mut cached = None;
        let mut piece = Vec::new();
        let mut frame = vec![0; (bits.len() + 1).max(13)];
        loop {
            let n = socket.read_u32().await? as usize;
            if n == 0 {
                continue;
            }
            ensure!(n <= frame.len(), "Invalid request length");
            socket.read_exact(&mut frame[..n]).await?;
            if frame[0] != 6 {
                continue;
            }
            ensure!(n == 13, "Invalid piece request");
            let field = |i: usize| u32::from_be_bytes(frame[i..i + 4].try_into().unwrap()) as usize;
            let (index, offset, len) = (field(1), field(5), field(9));
            ensure!(len <= 16384 && index < count, "Piece request out of bounds");
            if cached != Some(index) {
                piece = self.fetch(index).await?;
                cached = Some(index);
            }
            let block = piece
                .get(offset..offset + len)
                .context("Block extends beyond the piece")?;
            socket.write_u32((9 + len) as u32).await?;
            socket.write_u8(7).await?;
            socket.write_all(&frame[1..9]).await?;
            socket.write_all(block).await?;
            self.counters
                .delivered
                .fetch_add(len as u64, Ordering::Relaxed);
        }
    }
}
