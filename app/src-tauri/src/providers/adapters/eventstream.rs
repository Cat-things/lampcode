//! AWS event stream binary framing, used by ConverseStream responses.
//!
//! Spec: https://smithy.io/2.0/aws/amazon-eventstream.html (checked 2026-11-20).
//! A message is a 12 byte prelude (total length, headers length, CRC-32 of
//! those 8 bytes), the headers, the payload and a CRC-32 of everything before
//! it. All integers are big-endian.

#[derive(Debug, Clone, PartialEq)]
pub enum HeaderValue {
    Bool(bool),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Bytes(Vec<u8>),
    Str(String),
    Timestamp(i64),
    Uuid([u8; 16]),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub headers: Vec<(String, HeaderValue)>,
    pub payload: Vec<u8>,
}

impl Message {
    pub fn header_str(&self, name: &str) -> Option<&str> {
        self.headers.iter().find_map(|(k, v)| match v {
            HeaderValue::Str(s) if k == name => Some(s.as_str()),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("event stream prelude checksum mismatch")]
    PreludeCrc,
    #[error("event stream message checksum mismatch")]
    MessageCrc,
    #[error("malformed event stream message: {0}")]
    Malformed(&'static str),
    #[error("the stream ended in the middle of a message")]
    Truncated,
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 (IEEE 802.3, the zlib polynomial).
pub fn crc32(data: &[u8]) -> u32 {
    !data
        .iter()
        .fold(!0u32, |c, &b| CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

const PRELUDE: usize = 12;
const TRAILER: usize = 4;
/// Safety bound on one message (the spec caps payloads at 24 MiB and headers
/// at 128 KiB); stops a bad length from making us buffer without limit.
const MAX_MESSAGE: usize = 25 * 1024 * 1024 + 128 * 1024 + PRELUDE + TRAILER;

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Incremental decoder: feed network chunks of any size.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Message>, DecodeError> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            if self.buf.len() < PRELUDE {
                return Ok(out);
            }
            // Check the prelude as soon as it is complete: a corrupt length
            // must not make us wait for bytes that will never come.
            if crc32(&self.buf[..8]) != be32(&self.buf[8..12]) {
                return Err(DecodeError::PreludeCrc);
            }
            let total = be32(&self.buf[..4]) as usize;
            let headers_len = be32(&self.buf[4..8]) as usize;
            if !(PRELUDE + TRAILER..=MAX_MESSAGE).contains(&total) || headers_len > total - PRELUDE - TRAILER {
                return Err(DecodeError::Malformed("impossible message or header length"));
            }
            if self.buf.len() < total {
                return Ok(out);
            }
            let frame: Vec<u8> = self.buf.drain(..total).collect();
            if crc32(&frame[..total - TRAILER]) != be32(&frame[total - TRAILER..]) {
                return Err(DecodeError::MessageCrc);
            }
            let headers = parse_headers(&frame[PRELUDE..PRELUDE + headers_len])?;
            out.push(Message {
                headers,
                payload: frame[PRELUDE + headers_len..total - TRAILER].to_vec(),
            });
        }
    }

    /// The transport ended: leftover bytes mean a message was cut off.
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.buf.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Truncated)
        }
    }
}

