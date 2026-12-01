use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use futures_util::{StreamExt, stream};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, ETAG, HeaderValue, IF_RANGE, RANGE};
use tokio::task::JoinHandle;

use super::{
    CHUNK_BYTES, CachedMedia, MediaError, RECONNECT_DELAY, REQUEST_TIMEOUT, RangeChunk,
    RangeReader, StatusCode, Storage, content_range, request_error,
};

// The foreground streams the opening segment while three requests fill later segments.
// A fixed segment size limits excess traffic if an urgent seek overtakes the download.
const SEGMENT_BYTES: u64 = 512 * 1024;
const PARALLEL_REQUESTS: usize = 3;
const MAX_TRACK_BYTES: u64 = 128 * 1024 * 1024;

pub(super) fn segment_end(start: u64) -> u64 {
    start | (SEGMENT_BYTES - 1)
}

pub(super) struct BufferTask(JoinHandle<()>);

impl BufferTask {
    pub(super) fn is_running(&self) -> bool {
        !self.0.is_finished()
    }

    pub(super) fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for BufferTask {
    fn drop(&mut self) {
        self.abort();
    }
}

pub(super) struct TrackBuffer {
    // Slot zero is the pinned probe. Publish other slots only after a complete write.
    file: File,
    present: Arc<[AtomicBool]>,
    byte_len: u64,
    task: Weak<BufferTask>,
}

impl TrackBuffer {
    pub(super) fn new(file: File, byte_len: u64) -> Option<Self> {
        let chunk_count = usize::try_from(byte_len.div_ceil(CHUNK_BYTES)).ok()?;
        Some(Self {
            file,
            present: (0..chunk_count).map(|_| AtomicBool::new(false)).collect(),
            byte_len,
            task: Weak::new(),
        })
    }

    pub(super) fn read_chunk(&mut self, position: u64) -> Option<RangeChunk> {
        let index = chunk_index(position)?;
        let present = self.present.get(index)?;
        if !present.load(Ordering::Relaxed) {
            return None;
        }
        let start = position / CHUNK_BYTES * CHUNK_BYTES;
        let len = usize::try_from((self.byte_len - start).min(CHUNK_BYTES)).ok()?;
        let mut bytes = vec![0; len];
        if self
            .file
            .seek(SeekFrom::Start(start))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .is_err()
        {
            // The file is a cache. A foreground miss can still recover from the CDN.
            present.store(false, Ordering::Relaxed);
            return None;
        }
        Some(RangeChunk { start, bytes: Arc::new(bytes) })
    }

    /// Keep only complete aligned chunks, including a possibly short final chunk. A short
    /// foreground response is still served from the recent cache.
    pub(super) fn store(&mut self, start: u64, bytes: &[u8]) -> io::Result<()> {
        let end = start.saturating_add(bytes.len() as u64);
        if start < CHUNK_BYTES
            || !start.is_multiple_of(CHUNK_BYTES)
            || end > self.byte_len
            || (!end.is_multiple_of(CHUNK_BYTES) && end != self.byte_len)
            || bytes.is_empty()
        {
            return Ok(());
        }
        let first = usize::try_from(start / CHUNK_BYTES).map_err(io::Error::other)?;
        let slots = &self.present[first..first + bytes.len().div_ceil(super::CHUNK_SIZE)];
        // Preserve published bytes when a seek races the download, even if a write fails
        // halfway through. An ordinary background segment is one contiguous write.
        let mut offset = 0;
        while let Some(gap) =
            slots[offset..].iter().position(|ready| !ready.load(Ordering::Relaxed))
        {
            let lo = offset + gap;
            let hi = slots[lo..]
                .iter()
                .position(|ready| ready.load(Ordering::Relaxed))
                .map_or(slots.len(), |n| lo + n);
            let from = lo * super::CHUNK_SIZE;
            let to = (hi * super::CHUNK_SIZE).min(bytes.len());
            self.file.seek(SeekFrom::Start(start + from as u64))?;
            self.file.write_all(&bytes[from..to])?;
            for ready in &slots[lo..hi] {
                ready.store(true, Ordering::Relaxed);
            }
            offset = hi;
        }
        Ok(())
    }
}

fn chunk_index(start: u64) -> Option<usize> {
    usize::try_from(start / CHUNK_BYTES).ok()
}

pub(super) fn start(reader: &RangeReader, client: reqwest::Client) -> Option<Arc<BufferTask>> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    let mut media = reader.lock_media();
    let byte_len = media.byte_len?;
    let Storage::Range { head, .. } = &media.storage else { return None };
    if !(SEGMENT_BYTES + 1..=MAX_TRACK_BYTES).contains(&byte_len)
        || head.len() as u64 != CHUNK_BYTES
    {
        return None;
    }
    if media.track_buffer.is_none() {
        media.track_buffer = TrackBuffer::new(tempfile::tempfile().ok()?, byte_len);
    }
    let buffer = media.track_buffer.as_mut()?;
    if let Some(task) = buffer.task.upgrade().filter(|task| task.is_running()) {
        return Some(task);
    }
    if buffer.present[1..].iter().all(|ready| ready.load(Ordering::Relaxed)) {
        return None;
    }

