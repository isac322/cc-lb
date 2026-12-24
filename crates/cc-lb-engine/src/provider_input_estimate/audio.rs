//! Audio duration from bounded header reads. The payload is never decoded in full,
//! and a referenced file is never fetched.

/// The lowest bitrate in ordinary use is 6 kbit/s (Opus). An unreadable codec is
/// charged for the longest audio its payload could hold at that rate.
const MIN_CODEC_BYTES_PER_SECOND: u64 = 750;
const MAX_CHUNKS: usize = 64;
/// An Ogg page never exceeds 65,307 bytes, so the last page starts in this window.
const OGG_TAIL_BYTES: u64 = 65_307;

/// Random access into Base64 text, in either alphabet.
struct Payload<'a> {
    encoded: &'a [u8],
    len: u64,
}

impl<'a> Payload<'a> {
    fn new(text: &'a str) -> Self {
        let encoded = text.trim_end_matches('=').as_bytes();
        Self {
            encoded,
            len: encoded.len() as u64 * 3 / 4,
        }
    }

    fn byte(&self, index: u64) -> Option<u8> {
        if index >= self.len {
            return None;
        }
        let first = usize::try_from(index / 3 * 4 + index % 3).ok()?;
        let high = sextet(*self.encoded.get(first)?)?;
        let low = sextet(*self.encoded.get(first + 1)?)?;
        Some(match index % 3 {
            0 => high << 2 | low >> 4,
            1 => high << 4 | low >> 2,
            _ => high << 6 | low,
        })
    }

    fn read<const N: usize>(&self, offset: u64) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = self.byte(offset.checked_add(index as u64)?)?;
        }
        Some(bytes)
    }

    fn be16(&self, offset: u64) -> Option<u64> {
        self.read(offset).map(|b| u16::from_be_bytes(b).into())
    }

    fn be32(&self, offset: u64) -> Option<u64> {
        self.read(offset).map(|b| u32::from_be_bytes(b).into())
    }

    fn be64(&self, offset: u64) -> Option<u64> {
        self.read(offset).map(u64::from_be_bytes)
    }

    fn le16(&self, offset: u64) -> Option<u64> {
        self.read(offset).map(|b| u16::from_le_bytes(b).into())
    }

    fn le32(&self, offset: u64) -> Option<u64> {
        self.read(offset).map(|b| u32::from_le_bytes(b).into())
    }
}

fn sextet(byte: u8) -> Option<u8> {
    Some(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    })
}

/// `units / per_second` in milliseconds, rounded up.
fn millis(units: u64, per_second: u64) -> Option<u64> {
    let numerator = u128::from(units) * 1_000;
    (per_second > 0)
        .then(|| u64::try_from(numerator.div_ceil(per_second.into())).unwrap_or(u64::MAX))
}

/// Duration of inline audio, or an upper bound when its codec is not readable here.
pub(super) fn inline_millis(data: &str, mime: &str) -> u64 {
    let payload = Payload::new(data);
    // Raw samples can look like any other container, so only a WAV header overrides them.
    wav(&payload)
        .or_else(|| match raw_bytes_per_second(mime) {
            Some(rate) => millis(payload.len, rate),
            None => flac(&payload)
                .or_else(|| aiff(&payload))
                .or_else(|| ogg(&payload))
                .or_else(|| mp4(&payload))
                .or_else(|| mp3(&payload))
                .filter(|duration| *duration > 0),
        })
        .or_else(|| millis(payload.len, MIN_CODEC_BYTES_PER_SECOND))
        .unwrap_or(0)
}

/// `inline_millis` in microseconds, exact for raw samples. A stream arrives in
/// many short frames, and rounding each to milliseconds adds up.
pub(super) fn inline_micros(data: &str, mime: &str) -> u64 {
    let payload = Payload::new(data);
    match raw_bytes_per_second(mime) {
        Some(rate) if rate > 0 && wav(&payload).is_none() => {
            let micros = (u128::from(payload.len) * 1_000_000).div_ceil(rate.into());
            u64::try_from(micros).unwrap_or(u64::MAX)
        }
        _ => inline_millis(data, mime).saturating_mul(1_000),
    }
}

