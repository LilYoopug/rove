// Rove listen-only voice: a thin C API over Google's libwebrtc (M154, branch-heads/8037,
// the milestone the real 0.751 client ships), built against OpenSSL 3.5.0.
//
// Only what listen-only voice needs: a factory with Roblox's field-trial string, peer
// connections that use a TURN relay only, offer/answer, an audio send transceiver that
// is fed only while Rove captures (voice send), remote audio delivered as decoded 16-bit PCM per track, a data
// channel, candidates, state changes and stats. Every call is synchronous; events arrive
// on libwebrtc's threads through one callback.
#ifndef ROVE_LWRTC_H_
#define ROVE_LWRTC_H_

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct rlw_engine rlw_engine;

enum rlw_event_kind {
  RLW_EV_ICE_CANDIDATE = 1,   // str = candidate line ("candidate:..."), str2 = mid, num = mline
  RLW_EV_ICE_GATHERING = 2,   // state: 0 new, 1 gathering, 2 complete
  RLW_EV_ICE_CONNECTION = 3,  // state: libwebrtc IceConnectionState
  RLW_EV_CONNECTION = 4,      // state: 0 new 1 connecting 2 connected 3 disconnected 4 failed 5 closed
  RLW_EV_SIGNALING = 5,       // state: libwebrtc SignalingState
  RLW_EV_TRACK = 6,           // ssrc (0 if unknown), str = mid, str2 = track id
  RLW_EV_AUDIO = 7,           // ssrc, data = int16 interleaved, rate, num = channels, frames
  RLW_EV_DC_STATE = 8,        // num = channel id, state: 0 connecting 1 open 2 closing 3 closed, str = label
  RLW_EV_DC_MESSAGE = 9,      // num = channel id, data/len, state = 1 if binary
  RLW_EV_LOG = 10,            // str
  RLW_EV_REMOTE_DC = 11,      // the remote side opened a data channel: str = label
  RLW_EV_SELECTED_PAIR = 12,  // str = local candidate, str2 = remote candidate
};

typedef struct rlw_event {
  int kind;
  int pc;  // the peer connection handle
  int state;
  int num;
  uint32_t ssrc;
  int rate;
  const char* str;
  const char* str2;
  const uint8_t* data;
  size_t len;
  size_t frames;
} rlw_event;

typedef void (*rlw_event_cb)(void* user, const rlw_event* ev);

// libwebrtc's own log to stderr: -1 none (default), 0 verbose, 1 info, 2 warning, 3 error.
void rlw_set_log_level(int level);

// A factory (its own network/worker/signaling threads and a playout-only audio device
// that pulls decoded audio every 10 ms and never records). `field_trials` may be NULL;
// `ignore_networks` (newline-separated interface names, may be NULL) are never gathered on.
rlw_engine* rlw_engine_new(const char* field_trials, const char* ignore_networks, rlw_event_cb cb,
                           void* user);
void rlw_engine_free(rlw_engine* e);

// A peer connection whose ICE uses only the TURN relay (`turn_uris` newline separated);
// with no uris, an ordinary one (host candidates; for tests).
// Returns a handle > 0, or -1 (error text in `err`, which may be NULL).
int rlw_pc_new(rlw_engine* e, const char* turn_uris, const char* user, const char* pass,
               char* err, size_t err_len);
// A send-only audio transceiver with track `track_id` and no stream (msid "-"); its
// source gets audio only while capture is on (rlw_engine_set_capture). Returns 0 or -1.
int rlw_pc_add_send_audio(rlw_engine* e, int pc, const char* track_id, char* err, size_t err_len);
// Rove's microphone (voice send). Nothing reaches the encoder unless capture is on.
// Queue 48 kHz mono s16 samples for capture. Returns samples accepted;
// refuses (returns 0) while capture is off and past the cap of 30.5 s queued
// (1,464,000 samples).
size_t rlw_engine_push_pcm(rlw_engine* e, const int16_t* pcm48k_mono, size_t samples);
// Drop everything queued, now.
void rlw_engine_clear_pcm(rlw_engine* e);
// Drop the oldest queued samples so at most `keep` remain (push-to-talk latency bound).
// Returns how many were dropped.
size_t rlw_engine_trim_pcm(rlw_engine* e, size_t keep);
// on: every 10 ms the encoder gets 480 queued samples, or 480 zeros when the queue is
// empty. off: nothing is fed and the queue is cleared.
void rlw_engine_set_capture(rlw_engine* e, int on);
void rlw_engine_capture_stats(rlw_engine* e, uint64_t* queued_samples, uint64_t* sent_frames,
                              float* last_rms_dbfs, float* last_peak_dbfs);
// The publisher's audio track enabled flag (publisher pause/resume). Returns 0 or -1.
int rlw_pc_set_send_enabled(rlw_engine* e, int pc, int on);
// type: "offer" / "answer". The result is malloc'd (free with rlw_free), NULL on error.
char* rlw_pc_create(rlw_engine* e, int pc, const char* type, char* err, size_t err_len);
int rlw_pc_set_local(rlw_engine* e, int pc, const char* type, const char* sdp, char* err, size_t err_len);
int rlw_pc_set_remote(rlw_engine* e, int pc, const char* type, const char* sdp, char* err, size_t err_len);
// The current local / remote description text (after gathering it carries candidates).
char* rlw_pc_local_sdp(rlw_engine* e, int pc);
char* rlw_pc_remote_sdp(rlw_engine* e, int pc);
int rlw_pc_add_remote_candidate(rlw_engine* e, int pc, const char* mid, int mline, const char* cand,
                                char* err, size_t err_len);
// An in-band (DCEP) data channel. ordered 0/1; max_retransmits < 0 means unset.
// Returns the channel id (>= 0) or -1.
int rlw_pc_create_dc(rlw_engine* e, int pc, const char* label, int ordered, int max_retransmits,
                     char* err, size_t err_len);
int rlw_dc_send(rlw_engine* e, int pc, int dc, const uint8_t* data, size_t len, int binary);
// The standard stats report as JSON (malloc'd).
char* rlw_pc_stats(rlw_engine* e, int pc);
void rlw_pc_close(rlw_engine* e, int pc);
void rlw_free(char* p);

// "WebRTC source stamp ..." of the linked libwebrtc.
const char* rlw_version(void);

#ifdef __cplusplus
}
#endif

#endif  // ROVE_LWRTC_H_
