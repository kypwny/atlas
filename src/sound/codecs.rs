//! Audio codec decoders and encoders (FLAC, Ogg Vorbis, Opus, XMA2) for
//! [`super::Sound`] playback and export.

use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::error::Verify;
use std::io::Cursor;

/// Decodes a FLAC stream to interleaved 16-bit PCM.
pub fn decode_flac(data: &[u8]) -> Option<Vec<i16>> {
    let mut reader = claxon::FlacReader::new(Cursor::new(data)).ok()?;
    let bps = reader.streaminfo().bits_per_sample;
    let mut out = Vec::new();
    for sample in reader.samples() {
        let s = sample.ok()?;
        let v = match bps {
            8 => (s << 8) as i16,
            16 => s as i16,
            24 => (s >> 8) as i16,
            32 => (s >> 16) as i16,
            _ => s as i16,
        };
        out.push(v);
    }
    Some(out)
}

/// Decodes an Ogg Vorbis stream to interleaved 16-bit PCM.
pub fn decode_ogg(data: &[u8]) -> Option<Vec<i16>> {
    let mut reader = lewton::inside_ogg::OggStreamReader::new(Cursor::new(data)).ok()?;
    let mut out = Vec::new();
    while let Some(pkt) = reader.read_dec_packet_itl().ok()? {
        out.extend_from_slice(&pkt);
    }
    Some(out)
}

/// Decodes an Opus stream (Ogg-Opus or raw/length-prefixed Opus packets) to interleaved 16-bit PCM.
pub fn decode_opus(data: &[u8], channels: u16, _rate: u32) -> Option<Vec<i16>> {
    let ch = channels.clamp(1, 2) as usize;
    if data.starts_with(b"OggS") {
        let mut reader = opus_pure::OggOpusReader::new(Cursor::new(data)).ok()?;
        let head = reader.head().clone();
        let channels = head.channel_count as usize;
        let mut dec = head.decoder(48_000).ok()?;
        let mut trim = opus_pure::Trim::new(&head, 48_000, channels).ok()?;
        let mut block = vec![0.0f32; opus_pure::MAX_PACKET_SAMPLES * channels];
        let mut out = Vec::new();
        for pkt in reader.packets() {
            let pkt = pkt.ok()?;
            let n = dec.decode(&pkt.data, opus_pure::MAX_PACKET_SAMPLES, &mut block).ok()?;
            for &s in trim.keep(&pkt, &block[..n * channels]) {
                out.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
        return if out.is_empty() { None } else { Some(out) };
    }

    let mut dec = opus_pure::OpusDecoder::new(48_000, ch).ok()?;
    let mut out = Vec::new();

    // Length-prefixed Opus packets (u16 LE len + payload)
    let mut pos = 0usize;
    let mut decoded_any = false;
    while pos + 2 <= data.len() {
        let len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        if len == 0 || pos + 2 + len > data.len() {
            break;
        }
        let mut pcm = vec![0i16; opus_pure::MAX_PACKET_SAMPLES * ch];
        if let Ok(samples) = dec.decode_s16(&data[pos + 2..pos + 2 + len], opus_pure::MAX_PACKET_SAMPLES, &mut pcm) {
            out.extend_from_slice(&pcm[..samples * ch]);
            decoded_any = true;
            pos += 2 + len;
        } else {
            break;
        }
    }
    if decoded_any {
        return Some(out);
    }
    None
}

/// Encodes interleaved 16-bit PCM to a FLAC file.
pub fn encode_flac(pcm: &[i16], channels: u16, rate: u32) -> Option<Vec<u8>> {
    let ch = channels.max(1) as usize;
    let rate = rate.max(8000) as usize;
    let samples: Vec<i32> = pcm.iter().map(|&s| s as i32).collect();
    let cfg = flacenc::config::Encoder::default().into_verified().ok()?;
    let source = flacenc::source::MemSource::from_samples(&samples, ch, 16, rate);
    let stream = flacenc::encode_with_fixed_block_size(&cfg, source, cfg.block_size).ok()?;
    let mut sink = ByteSink::new();
    stream.write(&mut sink).ok()?;
    Some(sink.as_slice().to_vec())
}

/// Encodes interleaved 16-bit PCM to an Ogg Vorbis file.
pub fn encode_ogg(pcm: &[i16], channels: u16, rate: u32) -> Option<Vec<u8>> {
    let ch = channels.clamp(1, 2);
    let rate = rate.max(8000);
    let mut enc = rusty_vorbis::VorbisEncoder::new(rusty_vorbis::VorbisEncoderConfig::default());
    enc.push_pcm_s16(pcm, ch, rate).ok()?;
    enc.finish();

    let mut pkts = Vec::new();
    loop {
        match enc.next_packet() {
            Ok(p) => pkts.push(p),
            Err(rusty_vorbis::Error::Eof) => break,
            Err(_) => return None,
        }
    }
    if pkts.is_empty() {
        return None;
    }

    let mut out = Vec::new();
    let mut pw = ogg::PacketWriter::new(&mut out);
    let last = pkts.len() - 1;
    for (i, p) in pkts.into_iter().enumerate() {
        let info = if i == 0 || i == 2 {
            ogg::PacketWriteEndInfo::EndPage
        } else if i == last {
            ogg::PacketWriteEndInfo::EndStream
        } else {
            ogg::PacketWriteEndInfo::NormalPacket
        };
        if pw.write_packet(p.data, 1, info, p.pts.max(0) as u64).is_err() {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_pcm(frames: usize, rate: u32) -> Vec<i16> {
        (0..frames)
            .map(|i| ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16)
            .collect()
    }

    #[test]
    fn flac_roundtrip() {
        let pcm = sine_pcm(4800, 48000);
        let flac = encode_flac(&pcm, 1, 48000).expect("flac encode");
        assert!(flac.starts_with(b"fLaC"));
        let decoded = decode_flac(&flac).expect("flac decode");
        assert_eq!(decoded, pcm);
    }

    #[test]
    fn ogg_roundtrip() {
        let pcm = sine_pcm(44100 * 2, 44100);
        let ogg_bytes = encode_ogg(&pcm, 2, 44100).expect("ogg encode");
        assert!(ogg_bytes.starts_with(b"OggS"));
        let decoded = decode_ogg(&ogg_bytes).expect("ogg decode");
        assert!(!decoded.is_empty());
    }
}