    let download = Download {
        client,
        url: reader.url.clone(),
        validator: reader.validator.clone(),
        byte_len,
        present: Arc::downgrade(&buffer.present),
        media: Arc::downgrade(&reader.media),
    };
    let task = Arc::new(BufferTask(runtime.spawn(download.run())));
    buffer.task = Arc::downgrade(&task);
    Some(task)
}

struct Download {
    client: reqwest::Client,
    url: reqwest::Url,
    validator: Option<HeaderValue>,
    byte_len: u64,
    // Checking for missing ranges on the async runtime must never wait for file I/O.
    // Actual reads and writes share the media lock, so the flags need no ordering fence.
    present: Weak<[AtomicBool]>,
    media: Weak<Mutex<CachedMedia>>,
}

impl Download {
    async fn run(self) {
        let segment_starts = (1..self.byte_len.div_ceil(SEGMENT_BYTES)).map(|index| {
            let start = index * SEGMENT_BYTES;
            start..(start + SEGMENT_BYTES).min(self.byte_len)
        });
        let mut requests = stream::iter(segment_starts)
            .map(|segment| self.fetch_and_cache(segment))
            .buffer_unordered(PARALLEL_REQUESTS);
        while let Some(result) = requests.next().await {
            if result.is_err() {
                return;
            }
        }
        // A seek or pause can leave gaps in the opening segment. Fill them after the other work
        // so the foreground gets the first chance to read it on the way to audible playback.
        let _ = self.fetch_and_cache(CHUNK_BYTES..SEGMENT_BYTES).await;
    }

    async fn fetch_and_cache(&self, segment: Range<u64>) -> Result<(), MediaError> {
        let Some(start) = self.first_missing(&segment) else { return Ok(()) };
        let end = segment.end - 1;
        let (start, bytes) = match self.fetch(start, end).await {
            Err(
                MediaError::Transport
                | MediaError::Timeout
                | MediaError::HttpStatus(408 | 500..=599),
            ) => {
                tokio::time::sleep(RECONNECT_DELAY).await;
                let Some(start) = self.first_missing(&segment) else { return Ok(()) };
                (start, self.fetch(start, end).await?)
            }
            result => (start, result?),
        };
        let media = self.media.clone();
        tokio::task::spawn_blocking(move || {
            let Some(media) = media.upgrade() else { return Ok(()) };
            let mut media = media.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(buffer) = &mut media.track_buffer {
                buffer.store(start, &bytes).map_err(|_| MediaError::TemporaryFile)?;
            }
            Ok(())
        })
        .await
        .map_err(|_| MediaError::TemporaryFile)?
    }

    fn first_missing(&self, segment: &Range<u64>) -> Option<u64> {
        let present = self.present.upgrade()?;
        (chunk_index(segment.start)?..=chunk_index(segment.end - 1)?)
            .find(|&index| !present[index].load(Ordering::Relaxed))
            .and_then(|index| u64::try_from(index).ok())
            .map(|index| index * CHUNK_BYTES)
    }

    async fn fetch(&self, start: u64, end: u64) -> Result<Vec<u8>, MediaError> {
        let mut request = self
            .client
            .get(self.url.clone())
            .timeout(REQUEST_TIMEOUT)
            .header(ACCEPT_ENCODING, "identity")
            .header(RANGE, format!("bytes={start}-{end}"));
        if let Some(validator) = &self.validator {
            request = request.header(IF_RANGE, validator);
        }
        let response = request.send().await.map_err(|error| request_error(&error))?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(MediaError::HttpStatus(response.status().as_u16()));
        }
        let expected_len = end - start + 1;
        if content_range(response.headers().get(CONTENT_RANGE))?
            != (start, end, Some(self.byte_len))
            || response.content_length().is_some_and(|len| len != expected_len)
            || self.validator.as_ref().is_some_and(|expected| {
                response.headers().get(ETAG).is_some_and(|actual| actual != expected)
            })
        {
            return Err(MediaError::InvalidRange);
        }
        let bytes = super::super::read_capped(response, "Media segment", expected_len)
            .await
            .map_err(|_| MediaError::Transport)?;
        if bytes.len() as u64 != expected_len {
            return Err(MediaError::Transport);
        }
        Ok(bytes)
    }
}
