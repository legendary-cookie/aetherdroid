//! Verified Annex-B H.264 NAL-unit stream parser (supports 3-byte `00 00 01` & 4-byte `00 00 00 01`
//! start codes, arbitrarily fragmented TCP chunks, mid-stream SPS/PPS changes, and malformed prefixes).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NalKind {
    NonIdrSlice, // 1
    IdrSlice,    // 5
    Sei,         // 6
    Sps,         // 7
    Pps,         // 8
    Aud,         // 9
    Other(u8),
}

impl NalKind {
    pub fn from_header(byte: u8) -> Self {
        match byte & 0x1F {
            1 => NalKind::NonIdrSlice,
            5 => NalKind::IdrSlice,
            6 => NalKind::Sei,
            7 => NalKind::Sps,
            8 => NalKind::Pps,
            9 => NalKind::Aud,
            other => NalKind::Other(other),
        }
    }

    pub fn is_codec_config(self) -> bool {
        matches!(self, NalKind::Sps | NalKind::Pps)
    }

    pub fn is_video_frame(self) -> bool {
        matches!(self, NalKind::IdrSlice | NalKind::NonIdrSlice)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NalUnit {
    pub kind: NalKind,
    /// Normalized 4-byte start code (`00 00 00 01`) followed by NAL payload.
    pub data: Vec<u8>,
}

/// Streaming Annex-B parser that handles byte-by-byte or chunked network reads without ever
/// splitting a NAL unit mid-packet.
#[derive(Debug, Default)]
pub struct AnnexBParser {
    buf: Vec<u8>,
    zero_count: usize,
    in_nal: bool,
}

impl AnnexBParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push arbitrary network bytes and emit all complete NAL units discovered so far.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<NalUnit> {
        let mut out = Vec::new();
        for &b in chunk {
            if b == 0 {
                self.zero_count += 1;
                if self.in_nal {
                    self.buf.push(0);
                }
            } else if b == 1 && self.zero_count >= 2 {
                let sc_zeros = self.zero_count.min(3);
                if self.in_nal {
                    let cut = self.buf.len().saturating_sub(sc_zeros);
                    // Trim any extra leading zeros beyond the 3-byte/4-byte start code
                    let mut trim_end = cut;
                    while trim_end > 4 && self.buf[trim_end - 1] == 0 && self.zero_count > 3 {
                        trim_end -= 1;
                    }
                    if trim_end > 4 {
                        let kind = NalKind::from_header(self.buf[4]);
                        out.push(NalUnit {
                            kind,
                            data: self.buf[..trim_end].to_vec(),
                        });
                    }
                }
                self.buf.clear();
                self.buf.extend_from_slice(&[0, 0, 0, 1]);
                self.in_nal = true;
                self.zero_count = 0;
            } else {
                self.zero_count = 0;
                if self.in_nal {
                    self.buf.push(b);
                }
            }
        }
        out
    }

    /// Flush final NAL unit at EOF (e.g. clean stream termination).
    pub fn finish(&mut self) -> Option<NalUnit> {
        let res = if self.in_nal && self.buf.len() > 4 {
            let kind = NalKind::from_header(self.buf[4]);
            Some(NalUnit {
                kind,
                data: std::mem::take(&mut self.buf),
            })
        } else {
            None
        };
        self.in_nal = false;
        self.zero_count = 0;
        res
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.zero_count = 0;
        self.in_nal = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_4_byte_start_codes_sps_pps_idr_and_p() {
        let mut p = AnnexBParser::new();
        let stream = [
            0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E, // SPS (type 7)
            0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80, // PPS (type 8)
            0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, // IDR (type 5)
            0, 0, 0, 1, 0x41, 0x9A, 0x11, 0x22, // P-slice (type 1)
        ];
        let mut nals = p.push(&stream);
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 4);
        assert_eq!(nals[0].kind, NalKind::Sps);
        assert!(nals[0].kind.is_codec_config());
        assert_eq!(nals[1].kind, NalKind::Pps);
        assert_eq!(nals[2].kind, NalKind::IdrSlice);
        assert!(nals[2].kind.is_video_frame());
        assert_eq!(nals[3].kind, NalKind::NonIdrSlice);
        assert_eq!(nals[2].data, vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21]);
    }