fn parse_headers(mut b: &[u8]) -> Result<Vec<(String, HeaderValue)>, DecodeError> {
    const BAD: DecodeError = DecodeError::Malformed("bad header");
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], DecodeError> {
        if b.len() < n {
            return Err(BAD);
        }
        let (head, rest) = b.split_at(n);
        *b = rest;
        Ok(head)
    }
    let mut out = Vec::new();
    while !b.is_empty() {
        let name_len = take(&mut b, 1)?[0] as usize;
        let name = String::from_utf8(take(&mut b, name_len)?.to_vec()).map_err(|_| BAD)?;
        let kind = take(&mut b, 1)?[0];
        let value = match kind {
            0 => HeaderValue::Bool(true),
            1 => HeaderValue::Bool(false),
            2 => HeaderValue::Byte(take(&mut b, 1)?[0] as i8),
            3 => HeaderValue::Short(i16::from_be_bytes(take(&mut b, 2)?.try_into().map_err(|_| BAD)?)),
            4 => HeaderValue::Int(i32::from_be_bytes(take(&mut b, 4)?.try_into().map_err(|_| BAD)?)),
            5 => HeaderValue::Long(i64::from_be_bytes(take(&mut b, 8)?.try_into().map_err(|_| BAD)?)),
            6 | 7 => {
                let len = u16::from_be_bytes(take(&mut b, 2)?.try_into().map_err(|_| BAD)?) as usize;
                let data = take(&mut b, len)?;
                if kind == 6 {
                    HeaderValue::Bytes(data.to_vec())
                } else {
                    HeaderValue::Str(String::from_utf8(data.to_vec()).map_err(|_| BAD)?)
                }
            }
            8 => HeaderValue::Timestamp(i64::from_be_bytes(take(&mut b, 8)?.try_into().map_err(|_| BAD)?)),
            9 => HeaderValue::Uuid(take(&mut b, 16)?.try_into().map_err(|_| BAD)?),
            _ => return Err(DecodeError::Malformed("unknown header type")),
        };
        out.push((name, value));
    }
    Ok(out)
}

/// Encode one message. Used by tests and the mock server.
#[doc(hidden)]
pub fn encode_message(headers: &[(&str, HeaderValue)], payload: &[u8]) -> Vec<u8> {
    let mut h = Vec::new();
    for (name, value) in headers {
        h.push(name.len() as u8);
        h.extend(name.as_bytes());
        match value {
            HeaderValue::Bool(true) => h.push(0),
            HeaderValue::Bool(false) => h.push(1),
            HeaderValue::Byte(v) => h.extend([2, *v as u8]),
            HeaderValue::Short(v) => {
                h.push(3);
                h.extend(v.to_be_bytes());
            }
            HeaderValue::Int(v) => {
                h.push(4);
                h.extend(v.to_be_bytes());
            }
            HeaderValue::Long(v) => {
                h.push(5);
                h.extend(v.to_be_bytes());
            }
            HeaderValue::Bytes(v) => {
                h.push(6);
                h.extend((v.len() as u16).to_be_bytes());
                h.extend(v);
            }
            HeaderValue::Str(v) => {
                h.push(7);
                h.extend((v.len() as u16).to_be_bytes());
                h.extend(v.as_bytes());
            }
            HeaderValue::Timestamp(v) => {
                h.push(8);
                h.extend(v.to_be_bytes());
            }
            HeaderValue::Uuid(v) => {
                h.push(9);
                h.extend(v);
            }
        }
    }
    let total = PRELUDE + h.len() + payload.len() + TRAILER;
    let mut m = Vec::with_capacity(total);
    m.extend((total as u32).to_be_bytes());
    m.extend((h.len() as u32).to_be_bytes());
    let prelude_crc = crc32(&m);
    m.extend(prelude_crc.to_be_bytes());
    m.extend(h);
    m.extend(payload);
    let crc = crc32(&m);
    m.extend(crc.to_be_bytes());
    m
}