/// Duration of model output audio from its Base64 length alone. The model sends
/// raw samples, so the MIME type gives the rate.
pub(crate) fn inline_audio_millis(base64_len: usize, mime: Option<&str>) -> u64 {
    let rate = raw_bytes_per_second(mime.unwrap_or("audio/pcm;rate=24000"))
        .unwrap_or(MIN_CODEC_BYTES_PER_SECOND);
    millis(base64_len as u64 * 3 / 4, rate).unwrap_or(0)
}

/// Raw formats describe themselves only in the MIME type, such as `audio/pcm;rate=24000`.
fn raw_bytes_per_second(mime: &str) -> Option<u64> {
    let mut fields = mime.split(';').map(str::trim);
    let subtype = fields.next()?.split_once('/')?.1.to_ascii_lowercase();
    let (sample_bytes, default_rate) = match subtype.as_str() {
        "pcm" | "x-pcm" | "l16" | "x-l16" => (2, 16_000),
        "alaw" | "x-alaw" | "pcma" | "mulaw" | "x-mulaw" | "pcmu" | "basic" => (1, 8_000),
        _ => return None,
    };
    let (mut rate, mut channels) = (default_rate, 1);
    for field in fields {
        let Some((name, value)) = field.split_once('=') else {
            continue;
        };
        let Some(value) = value.trim().parse::<u32>().ok().filter(|value| *value > 0) else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("rate") {
            rate = u64::from(value);
        } else if name.trim().eq_ignore_ascii_case("channels") {
            channels = u64::from(value);
        }
    }
    Some(rate.saturating_mul(channels).saturating_mul(sample_bytes))
}

fn wav(payload: &Payload<'_>) -> Option<u64> {
    if &payload.read::<4>(0)? != b"RIFF" || &payload.read::<4>(8)? != b"WAVE" {
        return None;
    }
    let mut offset = 12;
    let mut bytes_per_second = None;
    for _ in 0..MAX_CHUNKS {
        let id = payload.read::<4>(offset)?;
        let size = payload.le32(offset + 4)?;
        let body = offset + 8;
        match &id {
            b"fmt " => {
                bytes_per_second = Some(match payload.le16(body)? {
                    // PCM, float, A-law, mu-law and extensible sizes follow from the layout.
                    1 | 3 | 6 | 7 | 0xfffe => {
                        payload.le16(body + 2)?
                            * payload.le32(body + 4)?
                            * payload.le16(body + 14)?
                            / 8
                    }
                    _ => payload.le32(body + 8)?,
                });
            }
            b"data" => {
                // Streaming writers leave the size at zero or at its maximum.
                let available = payload.len.saturating_sub(body);
                let bytes = if size == 0 {
                    available
                } else {
                    size.min(available)
                };
                return millis(bytes, bytes_per_second?);
            }
            _ => {}
        }
        offset = body + size + size % 2;
    }
    None
}

fn flac(payload: &Payload<'_>) -> Option<u64> {
    if &payload.read::<4>(0)? != b"fLaC" {
        return None;
    }
    // STREAMINFO is always first: 20-bit rate, 3-bit channels, 5-bit depth, 36-bit samples.
    let packed = payload.be64(18)?;
    millis(packed & 0xf_ffff_ffff, packed >> 44)
}

fn aiff(payload: &Payload<'_>) -> Option<u64> {
    if &payload.read::<4>(0)? != b"FORM" || !matches!(&payload.read::<4>(8)?, b"AIFF" | b"AIFC") {
        return None;
    }
    let mut offset = 12;
    for _ in 0..MAX_CHUNKS {
        let size = payload.be32(offset + 4)?;
        if &payload.read::<4>(offset)? == b"COMM" {
            // The rate is an 80-bit extended float.
            let exponent = payload.be16(offset + 16)?.checked_sub(16_383)?;
            let rate = payload.be64(offset + 18)? >> 63_u64.checked_sub(exponent)?;
            return millis(payload.be32(offset + 10)?, rate);
        }
        offset += 8 + size + size % 2;
    }
    None
}

