//! O(1) circular ring-buffer replay implementation for output streams.

use oxidite_proto::Offset;
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct ReplayBuffer {
    capacity: usize,
    buffer: VecDeque<u8>,
    start_offset: Offset,
    total_bytes: Offset,
}

impl ReplayBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            buffer: VecDeque::with_capacity(capacity.min(64 * 1024)),
            start_offset: 0,
            total_bytes: 0,
        }
    }

    pub fn append(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        self.total_bytes = self.total_bytes.saturating_add(data.len() as Offset);

        if self.capacity == 0 {
            self.start_offset = self.total_bytes;
            return;
        }

        // If a single write exceeds capacity, keep only its trailing `capacity` bytes without
        // ever allocating beyond `capacity`.
        if data.len() >= self.capacity {
            let tail = &data[data.len() - self.capacity..];
            self.buffer.clear();
            self.buffer.extend(tail);
            self.start_offset = self.total_bytes - self.capacity as Offset;
            return;
        }

        let needed = (self.buffer.len() + data.len()).saturating_sub(self.capacity);
        if needed > 0 {
            // O(1) ring-buffer head advance (no 8 MiB Vec memmove!)
            self.buffer.drain(..needed);
            self.start_offset = self.start_offset.saturating_add(needed as Offset);
        }
        self.buffer.extend(data);
    }

    pub fn head_offset(&self) -> Offset {
        self.total_bytes
    }

    pub fn tail_offset(&self) -> Offset {
        self.start_offset
    }

    pub fn get_from(&self, offset: Offset) -> Option<Vec<u8>> {
        if offset < self.start_offset || offset > self.total_bytes {
            return None;
        }
        let start = (offset - self.start_offset) as usize;
        let len = self.buffer.len().saturating_sub(start);
        let mut out = Vec::with_capacity(len);
        let (s1, s2) = self.buffer.as_slices();
        if start < s1.len() {
            out.extend_from_slice(&s1[start..]);
            out.extend_from_slice(s2);
        } else {
            let s2_start = start - s1.len();
            if s2_start <= s2.len() {
                out.extend_from_slice(&s2[s2_start..]);
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_replay_buffer_capacity_and_offsets() {
        let mut buf = ReplayBuffer::new(10);
        assert_eq!(buf.head_offset(), 0);
        assert_eq!(buf.tail_offset(), 0);

        buf.append(b"hello");
        assert_eq!(buf.head_offset(), 5);
        assert_eq!(buf.tail_offset(), 0);
        assert_eq!(buf.get_from(0).unwrap(), b"hello");
        assert_eq!(buf.get_from(2).unwrap(), b"llo");

        // Exceed capacity
        buf.append(b"world123");
        // total bytes = 13, capacity = 10 -> excess = 3 -> tail = 3, head = 13
        assert_eq!(buf.head_offset(), 13);
        assert_eq!(buf.tail_offset(), 3);

        // Before tail returns None
        assert!(buf.get_from(2).is_none());
        // At tail returns available slice
        assert_eq!(buf.get_from(3).unwrap(), b"loworld123");
        // At head returns empty
        assert_eq!(buf.get_from(13).unwrap(), b"");
        // Beyond head returns None
        assert!(buf.get_from(14).is_none());
    }

    #[test]
    fn test_replay_buffer_wraparound_and_oversized_chunk() {
        let mut buf = ReplayBuffer::new(8);
        for _ in 0..100 {
            buf.append(b"abcde");
        }
        assert_eq!(buf.head_offset(), 500);
        assert_eq!(buf.tail_offset(), 492);
        assert_eq!(buf.get_from(492).unwrap(), b"cdeabcde");
        assert_eq!(buf.get_from(496).unwrap(), b"bcde");

        // Single chunk larger than capacity keeps exact trailing bytes without over-allocating
        buf.append(b"0123456789ABCDEF");
        assert_eq!(buf.head_offset(), 516);
        assert_eq!(buf.tail_offset(), 508);
        assert_eq!(buf.get_from(508).unwrap(), b"89ABCDEF");
    }
}