/// Turn a byte stream into a stream of messages. A checksum failure or a
/// message cut off by the end of the transport is an `Err` item, after which
/// the stream ends.
pub fn messages<S, E>(bytes: S) -> impl futures_util::Stream<Item = Result<Message, String>> + Send
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
    E: std::fmt::Display,
{
    use futures_util::StreamExt;
    use std::collections::VecDeque;
    futures_util::stream::unfold(
        (
            Box::pin(bytes),
            Decoder::default(),
            VecDeque::<Result<Message, String>>::new(),
            false,
        ),
        |(mut bytes, mut dec, mut queue, mut ended)| async move {
            loop {
                if let Some(item) = queue.pop_front() {
                    return Some((item, (bytes, dec, queue, ended)));
                }
                if ended {
                    return None;
                }
                match bytes.next().await {
                    Some(Ok(chunk)) => match dec.push(&chunk) {
                        Ok(msgs) => queue.extend(msgs.into_iter().map(Ok)),
                        Err(e) => {
                            queue.push_back(Err(e.to_string()));
                            ended = true;
                        }
                    },
                    Some(Err(e)) => {
                        queue.push_back(Err(e.to_string()));
                        ended = true;
                    }
                    None => {
                        if let Err(e) = dec.finish() {
                            queue.push_back(Err(e.to_string()));
                        }
                        ended = true;
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, json: &str) -> Vec<u8> {
        encode_message(
            &[
                (":message-type", HeaderValue::Str("event".into())),
                (":event-type", HeaderValue::Str(kind.into())),
                (":content-type", HeaderValue::Str("application/json".into())),
            ],
            json.as_bytes(),
        )
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn decodes_one_message() {
        let mut d = Decoder::default();
        let msgs = d.push(&event("messageStart", r#"{"role":"assistant"}"#)).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].header_str(":event-type"), Some("messageStart"));
        assert_eq!(msgs[0].payload, br#"{"role":"assistant"}"#);
        d.finish().unwrap();
    }

    #[test]
    fn decodes_several_messages_in_one_chunk() {
        let mut bytes = event("a", "{}");
        bytes.extend(event("b", "{}"));
        bytes.extend(event("c", "{}"));
        let msgs = Decoder::default().push(&bytes).unwrap();
        let kinds: Vec<_> = msgs.iter().filter_map(|m| m.header_str(":event-type")).collect();
        assert_eq!(kinds, ["a", "b", "c"]);
    }

    #[test]
    fn split_frames_reassemble_at_every_byte_boundary() {
        let mut bytes = event("contentBlockDelta", r#"{"delta":{"text":"hello"}}"#);
        bytes.extend(event("messageStop", r#"{"stopReason":"end_turn"}"#));
        let mut d = Decoder::default();
        let mut got = Vec::new();
        for b in &bytes {
            got.extend(d.push(std::slice::from_ref(b)).unwrap());
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].header_str(":event-type"), Some("messageStop"));
        d.finish().unwrap();
    }

    #[test]
    fn every_header_type_round_trips() {
        let headers = [
            ("t", HeaderValue::Bool(true)),
            ("f", HeaderValue::Bool(false)),
            ("b", HeaderValue::Byte(-5)),
            ("s", HeaderValue::Short(-300)),
            ("i", HeaderValue::Int(70_000)),
            ("l", HeaderValue::Long(-5_000_000_000)),
            ("y", HeaderValue::Bytes(vec![1, 2, 3])),
            ("str", HeaderValue::Str("héllo".into())),
            ("ts", HeaderValue::Timestamp(1_700_000_000_000)),
            ("u", HeaderValue::Uuid([7; 16])),
        ];
        let msgs = Decoder::default().push(&encode_message(&headers, b"x")).unwrap();
        let got: Vec<_> = msgs[0].headers.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let want: Vec<_> = headers.iter().map(|(k, v)| (*k, v.clone())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn prelude_crc_mismatch_is_rejected_before_the_rest_arrives() {
        let mut bytes = event("a", "{}");
        bytes[9] ^= 0xFF; // corrupt the headers length
        let err = Decoder::default().push(&bytes[..12]).unwrap_err();
        assert_eq!(err, DecodeError::PreludeCrc);
    }

    #[test]
    fn message_crc_mismatch_is_rejected() {
        let mut bytes = event("a", r#"{"x":1}"#);
        let n = bytes.len();
        bytes[n - 6] ^= 0x01; // flip a payload bit
        assert_eq!(Decoder::default().push(&bytes).unwrap_err(), DecodeError::MessageCrc);
    }

    #[test]
    fn truncated_stream_is_reported_on_finish() {
        let bytes = event("a", "{}");
        let mut d = Decoder::default();
        assert!(d.push(&bytes[..bytes.len() - 3]).unwrap().is_empty());
        assert_eq!(d.finish().unwrap_err(), DecodeError::Truncated);
    }

    #[test]
    fn impossible_lengths_are_malformed() {
        // total length 8 is smaller than prelude + trailing CRC.
        let mut prelude = Vec::new();
        prelude.extend(8u32.to_be_bytes());
        prelude.extend(0u32.to_be_bytes());
        let crc = crc32(&prelude);
        prelude.extend(crc.to_be_bytes());
        assert!(matches!(
            Decoder::default().push(&prelude).unwrap_err(),
            DecodeError::Malformed(_)
        ));
    }
}
