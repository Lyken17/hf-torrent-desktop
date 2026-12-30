//! A BEP 19 adapter for rqbit's piece scheduler. Each loopback connection is one
//! HTTP worker. rqbit selects and verifies pieces for both sources and is the only
//! writer. No second downloader races the torrent client for the same files.
use std::{
    collections::HashMap,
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
    sync::OnceCell,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    hub::{Hub, ModelScope, Site, Snapshot},
    metainfo::{PIECE, Torrent},
    storage::Files,
};

#[derive(Default)]
pub struct Counters {
    pub delivered: AtomicU64,
    pub hugging_face: AtomicU64,
    pub hf_mirror: AtomicU64,
    pub modelscope: AtomicU64,
    pub live: AtomicU32,
    pub error: Mutex<Option<String>>,
}

pub const MAX_WORKERS: usize = 3;
type SharedPiece = Arc<OnceCell<Vec<u8>>>;

// rqbit can reassign a slow piece to another worker. Keep one in-flight
// request and one verified buffer for that piece across both connections.
#[derive(Default)]
struct State {
    pieces: Vec<(usize, SharedPiece)>,
    next: usize,
    failed: HashMap<Site, Instant>,
}

impl State {
    fn slot(&mut self, index: usize) -> SharedPiece {
        if let Some((_, slot)) = self.pieces.iter().find(|(i, _)| *i == index) {
            return slot.clone();
        }
        // Every worker releases its previous slot before asking for a new one.
        if self.pieces.len() >= MAX_WORKERS
            && let Some(i) = self
                .pieces
                .iter()
                .position(|(_, slot)| Arc::strong_count(slot) == 1)
        {
            self.pieces.remove(i);
        }
        let slot = SharedPiece::default();
        self.pieces.push((index, slot.clone()));
        slot
    }

    fn order(&mut self, mirror: bool, scope: bool) -> Vec<Site> {
        let mut sites = vec![Site::HuggingFace];
        if mirror {
            sites.push(Site::HfMirror);
        }
        if scope {
            sites.push(Site::ModelScope);
        }
        let now = Instant::now();
        self.failed.retain(|_, until| *until > now);
        sites.sort_by_key(|site| self.failed.get(site).copied());
        // Rotate healthy sites. Keep cooling sites as last resorts.
        let count = sites
            .iter()
            .take_while(|s| !self.failed.contains_key(s))
            .count();
        if count > 0 {
            sites[..count].rotate_left(self.next % count);
            self.next = (self.next + 1) % count;
        }
        sites
    }
}

pub struct WebSeed {
    hub: Hub,
    scope: OnceCell<ModelScope>,
    snapshot: Snapshot,
    files: Files,
    torrent: Torrent,
    client_id: [u8; 20],
    counters: Arc<Counters>,
    state: Mutex<State>,
}

impl WebSeed {
    pub fn new(
        hub: &Hub,
        snapshot: &Snapshot,
        files: &Files,
        torrent: &Torrent,
        client_id: [u8; 20],
        counters: Arc<Counters>,
    ) -> Self {
        Self {
            hub: hub.clone(),
            scope: OnceCell::new(),
            snapshot: snapshot.clone(),
            files: files.clone(),
            torrent: torrent.clone(),
            client_id,
            counters,
            state: Mutex::default(),
        }
    }

    pub fn origins(&self) -> usize {
        1 + usize::from(self.hub.has_mirror())
            + usize::from(self.hub.has_modelscope(&self.snapshot.repo))
    }

    // A boundary piece may need ranges from more than one weight. Local
    // blobs can be read even when they are absent on ModelScope.
    fn scope_covers(&self, index: usize, scope: &ModelScope) -> bool {
        if scope.is_empty() {
            return false;
        }
        let start = (index * PIECE) as u64;
        let end = start + PIECE as u64;
        let mut base = 0;
        for (file, entry) in self.snapshot.files.iter().zip(&self.files.entries) {
            if base >= end {
                break;
            }
            base += file.size;
            if base > start && !entry.read_only && !scope.contains_key(&file.path) {
                return false;
            }
        }
        true
    }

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
    async fn piece(&self, index: usize, site: Site, scope: &ModelScope) -> Result<Vec<u8>> {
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
                    let counter = match site {
                        Site::HuggingFace => &self.counters.hugging_face,
                        Site::HfMirror => &self.counters.hf_mirror,
                        Site::ModelScope => &self.counters.modelscope,
                    };
                    let url = self.hub.webseed_url(site, &self.snapshot, file, scope)?;
                    let bytes = self
                        .hub
                        .range(&url, file.size, offset..=offset + len - 1, |received| {
                            counter.fetch_add(received, Ordering::Relaxed);
                        })
                        .await?;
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

    async fn fetch(&self, index: usize, scope: &ModelScope) -> Result<Vec<u8>> {
        let sites = self
            .state
            .lock()
            .unwrap()
            .order(self.hub.has_mirror(), self.scope_covers(index, scope));
        for attempt in 0..3 {
            let site = sites[attempt % sites.len()];
            match self.piece(index, site, scope).await {
                Ok(data) => {
                    *self.counters.error.lock().unwrap() = None;
                    return Ok(data);
                }
                Err(error) => {
                    let error = error.context(format!("WebSeed {}", site.base()));
                    self.state
                        .lock()
                        .unwrap()
                        .failed
                        .insert(site, Instant::now() + Duration::from_secs(30));
                    if attempt + 1 < sites.len() {
                        continue;
                    }
                    *self.counters.error.lock().unwrap() = Some(format!("{error:#}"));
                    if attempt == 2 {
                        return Err(error);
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
        // Let peers connect immediately while all workers share one metadata lookup.
        let (_, scope) = tokio::join!(
            sleep(delay),
            self.scope
                .get_or_init(|| self.hub.modelscope(&self.snapshot))
        );
        socket.write_all(&[0, 0, 0, 1, 1]).await?; // unchoke

        let mut cached: Option<(usize, SharedPiece)> = None;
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
            cached.take_if(|(previous, _)| *previous != index);
            let (_, slot) =
                cached.get_or_insert_with(|| (index, self.state.lock().unwrap().slot(index)));
            let piece = slot.get_or_try_init(|| self.fetch(index, scope)).await?;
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