fn ogg(payload: &Payload<'_>) -> Option<u64> {
    if &payload.read::<4>(0)? != b"OggS" {
        return None;
    }
    let packet = 27 + u64::from(payload.byte(26)?);
    let rate = if &payload.read::<8>(packet)? == b"OpusHead" {
        48_000
    } else if &payload.read::<7>(packet)? == b"\x01vorbis" {
        payload.le32(packet + 12)?
    } else {
        return None;
    };
    // The last page's granule position counts every sample in the stream.
    let first = payload.len.saturating_sub(OGG_TAIL_BYTES);
    let last = (first..payload.len.saturating_sub(27))
        .rev()
        .find(|&at| payload.byte(at) == Some(b'O') && payload.read(at) == Some(*b"OggS"))?;
    let samples = u64::from_le_bytes(payload.read(last + 6)?);
    (samples != u64::MAX)
        .then(|| millis(samples, rate))
        .flatten()
}

fn mp4(payload: &Payload<'_>) -> Option<u64> {
    if &payload.read::<4>(4)? != b"ftyp" {
        return None;
    }
    let moov = mp4_box(payload, 0, b"moov")?;
    let header = mp4_box(payload, moov, b"mvhd")?;
    let (scale, duration) = if payload.byte(header)? == 1 {
        (payload.be32(header + 20)?, payload.be64(header + 24)?)
    } else {
        let duration = payload.be32(header + 16)?;
        let unknown = duration == u64::from(u32::MAX);
        (
            payload.be32(header + 12)?,
            if unknown { u64::MAX } else { duration },
        )
    };
    (duration != u64::MAX)
        .then(|| millis(duration, scale))
        .flatten()
}

/// Offset of the body of the first `kind` box at or after `offset`, among siblings.
fn mp4_box(payload: &Payload<'_>, mut offset: u64, kind: &[u8; 4]) -> Option<u64> {
    for _ in 0..MAX_CHUNKS {
        let (header, size) = match payload.be32(offset)? {
            1 => (16, payload.be64(offset + 8)?),
            size => (8, size),
        };
        if &payload.read::<4>(offset + 4)? == kind {
            return Some(offset + header);
        }
        if size < header {
            return None;
        }
        offset = offset.checked_add(size)?;
    }
    None
}

struct Mp3Frame {
    kbps: u64,
    rate: u64,
    samples: u64,
    side_info: u64,
    bytes: u64,
}

fn mp3_frame(payload: &Payload<'_>, offset: u64) -> Option<Mp3Frame> {
    const V1_KBPS: [u64; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const V2_KBPS: [u64; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let [sync, version, rates, mode] = payload.read(offset)?;
    // Eleven sync bits, then Layer III.
    if sync != 0xff || version & 0xe0 != 0xe0 || version & 0x06 != 0x02 {
        return None;
    }
    let (table, halvings, samples) = match version >> 3 & 3 {
        3 => (&V1_KBPS, 0, 1_152),
        2 => (&V2_KBPS, 1, 576),
        0 => (&V2_KBPS, 2, 576),
        _ => return None,
    };
    let kbps = *table
        .get(usize::from(rates >> 4))
        .filter(|kbps| **kbps > 0)?;
    let rate = [44_100_u64, 48_000, 32_000].get(usize::from(rates >> 2 & 3))? >> halvings;
    let side_info = match (halvings, mode >> 6 == 3) {
        (0, false) => 32,
        (0, true) | (_, false) => 17,
        (_, true) => 9,
    };
    Some(Mp3Frame {
        kbps,
        rate,
        samples,
        side_info,
        bytes: samples * 125 * kbps / rate + u64::from(rates >> 1 & 1),
    })
}

fn mp3(payload: &Payload<'_>) -> Option<u64> {
    let mut offset = 0;
    if &payload.read::<3>(0)? == b"ID3" {
        let size = payload
            .read::<4>(6)?
            .iter()
            .fold(0, |size, byte| size << 7 | u64::from(byte & 0x7f));
        let footer = if payload.byte(5)? & 0x10 != 0 { 10 } else { 0 };
        offset = 10 + size + footer;
    }
    let first = mp3_frame(payload, offset)?;
    let xing = offset + 4 + first.side_info;
    if matches!(payload.read(xing), Some(tag) if &tag == b"Xing" || &tag == b"Info")
        && payload.be32(xing + 4)? & 1 != 0
    {
        return millis(
            payload.be32(xing + 8)?.checked_mul(first.samples)?,
            first.rate,
        );
    }
    if payload.read(offset + 36) == Some(*b"VBRI") {
        return millis(
            payload.be32(offset + 50)?.checked_mul(first.samples)?,
            first.rate,
        );
    }
    // Without a frame count, trust a constant bitrate only if the next frames repeat it.
    let mut next = offset + first.bytes;
    for _ in 0..8 {
        if next + 4 > payload.len {
            break;
        }
        let frame = mp3_frame(payload, next)?;
        if frame.kbps != first.kbps {
            return None;
        }
        next += frame.bytes;
    }
    millis(payload.len - offset, first.kbps * 125)
}

/// A protobuf JSON duration, such as `"12.5s"`.
/// Reads a protobuf duration such as `"5.280s"`.
pub(crate) fn offset_millis(value: &serde_json::Value) -> Option<u64> {
    let seconds: f64 = value.as_str()?.strip_suffix('s')?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 1_000.0).round() as u64)
}

