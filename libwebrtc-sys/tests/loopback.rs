//! The linked librove_lwrtc on its own, no TURN server or SFU needed: two engines in this
//! process connect over host candidates and exercise everything Rove's voice relies on
//! (ICE, DTLS on OpenSSL 3.5, SRTP, the Opus encoder and decoder, SCTP/DCEP data
//! channels, the capture switch and its queue). A per-platform smoke test for each new
//! static library (`ROVE_LIBWEBRTC_DIR=<dir> RBX_OPENSSL_DIR=<dir> cargo test`).
use rove_libwebrtc_sys::{Engine, Ev};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn engine() -> (Arc<Engine>, Receiver<Ev>) {
    // ROVE_LW_LOG=0..3: libwebrtc's own log on stderr (0 verbose .. 3 errors).
    if let Some(level) = std::env::var("ROVE_LW_LOG").ok().and_then(|l| l.parse().ok()) {
        rove_libwebrtc_sys::set_log_level(level);
    }
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    // Host candidates: patch 0003 makes the port allocator relay-only unless this trial
    // (the one the real client uses for non-relay setups) is on.
    let e = Engine::new("WebrtcPortAllocatorUdpTcpStunEnabled/Enabled/", &[], move |ev| {
        // Decoded silence is noise here; only audible frames are kept.
        if matches!(&ev, Ev::Audio { pcm, .. } if !pcm.iter().any(|s| s.unsigned_abs() > 500)) {
            return;
        }
        let _ = tx.lock().unwrap().send(ev);
    })
    .expect("engine");
    (e, rx)
}

fn wait(rx: &Receiver<Ev>, secs: u64, want: impl Fn(&Ev) -> bool) -> Option<Ev> {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(50)) {
            if want(&ev) {
                return Some(ev);
            }
        }
    }
    None
}

fn tone(hz: f64, ms: usize) -> Vec<i16> {
    (0..48 * ms).map(|i| ((i as f64 * hz * std::f64::consts::TAU / 48000.0).sin() * 6000.0) as i16).collect()
}

#[test]
fn reports_the_m154_source_stamp() {
    let v = rove_libwebrtc_sys::version();
    assert!(v.starts_with("WebRTC source stamp 2026-08-31T04:07:47"), "{v}");
}

#[test]
fn the_capture_queue_refuses_audio_while_capture_is_off() {
    let (e, _rx) = engine();
    assert_eq!(e.push_pcm(&tone(440.0, 100)), 0);
    e.set_capture(true);
    assert_eq!(e.push_pcm(&tone(440.0, 100)), 4800);
    // The 30.5 s cap.
    assert!(e.push_pcm(&vec![1000i16; 48_000 * 31]) < 48_000 * 31);
    assert!(e.trim_pcm(4800) > 0);
    e.set_capture(false);
    assert_eq!(e.capture_stats().0, 0, "capture off clears the queue");
}

/// Offer from `o` (its pc `opc`), answer from `a` on a new pc; candidates go in the
/// descriptions (both sides wait for gathering). Returns the answerer's pc.
fn negotiate(o: &Engine, orx: &Receiver<Ev>, opc: i32, a: &Engine, arx: &Receiver<Ev>) -> i32 {
    let offer = o.create(opc, "offer").unwrap();
    assert!(offer.contains("opus/48000/2"), "{offer}");
    o.set_local(opc, "offer", &offer).unwrap();
    assert!(wait(orx, 10, |ev| matches!(ev, Ev::Gathering { pc, state: 2 } if *pc == opc)).is_some(), "offerer did not finish gathering");
    let apc = a.new_pc(&[], "", "").unwrap();
    a.set_remote(apc, "offer", &o.local_sdp(opc).unwrap()).unwrap();
    let answer = a.create(apc, "answer").unwrap();
    a.set_local(apc, "answer", &answer).unwrap();
    assert!(wait(arx, 10, |ev| matches!(ev, Ev::Gathering { pc, state: 2 } if *pc == apc)).is_some(), "answerer did not finish gathering");
    o.set_remote(opc, "answer", &a.local_sdp(apc).unwrap()).unwrap();
    assert!(wait(orx, 15, |ev| matches!(ev, Ev::Connection { pc, state: 2 } if *pc == opc)).is_some(), "offerer did not connect");
    apc
}

#[test]
fn two_engines_connect_and_carry_audio_and_a_data_channel() {
    let (a, arx) = engine();
    let (b, brx) = engine();
    // A publishes (send-only audio and a data channel) to B, as Rove's publisher does.
    let apc = a.new_pc(&[], "", "").unwrap();
    a.add_send_audio(apc, "chat_audio").unwrap();
    let adc = a.create_dc(apc, "chat_manager_data_channel", false, Some(0)).unwrap();
    let bpc = negotiate(&a, &arx, apc, &b, &brx);
    assert!(wait(&arx, 10, |ev| matches!(ev, Ev::DcState { state: 1, .. })).is_some(), "A's data channel did not open");
    assert!(a.dc_send(apc, adc, &[0, 1, 2, 3], true));
    assert!(
        wait(&brx, 10, |ev| matches!(ev, Ev::DcMessage { binary: true, data, .. } if data == &[0, 1, 2, 3])).is_some(),
        "B did not get the data channel message"
    );
    // The DTLS / SRTP details libwebrtc negotiated (the OpenSSL 3.5 build).
    let st = a.stats(apc).unwrap_or_default();
    assert!(st.contains("\"dtlsState\":\"connected\""), "{st}");
    assert!(st.contains("\"tlsVersion\":\"FEFD\""), "DTLS 1.2: {st}");
    assert!(st.contains("\"srtpCipher\":\"SRTP_"), "{st}");
    // And B sends to A, as the SFU's subscribe offer does. The shim's audio device runs
    // its 10 ms clock (playout, and with it capture) only while some remote audio
    // plays, which in Rove is always the subscriber; a publisher alone sends nothing.
    let b2 = b.new_pc(&[], "", "").unwrap();
    b.add_send_audio(b2, "server1").unwrap();
    let _a2 = negotiate(&b, &brx, b2, &a, &arx);

    // Nothing audible before capture is on.
    a.set_send_enabled(apc, true);
    assert!(wait(&brx, 2, |ev| matches!(ev, Ev::Audio { .. })).is_none(), "audio before capture");
    a.set_capture(true);
    assert_eq!(a.push_pcm(&tone(440.0, 1500)), 72_000);
    let heard = wait(&brx, 10, |ev| matches!(ev, Ev::Audio { .. }));
    let Some(Ev::Audio { rate, pcm, .. }) = heard else { panic!("B heard nothing") };
    assert!(rate == 48000 || rate == 16000 || rate == 32000, "rate {rate}");
    assert!(pcm.iter().any(|s| s.unsigned_abs() > 500));
    assert!(a.capture_stats().1 > 0, "no frames fed to the encoder");
    // Stop: capture off, then silence.
    a.set_capture(false);
    a.set_send_enabled(apc, false);
    std::thread::sleep(Duration::from_millis(400));
    while brx.try_recv().is_ok() {}
    assert!(wait(&brx, 2, |ev| matches!(ev, Ev::Audio { .. })).is_none(), "audio after stop");
    a.close(apc);
    b.close(bpc);
}