    #[test]
    fn parses_3_byte_start_codes_from_android_screenrecord() {
        let mut p = AnnexBParser::new();
        let stream = [
            0, 0, 1, 0x67, 0x42, 0xAA, // 3-byte SPS
            0, 0, 1, 0x68, 0xBB, // 3-byte PPS
            0, 0, 1, 0x65, 0xCC, 0xDD, // 3-byte IDR
        ];
        let mut nals = p.push(&stream);
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0].kind, NalKind::Sps);
        assert_eq!(nals[1].kind, NalKind::Pps);
        assert_eq!(nals[2].kind, NalKind::IdrSlice);
        // Output is normalized to 4-byte start code for MediaCodec consistency
        assert_eq!(&nals[0].data[..4], &[0, 0, 0, 1]);
        assert_eq!(&nals[2].data[4..], &[0x65, 0xCC, 0xDD]);
    }

    #[test]
    fn handles_byte_by_byte_fragmented_packets_and_split_start_codes() {
        let mut p = AnnexBParser::new();
        let stream = [
            0, 0, 0, 1, 0x67, 0x10, 0x20, 0, 0, 1, 0x68, 0x30, 0, 0, 0, 1, 0x65, 0x40, 0x50,
        ];
        let mut nals = Vec::new();
        for b in stream {
            nals.extend(p.push(&[b]));
        }
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0].kind, NalKind::Sps);
        assert_eq!(nals[1].kind, NalKind::Pps);
        assert_eq!(nals[2].kind, NalKind::IdrSlice);
        assert_eq!(&nals[2].data[4..], &[0x65, 0x40, 0x50]);
    }

    #[test]
    fn handles_large_128kb_idr_frame_without_truncation() {
        let mut p = AnnexBParser::new();
        let mut payload = vec![0, 0, 0, 1, 0x65];
        payload.extend(std::iter::repeat_n(0xABu8, 128 * 1024));
        payload.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x99]);

        let mut nals = Vec::new();
        for chunk in payload.chunks(1379) {
            nals.extend(p.push(chunk));
        }
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0].kind, NalKind::IdrSlice);
        assert_eq!(nals[0].data.len(), 4 + 1 + 128 * 1024);
        assert_eq!(nals[1].kind, NalKind::NonIdrSlice);
    }

    #[test]
    fn ignores_corrupt_prefix_and_handles_midstream_sps_resolution_change() {
        let mut p = AnnexBParser::new();
        let stream = [
            0xFF, 0xEE, 0x12, 0x00, 0x33, // garbage prefix before first start code
            0, 0, 0, 1, 0x67, 0x01, // SPS #1 (720p)
            0, 0, 0, 1, 0x65, 0x02, // IDR #1
            0, 0, 0, 1, 0x67, 0x03, // Mid-stream SPS #2 (1080p)
            0, 0, 0, 1, 0x68, 0x04, // Mid-stream PPS #2
            0, 0, 0, 1, 0x65, 0x05, // IDR #2
        ];
        let mut nals = p.push(&stream);
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 5);
        assert_eq!(nals[0].kind, NalKind::Sps);
        assert_eq!(nals[2].kind, NalKind::Sps);
        assert_eq!(nals[3].kind, NalKind::Pps);
        assert_eq!(nals[4].kind, NalKind::IdrSlice);
    }

    #[test]
    fn reset_clears_partial_state_on_reconnect() {
        let mut p = AnnexBParser::new();
        assert!(p.push(&[0, 0, 0, 1, 0x65, 0xAA]).is_empty());
        p.reset();
        assert!(p.finish().is_none());
        let mut nals = p.push(&[0, 0, 0, 1, 0x67, 0x11]);
        if let Some(last) = p.finish() {
            nals.push(last);
        }
        assert_eq!(nals.len(), 1);
        assert_eq!(nals[0].kind, NalKind::Sps);
    }
}