/// Apply a part's clip. `None` is an unknown duration. The provider rejects an empty
/// or malformed clip, so such a clip never lowers the estimate.
pub(super) fn clipped_millis(total: Option<u64>, clip: &serde_json::Value) -> Option<u64> {
    let offset = |camel: &str, snake: &str| {
        clip.get(camel)
            .or_else(|| clip.get(snake))
            .map_or(Some(None), |value| offset_millis(value).map(Some))
    };
    let (Some(start), Some(end)) = (
        offset("startOffset", "start_offset"),
        offset("endOffset", "end_offset"),
    ) else {
        return total;
    };
    let end = match (end, total) {
        (Some(end), Some(total)) => end.min(total),
        (Some(end), None) => end,
        (None, total) => total?,
    };
    match end.checked_sub(start.unwrap_or(0)) {
        None | Some(0) => total,
        clipped => clipped,
    }
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose};
    use serde_json::json;

    use super::*;

    fn inline(bytes: &[u8], mime: &str) -> u64 {
        let standard = inline_millis(&general_purpose::STANDARD.encode(bytes), mime);
        let url_safe = inline_millis(&general_purpose::URL_SAFE_NO_PAD.encode(bytes), mime);
        assert_eq!(standard, url_safe);
        standard
    }

    fn wav_file(declared: u32, data: usize) -> Vec<u8> {
        let mut file = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0\x01\0\x02\0".to_vec();
        file.extend(24_000_u32.to_le_bytes());
        file.extend(96_000_u32.to_le_bytes());
        file.extend([4, 0, 16, 0]);
        file.extend(b"data");
        file.extend(declared.to_le_bytes());
        file.resize(file.len() + data, 0);
        file
    }

    #[test]
    fn raw_samples_follow_mime_parameters() {
        let second = vec![0_u8; 32_000];
        assert_eq!(inline(&second, "audio/pcm"), 1_000);
        assert_eq!(inline(&second, "audio/L16; Rate=8000; channels=2"), 1_000);
        assert_eq!(inline(&second, "audio/pcm;rate=0"), 1_000);
        assert_eq!(inline(&second, "audio/mulaw"), 4_000);
        // Samples of -1 carry an MP3 sync pattern but stay raw.
        assert_eq!(inline(&[0xff; 32_000], "audio/pcm;rate=16000"), 1_000);
    }

    #[test]
    fn wav_uses_its_layout_and_only_present_samples() {
        assert_eq!(inline(&wav_file(96_000, 96_000), "audio/wav"), 1_000);
        for streaming in [0, u32::MAX] {
            assert_eq!(inline(&wav_file(streaming, 48_000), "audio/pcm"), 500);
        }
    }

    #[test]
    fn container_headers_give_the_duration() {
        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        flac.extend([0; 10]);
        flac.extend((48_000_u64 << 44 | 1 << 41 | 15 << 36 | 96_000).to_be_bytes());
        flac.resize(5_000, 0);
        assert_eq!(inline(&flac, "audio/flac"), 2_000);

        let mut aiff = b"FORM\0\0\0\0AIFFCOMM\0\0\0\x12\0\x01".to_vec();
        aiff.extend(66_150_u32.to_be_bytes());
        // 22,050 Hz as an 80-bit extended float.
        aiff.extend([0, 16, 0x40, 0x0d, 0xac, 0x44, 0, 0, 0, 0, 0, 0]);
        assert_eq!(inline(&aiff, "audio/aiff"), 3_000);

        let page = |granule: u64, body: &[u8]| {
            let mut page = b"OggS\0\0".to_vec();
            page.extend(granule.to_le_bytes());
            page.extend([0; 12]);
            page.extend([1, body.len() as u8]);
            page.extend(body);
            page
        };
        let mut ogg = page(0, b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0");
        ogg.extend(page(48_000, &[7; 200]));
        ogg.extend(page(192_000, &[7; 90]));
        assert_eq!(inline(&ogg, "audio/ogg"), 4_000);

        let mut mp4 = b"\0\0\0\x0cftypM4A \0\0\x10\0mdat".to_vec();
        mp4.resize(12 + 4_096, 0);
        mp4.extend(b"\0\0\0\x24moov\0\0\0\x1cmvhd");
        mp4.extend([0; 12]);
        mp4.extend(1_000_u32.to_be_bytes());
        mp4.extend(5_500_u32.to_be_bytes());
        assert_eq!(inline(&mp4, "audio/mp4"), 5_500);
    }

    #[test]
    fn mp3_uses_frame_counts_or_a_repeated_bitrate() {
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, mono: 417-byte frames.
        let mut frame = vec![0xff, 0xfb, 0x90, 0xc0];
        frame.resize(417, 0);
        let constant = frame.repeat(100);
        assert_eq!(inline(&constant, "audio/mpeg"), 2_607);

        // An ID3 tag is skipped without counting as audio.
        let mut tagged = b"ID3\x04\0\0\0\0\x07\x68".to_vec();
        tagged.resize(10 + 1_000, 0);
        tagged.extend(&constant);
        assert_eq!(inline(&tagged, "audio/mp3"), 2_607);

        let mut counted = constant.clone();
        counted[21..33].copy_from_slice(b"Xing\0\0\0\x01\0\0\x03\xe8");
        assert_eq!(inline(&counted, "audio/mp3"), 26_123);

        // A changing bitrate without a frame count is bounded by the payload size.
        let mut variable = constant;
        variable[417 + 2] = 0x50;
        assert_eq!(inline(&variable, "audio/mp3"), 55_600);
    }

    #[test]
    fn unreadable_audio_is_bounded_by_its_size() {
        assert_eq!(inline(&[1; 75_000], "audio/webm"), 100_000);
        assert_eq!(inline(b"RIFF\0\0\0\0WAVE", "audio/wav"), 16);
        assert_eq!(inline_millis("", "audio/wav"), 0);
        assert_eq!(inline_millis("!!!!", "audio/mp3"), 4);
    }

    #[test]
    fn clips_bound_known_and_unknown_durations() {
        let clip = json!({"startOffset":"60s","endOffset":"180.5s"});
        assert_eq!(clipped_millis(None, &clip), Some(120_500));
        assert_eq!(clipped_millis(Some(100_000), &clip), Some(40_000));
        let snake = json!({"start_offset":"1.5s"});
        assert_eq!(clipped_millis(Some(4_000), &snake), Some(2_500));
        assert_eq!(clipped_millis(None, &snake), None);
        for rejected in [
            json!({"startOffset":"60s"}),
            json!({"startOffset":"9s","endOffset":"3s"}),
            json!({"endOffset":"0s"}),
            json!({"endOffset":"-1s"}),
            json!({"endOffset":1}),
        ] {
            assert_eq!(clipped_millis(Some(50_000), &rejected), Some(50_000));
        }
    }

    #[test]
    fn output_audio_is_measured_from_its_base64_length() {
        // One second of 24 kHz PCM16, which is the documented output format.
        assert_eq!(inline_audio_millis(64_000, None), 1_000);
        assert_eq!(
            inline_audio_millis(64_000, Some("audio/pcm;rate=24000")),
            1_000
        );
        assert_eq!(
            inline_audio_millis(64_000, Some("audio/pcm;rate=48000")),
            500
        );
        // An unknown codec counts at the lowest bitrate, as in a request.
        assert_eq!(inline_audio_millis(1_000, Some("audio/opus")), 1_000);
        assert_eq!(inline_audio_millis(0, None), 0);
    }
}
