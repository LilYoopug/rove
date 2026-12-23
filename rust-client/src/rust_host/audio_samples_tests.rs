//! Sound lengths as Roblox's client (0.751) reports them.

use super::*;

/// An ID3v2.4 tag holding `body` bytes.
fn id3(body: usize) -> Vec<u8> {
    let mut tag = b"ID3\x04\x00\x00".to_vec();
    tag.extend([(body >> 21) as u8 & 0x7f, (body >> 14) as u8 & 0x7f, (body >> 7) as u8 & 0x7f, body as u8 & 0x7f]);
    tag.extend(std::iter::repeat_n(0u8, body));
    tag
}

/// `count` silent MPEG-1 Layer III frames, 128 kbps at 44.1 kHz (417 bytes each).
fn mpeg1(count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..count {
        out.extend([0xff, 0xfb, 0x90, 0x64]);
        out.extend(std::iter::repeat_n(0u8, 413));
    }
    out
}

#[test]
fn mp3_length_counts_every_frame_like_the_client() {
    // An Info frame is a frame like any other here: 1859 frames, LAME-tagged
    // or not, read 1859 * 1152 / 44100 (a Roblox music asset on 0.751).
    let mut bytes = id3(300);
    bytes.extend(mpeg1(1859));
    assert_eq!(sound_length(bytes.clone()), Some(1859. * 1152. / 44_100.));
    assert_eq!(format!("{:.10}", 1859. * 1152. / 44_100.), "48.5616326531");
    // The client's own files have no tag: action_jump.mp3 is 13 frames.
    assert_eq!(mp3_length(&mpeg1(13)), Some(14_976. / 44_100.));
    // A trailing ID3v1 tag, a padded start and junk between frames are not frames.
    let mut tail = bytes.clone();
    tail.extend(b"TAG");
    tail.extend([0xffu8; 125]);
    assert_eq!(mp3_length(&tail), Some(1859. * 1152. / 44_100.));
    let mut padded = id3(16);
    padded.extend([0u8; 37]);
    padded.extend(mpeg1(5));
    padded.extend([0xff, 0xfb, 0x00, 0x00, 0x13]);
    padded.extend(mpeg1(5));
    assert_eq!(mp3_length(&padded), Some(10. * 1152. / 44_100.));
}

#[test]
fn mp3_length_reads_mpeg2_frames_and_leaves_other_formats_to_the_decoder() {
    // MPEG-2 Layer III, 64 kbps at 22.05 kHz: 576 samples in 208 bytes.
    let mut bytes = id3(0);
    for _ in 0..40 {
        bytes.extend([0xff, 0xf3, 0x80, 0xc4]);
        bytes.extend(std::iter::repeat_n(0u8, 204));
    }
    assert_eq!(mp3_length(&bytes), Some(40. * 576. / 22_050.));
    // Not MP3: Ogg, WAV and frames that do not start the file untagged.
    assert_eq!(mp3_length(b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00"), None);
    assert_eq!(mp3_length(b"RIFF\x24\x00\x00\x00WAVEfmt "), None);
    let mut late = vec![0u8; 9];
    late.extend(mpeg1(3));
    assert_eq!(mp3_length(&late), None);
    // A lone sync word that no frame follows is not an MP3 either.
    assert_eq!(mp3_length(&[0xff, 0xfb, 0x90, 0x64, 1, 2, 3]), None);
    assert_eq!(mp3_length(b""), None);
}
