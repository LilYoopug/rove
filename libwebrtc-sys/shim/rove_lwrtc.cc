// Rove listen-only voice over libwebrtc M154: see rove_lwrtc.h.
#include "rove/rove_lwrtc.h"

#include <atomic>
#include <chrono>
#include <cstdlib>
#include <cmath>
#include <cstring>
#include <deque>
#include <future>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "api/audio/audio_device.h"
#include "api/audio/audio_device_defines.h"
#include "api/audio/builtin_audio_processing_builder.h"
#include "api/audio_codecs/builtin_audio_decoder_factory.h"
#include "api/audio_codecs/builtin_audio_encoder_factory.h"
#include "api/audio_options.h"
#include "api/create_modular_peer_connection_factory.h"
#include "api/data_channel_interface.h"
#include "api/enable_media.h"
#include "api/environment/environment_factory.h"
#include "api/field_trials.h"
#include "api/jsep.h"
#include "api/make_ref_counted.h"
#include "api/media_stream_interface.h"
#include "api/peer_connection_interface.h"
#include "api/rtp_transceiver_interface.h"
#include "api/scoped_refptr.h"
#include "api/stats/rtc_stats_collector_callback.h"
#include "api/stats/rtc_stats_report.h"
#include "api/video_codecs/sdp_video_format.h"
#include "api/video_codecs/video_decoder_factory.h"
#include "api/video_codecs/video_encoder_factory.h"
#include "modules/audio_device/include/audio_device_default.h"
#include "rtc_base/logging.h"
#include "rtc_base/network.h"
#include "rtc_base/ssl_adapter.h"
#if defined(WEBRTC_WIN)
#include <winsock2.h>
#endif
#include "rtc_base/thread.h"

// call/version.cc of the tree this is built from (internal linkage there, so copied).
#define ROVE_LWRTC_STAMP "WebRTC source stamp 2026-08-31T04:07:47 (branch-heads/8037, M154)"

namespace {

using webrtc::scoped_refptr;

void set_err(char* err, size_t len, const std::string& s) {
  if (err && len) {
    size_t n = s.size() < len - 1 ? s.size() : len - 1;
    memcpy(err, s.data(), n);
    err[n] = 0;
  }
}

char* dup(const std::string& s) {
  char* p = static_cast<char*>(malloc(s.size() + 1));
  memcpy(p, s.data(), s.size());
  p[s.size()] = 0;
  return p;
}

// No video: listen-only voice negotiates audio and a data channel only.
class NoVideoEncoders : public webrtc::VideoEncoderFactory {
 public:
  std::vector<webrtc::SdpVideoFormat> GetSupportedFormats() const override { return {}; }
  std::unique_ptr<webrtc::VideoEncoder> Create(const webrtc::Environment&,
                                               const webrtc::SdpVideoFormat&) override {
    return nullptr;
  }
};
class NoVideoDecoders : public webrtc::VideoDecoderFactory {
 public:
  std::vector<webrtc::SdpVideoFormat> GetSupportedFormats() const override { return {}; }
  std::unique_ptr<webrtc::VideoDecoder> Create(const webrtc::Environment&,
                                               const webrtc::SdpVideoFormat&) override {
    return nullptr;
  }
};

// A playout audio device: pulls the mixed remote audio every 10 ms (which is what makes
// NetEq decode and the per-track sinks fire) and throws it away. Its "microphone" is
// Rove's capture switch (rlw_engine_set_capture):
// - capture off (the default, and whenever muted): nothing reaches the encoder, the queue
//   is empty, so a muted publisher sends no RTP;
// - capture on (only while the user talks: a clip or push-to-talk): every 10 ms it
//   delivers 480 queued samples (48 kHz mono), or 480 zeros when the queue has run dry,
//   as an unmuted real microphone keeps delivering (APM and Opus DTX handle silence).
class PlayoutAdm : public webrtc::webrtc_impl::AudioDeviceModuleDefault<webrtc::AudioDeviceModule> {
 public:
  // 30.5 s at 48 kHz: the most that may wait to be sent.
  static constexpr size_t kMaxQueued = 1464000;
  ~PlayoutAdm() override { StopPlayout(); }
  int32_t RegisterAudioCallback(webrtc::AudioTransport* t) override {
    std::lock_guard<std::mutex> l(mu_);
    transport_ = t;
    return 0;
  }
  int32_t PlayoutIsAvailable(bool* a) override {
    *a = true;
    return 0;
  }
  int32_t RecordingIsAvailable(bool* a) override {
    *a = true;
    return 0;
  }
  bool PlayoutIsInitialized() const override { return play_init_; }
  int32_t InitPlayout() override {
    play_init_ = true;
    return 0;
  }
  bool RecordingIsInitialized() const override { return rec_init_; }
  int32_t InitRecording() override {
    rec_init_ = true;
    return 0;
  }
  int32_t StartRecording() override {
    recording_ = true;
    return 0;
  }
  int32_t StopRecording() override {
    recording_ = false;
    return 0;
  }
  bool Recording() const override { return recording_; }
  // Queue 48 kHz mono samples for the "microphone". Returns how many were taken: none
  // while capture is off, none past kMaxQueued.
  size_t Push(const int16_t* pcm, size_t n) {
    std::lock_guard<std::mutex> l(q_mu_);
    if (!capture_) return 0;
    size_t room = q_.size() >= kMaxQueued ? 0 : kMaxQueued - q_.size();
    size_t take = n < room ? n : room;
    q_.insert(q_.end(), pcm, pcm + take);
    return take;
  }
  void Clear() {
    std::lock_guard<std::mutex> l(q_mu_);
    q_.clear();
    q_.shrink_to_fit();
  }
  // Drop the oldest samples so at most `keep` stay queued (bounded push-to-talk latency).
  size_t Trim(size_t keep) {
    std::lock_guard<std::mutex> l(q_mu_);
    if (q_.size() <= keep) return 0;
    size_t drop = q_.size() - keep;
    q_.erase(q_.begin(), q_.begin() + drop);
    return drop;
  }
  void SetCapture(bool on) {
    std::lock_guard<std::mutex> l(q_mu_);
    capture_ = on;
    if (!on) {
      q_.clear();
      q_.shrink_to_fit();
    }
  }
  void Stats(uint64_t* queued, uint64_t* sent, float* rms, float* peak) {
    std::lock_guard<std::mutex> l(q_mu_);
    if (queued) *queued = q_.size();
    if (sent) *sent = sent_frames_;
    if (rms) *rms = last_rms_;
    if (peak) *peak = last_peak_;
  }
  int32_t StereoPlayoutIsAvailable(bool* a) const override {
    *a = true;
    return 0;
  }
  int32_t StereoPlayout(bool* e) const override {
    *e = true;
    return 0;
  }
  int32_t StartPlayout() override {
    if (playing_.exchange(true)) return 0;
    thread_ = std::thread([this] { Loop(); });
    return 0;
  }
  int32_t StopPlayout() override {
    if (!playing_.exchange(false)) return 0;
    if (thread_.joinable()) thread_.join();
    return 0;
  }
  bool Playing() const override { return playing_; }

 private:
  static float Db(double x) { return x > 0 ? static_cast<float>(20.0 * std::log10(x)) : -120.0f; }
  void Loop() {
    std::vector<int16_t> buf(480 * 2);
    std::vector<int16_t> mic(480);
    auto next = std::chrono::steady_clock::now();
    while (playing_) {
      next += std::chrono::milliseconds(10);
      bool feed = false;
      if (capture_ && recording_) {
        std::lock_guard<std::mutex> l(q_mu_);
        size_t n = q_.size() < 480 ? q_.size() : 480;
        std::copy(q_.begin(), q_.begin() + n, mic.begin());
        std::fill(mic.begin() + n, mic.end(), 0);
        q_.erase(q_.begin(), q_.begin() + n);
        double sum = 0;
        int peak = 0;
        for (int16_t v : mic) {
          sum += static_cast<double>(v) * v;
          int a = v < 0 ? -static_cast<int>(v) : v;
          if (a > peak) peak = a;
        }
        last_rms_ = Db(std::sqrt(sum / 480.0) / 32768.0);
        last_peak_ = Db(peak / 32768.0);
        sent_frames_++;
        feed = true;
      }
      {
        std::lock_guard<std::mutex> l(mu_);
        if (transport_) {
          size_t out = 0;
          int64_t elapsed = 0, ntp = 0;
          transport_->NeedMorePlayData(480, 4, 2, 48000, buf.data(), out, &elapsed, &ntp);
          if (feed) {
            uint32_t level = 0;
            transport_->RecordedDataIsAvailable(mic.data(), 480, 2, 1, 48000, 0, 0, 0, false, level);
          }
        }
      }
      std::this_thread::sleep_until(next);
    }
  }
  std::mutex mu_;
  webrtc::AudioTransport* transport_ = nullptr;
  std::atomic<bool> playing_{false};
  bool play_init_ = false;
  std::atomic<bool> rec_init_{false};
  std::atomic<bool> recording_{false};
  std::atomic<bool> capture_{false};
  std::mutex q_mu_;
  std::deque<int16_t> q_;
  uint64_t sent_frames_ = 0;
  float last_rms_ = -120.0f;
  float last_peak_ = -120.0f;
  std::thread thread_;
};

struct Engine;

struct Emit {
  Engine* e;
  int pc;
  void operator()(rlw_event ev) const;
};

class Sink : public webrtc::AudioTrackSinkInterface {
 public:
  Sink(Emit emit) : emit_(emit) {}
  void OnData(const void* data, int bits, int rate, size_t channels, size_t frames) override {
    if (bits != 16) return;
    rlw_event ev{};
    ev.kind = RLW_EV_AUDIO;
    ev.ssrc = ssrc.load();
    ev.rate = rate;
    ev.num = static_cast<int>(channels);
    ev.frames = frames;
    ev.data = static_cast<const uint8_t*>(data);
    ev.len = frames * channels * 2;
    emit_(ev);
  }
  std::atomic<uint32_t> ssrc{0};

 private:
  Emit emit_;
};

class DcObserver : public webrtc::DataChannelObserver {
 public:
  DcObserver(Emit emit, int id, scoped_refptr<webrtc::DataChannelInterface> dc)
      : emit_(emit), id_(id), dc_(dc) {}
  void OnStateChange() override {
    rlw_event ev{};
    ev.kind = RLW_EV_DC_STATE;
    ev.num = id_;
    ev.state = static_cast<int>(dc_->state());
    std::string label = dc_->label();
    ev.str = label.c_str();
    emit_(ev);
  }
  void OnMessage(const webrtc::DataBuffer& b) override {
    rlw_event ev{};
    ev.kind = RLW_EV_DC_MESSAGE;
    ev.num = id_;
    ev.state = b.binary ? 1 : 0;
    ev.data = b.data.cdata();
    ev.len = b.data.size();
    emit_(ev);
  }
  scoped_refptr<webrtc::DataChannelInterface> dc() { return dc_; }

 private:
  Emit emit_;
  int id_;
  scoped_refptr<webrtc::DataChannelInterface> dc_;
};

struct Pc;

class Observer : public webrtc::PeerConnectionObserver {
 public:
  Observer(Engine* e, int id) : e_(e), id_(id) {}
  void OnSignalingChange(webrtc::PeerConnectionInterface::SignalingState s) override {
    rlw_event ev{};
    ev.kind = RLW_EV_SIGNALING;
    ev.state = static_cast<int>(s);
    Emit{e_, id_}(ev);
  }
  void OnDataChannel(scoped_refptr<webrtc::DataChannelInterface> dc) override;
  void OnIceGatheringChange(webrtc::PeerConnectionInterface::IceGatheringState s) override {
    rlw_event ev{};
    ev.kind = RLW_EV_ICE_GATHERING;
    ev.state = static_cast<int>(s);
    Emit{e_, id_}(ev);
  }
  void OnIceCandidate(const webrtc::IceCandidate* c) override {
    std::string line = c->ToString();
    std::string mid = c->sdp_mid();
    rlw_event ev{};
    ev.kind = RLW_EV_ICE_CANDIDATE;
    ev.str = line.c_str();
    ev.str2 = mid.c_str();
    ev.num = c->sdp_mline_index();
    Emit{e_, id_}(ev);
  }
  void OnIceConnectionChange(webrtc::PeerConnectionInterface::IceConnectionState s) override {
    rlw_event ev{};
    ev.kind = RLW_EV_ICE_CONNECTION;
    ev.state = static_cast<int>(s);
    Emit{e_, id_}(ev);
  }
  void OnConnectionChange(webrtc::PeerConnectionInterface::PeerConnectionState s) override {
    rlw_event ev{};
    ev.kind = RLW_EV_CONNECTION;
    ev.state = static_cast<int>(s);
    Emit{e_, id_}(ev);
  }
  void OnIceSelectedCandidatePairChanged(const webrtc::CandidatePairChangeEvent& ev2) override {
    std::string l = ev2.selected_candidate_pair.local_candidate().ToSensitiveString();
    std::string r = ev2.selected_candidate_pair.remote_candidate().ToSensitiveString();
    rlw_event ev{};
    ev.kind = RLW_EV_SELECTED_PAIR;
    ev.str = l.c_str();
    ev.str2 = r.c_str();
    Emit{e_, id_}(ev);
  }
  void OnTrack(scoped_refptr<webrtc::RtpTransceiverInterface> t) override;

 private:
  Engine* e_;
  int id_;
};

struct Pc {
  std::unique_ptr<Observer> observer;
  scoped_refptr<webrtc::PeerConnectionInterface> pc;
  std::mutex mu;
  // receiver id -> sink (one per remote audio track)
  std::map<std::string, std::unique_ptr<Sink>> sinks;
  std::map<std::string, scoped_refptr<webrtc::RtpReceiverInterface>> receivers;
  std::map<int, std::unique_ptr<DcObserver>> dcs;
  int next_dc = 0;
  // The publisher's microphone track (rlw_pc_add_send_audio).
  scoped_refptr<webrtc::AudioTrackInterface> send_track;
};

struct Engine {
  rlw_event_cb cb = nullptr;
  void* user = nullptr;
  std::unique_ptr<webrtc::Thread> network, worker, signaling;
  scoped_refptr<webrtc::PeerConnectionFactoryInterface> factory;
  scoped_refptr<PlayoutAdm> adm;
  std::mutex mu;
  std::map<int, std::unique_ptr<Pc>> pcs;
  int next_pc = 1;

  Pc* get(int id) {
    std::lock_guard<std::mutex> l(mu);
    auto it = pcs.find(id);
    return it == pcs.end() ? nullptr : it->second.get();
  }
  // Point each remote audio sink at its receiver's current SSRC.
  void refresh_ssrcs(Pc* p) {
    std::lock_guard<std::mutex> l(p->mu);
    for (auto& [id, r] : p->receivers) {
      auto params = r->GetParameters();
      uint32_t s = 0;
      if (!params.encodings.empty() && params.encodings[0].ssrc) s = *params.encodings[0].ssrc;
      auto it = p->sinks.find(id);
      if (it != p->sinks.end()) it->second->ssrc = s;
    }
  }
};

void Emit::operator()(rlw_event ev) const {
  ev.pc = pc;
  if (e->cb) e->cb(e->user, &ev);
}

void Observer::OnDataChannel(scoped_refptr<webrtc::DataChannelInterface> dc) {
  Pc* p = e_->get(id_);
  std::string label = dc->label();
  if (p) {
    std::lock_guard<std::mutex> l(p->mu);
    int id = p->next_dc++;
    auto o = std::make_unique<DcObserver>(Emit{e_, id_}, id, dc);
    dc->RegisterObserver(o.get());
    p->dcs[id] = std::move(o);
  }
  rlw_event ev{};
  ev.kind = RLW_EV_REMOTE_DC;
  ev.str = label.c_str();
  Emit{e_, id_}(ev);
}

void Observer::OnTrack(scoped_refptr<webrtc::RtpTransceiverInterface> t) {
  auto r = t->receiver();
  auto track = r->track();
  std::string mid = t->mid().value_or("");
  std::string tid = track ? track->id() : "";
  uint32_t ssrc = 0;
  auto params = r->GetParameters();
  if (!params.encodings.empty() && params.encodings[0].ssrc) ssrc = *params.encodings[0].ssrc;
  Pc* p = e_->get(id_);
  if (p && track && track->kind() == webrtc::MediaStreamTrackInterface::kAudioKind) {
    std::lock_guard<std::mutex> l(p->mu);
    std::string rid = r->id();
    if (!p->sinks.count(rid)) {
      auto sink = std::make_unique<Sink>(Emit{e_, id_});
      sink->ssrc = ssrc;
      static_cast<webrtc::AudioTrackInterface*>(track.get())->AddSink(sink.get());
      p->sinks[rid] = std::move(sink);
      p->receivers[rid] = r;
    }
  }
  rlw_event ev{};
  ev.kind = RLW_EV_TRACK;
  ev.ssrc = ssrc;
  ev.str = mid.c_str();
  ev.str2 = tid.c_str();
  Emit{e_, id_}(ev);
}

class CreateObs : public webrtc::CreateSessionDescriptionObserver {
 public:
  void OnSuccess(webrtc::SessionDescriptionInterface* d) override {
    std::string s;
    d->ToString(&s);
    delete d;
    p.set_value({true, s});
  }
  void OnFailure(webrtc::RTCError e) override { p.set_value({false, e.message()}); }
  std::promise<std::pair<bool, std::string>> p;
};

class SetLocalObs : public webrtc::SetLocalDescriptionObserverInterface {
 public:
  void OnSetLocalDescriptionComplete(webrtc::RTCError e) override {
    p.set_value({e.ok(), e.message()});
  }
  std::promise<std::pair<bool, std::string>> p;
};
class SetRemoteObs : public webrtc::SetRemoteDescriptionObserverInterface {
 public:
  void OnSetRemoteDescriptionComplete(webrtc::RTCError e) override {
    p.set_value({e.ok(), e.message()});
  }
  std::promise<std::pair<bool, std::string>> p;
};

class StatsObs : public webrtc::RTCStatsCollectorCallback {
 public:
  void OnStatsDelivered(const scoped_refptr<const webrtc::RTCStatsReport>& r) override {
    p.set_value(r->ToJson());
  }
  std::promise<std::string> p;
};

std::optional<webrtc::SdpType> sdp_type(const char* t) {
  if (!t) return std::nullopt;
  if (!strcmp(t, "offer")) return webrtc::SdpType::kOffer;
  if (!strcmp(t, "answer")) return webrtc::SdpType::kAnswer;
  if (!strcmp(t, "pranswer")) return webrtc::SdpType::kPrAnswer;
  return std::nullopt;
}

std::vector<std::string> split_lines(const char* s) {
  std::vector<std::string> out;
  std::string cur;
  for (const char* c = s ? s : ""; *c; ++c) {
    if (*c == '\n' || *c == '\r') {
      if (!cur.empty()) out.push_back(cur);
      cur.clear();
    } else {
      cur += *c;
    }
  }
  if (!cur.empty()) out.push_back(cur);
  return out;
}

}  // namespace

struct rlw_engine {
  Engine e;
};

extern "C" {

void rlw_set_log_level(int level) {
  // M154 prints by LoggingConfig (default: info) once the minimum is recomputed, so the
  // legacy LogToDebug(LS_NONE) would turn logging ON. Set the config instead; only the
  // first call takes effect, so call this before rlw_engine_new.
  webrtc::LoggingSeverity sev =
      level < 0 ? webrtc::LS_NONE : static_cast<webrtc::LoggingSeverity>(level > 3 ? 3 : level);
  webrtc::LoggingConfig config;
  config.set_min_severity(sev);
  config.set_debug_severity(sev);
  config.set_log_timestamp(level >= 0);
  webrtc::InitializeLogging(std::move(config));
}

const char* rlw_version(void) { return ROVE_LWRTC_STAMP; }

rlw_engine* rlw_engine_new(const char* field_trials, const char* ignore_networks, rlw_event_cb cb,
                           void* user) {
  static std::once_flag ssl_once;
  std::call_once(ssl_once, [] {
#if defined(WEBRTC_WIN)
    // libwebrtc's sockets need Winsock started, and nothing in the engine starts it (an app
    // that opened a socket first did it by luck). Balanced by nothing: it lasts the process.
    WSADATA wsa;
    WSAStartup(MAKEWORD(2, 2), &wsa);
#endif
    webrtc::InitializeSSL();
  });
  auto* w = new rlw_engine();
  Engine& e = w->e;
  e.cb = cb;
  e.user = user;
  e.network = webrtc::Thread::CreateWithSocketServer();
  e.worker = webrtc::Thread::Create();
  e.signaling = webrtc::Thread::Create();
  e.network->SetName("rove-lwrtc-net", nullptr);
  e.worker->SetName("rove-lwrtc-work", nullptr);
  e.signaling->SetName("rove-lwrtc-sig", nullptr);
  if (!e.network->Start() || !e.worker->Start() || !e.signaling->Start()) {
    delete w;
    return nullptr;
  }
  webrtc::PeerConnectionFactoryDependencies deps;
  deps.network_thread = e.network.get();
  deps.worker_thread = e.worker.get();
  deps.signaling_thread = e.signaling.get();
  std::unique_ptr<webrtc::FieldTrials> trials =
      webrtc::FieldTrials::Create(field_trials ? field_trials : "");
  if (!trials) {
    delete w;
    return nullptr;
  }
  webrtc::Environment env = webrtc::CreateEnvironment(std::move(trials));
  deps.env = env;
  // The network manager libwebrtc would make itself, plus an ignore list: a real client
  // on a desktop gathers on its one active interface, not on this host's container bridges.
  auto nm = std::make_unique<webrtc::BasicNetworkManager>(env, e.network->socketserver());
  std::vector<std::string> ignore = split_lines(ignore_networks);
  if (!ignore.empty()) nm->set_network_ignore_list(ignore);
  deps.network_manager = std::move(nm);
  e.adm = webrtc::make_ref_counted<PlayoutAdm>();
  deps.adm = e.adm;
  deps.audio_encoder_factory = webrtc::CreateBuiltinAudioEncoderFactory();
  deps.audio_decoder_factory = webrtc::CreateBuiltinAudioDecoderFactory();
  deps.video_encoder_factory = std::make_unique<NoVideoEncoders>();
  deps.video_decoder_factory = std::make_unique<NoVideoDecoders>();
  // The real factory gets an AudioProcessing too (render side feeds AEC; nothing on the wire).
  deps.audio_processing_builder = std::make_unique<webrtc::BuiltinAudioProcessingBuilder>();
  webrtc::EnableMedia(deps);
  e.factory = webrtc::CreateModularPeerConnectionFactory(std::move(deps));
  if (!e.factory) {
    delete w;
    return nullptr;
  }
  return w;
}

void rlw_engine_free(rlw_engine* w) {
  if (!w) return;
  Engine& e = w->e;
  std::map<int, std::unique_ptr<Pc>> pcs;
  {
    std::lock_guard<std::mutex> l(e.mu);
    pcs.swap(e.pcs);
  }
  for (auto& [id, p] : pcs) {
    if (p->pc) p->pc->Close();
  }
  pcs.clear();
  e.factory = nullptr;
  e.adm = nullptr;
  e.signaling->Stop();
  e.worker->Stop();
  e.network->Stop();
  delete w;
}

int rlw_pc_new(rlw_engine* w, const char* turn_uris, const char* user, const char* pass, char* err,
               size_t err_len) {
  Engine& e = w->e;
  webrtc::PeerConnectionInterface::RTCConfiguration cfg;
  webrtc::PeerConnectionInterface::IceServer server;
  server.urls = split_lines(turn_uris);
  server.username = user ? user : "";
  server.password = pass ? pass : "";
  // The 0.751 voice PCs (sub_1052E36D8 publish, sub_1052E8074 subscribe): a default
  // RTCConfiguration with one IceServer (urls, username, credential) and three fields set:
  // type = FIntClientWebrtcIceTransportsType (1 = kRelay), ice_inactive_timeout =
  // DFIntVoiceWebrtcIceInActiveTimeoutMs (30000), rtcp_mux_policy = kRtcpMuxPolicyRequire.
  // Only relay candidates are gathered because the WebrtcPortAllocatorUdpTcpStunEnabled
  // trial is absent (patches/0003). With no TURN uris (tests' stand-in SFU) it is an
  // ordinary connection.
  if (!server.urls.empty()) {
    cfg.servers.push_back(server);
    cfg.type = webrtc::PeerConnectionInterface::kRelay;
    cfg.ice_inactive_timeout = 30000;
  }
  cfg.rtcp_mux_policy = webrtc::PeerConnectionInterface::kRtcpMuxPolicyRequire;
  int id;
  {
    std::lock_guard<std::mutex> l(e.mu);
    id = e.next_pc++;
  }
  auto p = std::make_unique<Pc>();
  p->observer = std::make_unique<Observer>(&e, id);
  webrtc::PeerConnectionDependencies pd(p->observer.get());
  auto r = e.factory->CreatePeerConnectionOrError(cfg, std::move(pd));
  if (!r.ok()) {
    set_err(err, err_len, r.error().message());
    return -1;
  }
  p->pc = r.MoveValue();
  std::lock_guard<std::mutex> l(e.mu);
  e.pcs[id] = std::move(p);
  return id;
}

size_t rlw_engine_push_pcm(rlw_engine* w, const int16_t* pcm48k_mono, size_t samples) {
  if (!w || !w->e.adm || !pcm48k_mono || !samples) return 0;
  return w->e.adm->Push(pcm48k_mono, samples);
}

void rlw_engine_clear_pcm(rlw_engine* w) {
  if (w && w->e.adm) w->e.adm->Clear();
}

size_t rlw_engine_trim_pcm(rlw_engine* w, size_t keep) {
  if (!w || !w->e.adm) return 0;
  return w->e.adm->Trim(keep);
}

void rlw_engine_set_capture(rlw_engine* w, int on) {
  if (w && w->e.adm) w->e.adm->SetCapture(on != 0);
}

void rlw_engine_capture_stats(rlw_engine* w, uint64_t* queued_samples, uint64_t* sent_frames,
                              float* last_rms_dbfs, float* last_peak_dbfs) {
  if (!w || !w->e.adm) {
    if (queued_samples) *queued_samples = 0;
    if (sent_frames) *sent_frames = 0;
    if (last_rms_dbfs) *last_rms_dbfs = -120.0f;
    if (last_peak_dbfs) *last_peak_dbfs = -120.0f;
    return;
  }
  w->e.adm->Stats(queued_samples, sent_frames, last_rms_dbfs, last_peak_dbfs);
}

int rlw_pc_set_send_enabled(rlw_engine* w, int pc, int on) {
  if (!w) return -1;
  Pc* p = w->e.get(pc);
  if (!p || !p->send_track) return -1;
  auto track = p->send_track;
  w->e.signaling->BlockingCall([&] { track->set_enabled(on != 0); });
  return 0;
}

int rlw_pc_add_send_audio(rlw_engine* w, int pc, const char* track_id, char* err, size_t err_len) {
  Engine& e = w->e;
  Pc* p = e.get(pc);
  if (!p) return -1;
  webrtc::AudioOptions opts;
  auto source = e.factory->CreateAudioSource(opts);
  auto track = e.factory->CreateAudioTrack(track_id ? track_id : "audio", source.get());
  webrtc::RtpTransceiverInit init;
  init.direction = webrtc::RtpTransceiverDirection::kSendOnly;
  auto r = p->pc->AddTransceiver(track, init);
  if (!r.ok()) {
    set_err(err, err_len, r.error().message());
    return -1;
  }
  p->send_track = track;
  return 0;
}

char* rlw_pc_create(rlw_engine* w, int pc, const char* type, char* err, size_t err_len) {
  Pc* p = w->e.get(pc);
  if (!p) return nullptr;
  auto obs = webrtc::make_ref_counted<CreateObs>();
  auto fut = obs->p.get_future();
  webrtc::PeerConnectionInterface::RTCOfferAnswerOptions o;
  if (type && !strcmp(type, "offer")) {
    p->pc->CreateOffer(obs.get(), o);
  } else {
    p->pc->CreateAnswer(obs.get(), o);
  }
  auto res = fut.get();
  if (!res.first) {
    set_err(err, err_len, res.second);
    return nullptr;
  }
  return dup(res.second);
}

int rlw_pc_set_local(rlw_engine* w, int pc, const char* type, const char* sdp, char* err, size_t err_len) {
  Pc* p = w->e.get(pc);
  auto t = sdp_type(type);
  if (!p || !t) return -1;
  webrtc::SdpParseError pe;
  auto d = webrtc::CreateSessionDescription(*t, sdp ? sdp : "", &pe);
  if (!d) {
    set_err(err, err_len, "parse: " + pe.line + ": " + pe.description);
    return -1;
  }
  auto obs = webrtc::make_ref_counted<SetLocalObs>();
  auto fut = obs->p.get_future();
  p->pc->SetLocalDescription(std::move(d), obs);
  auto res = fut.get();
  if (!res.first) {
    set_err(err, err_len, res.second);
    return -1;
  }
  return 0;
}

int rlw_pc_set_remote(rlw_engine* w, int pc, const char* type, const char* sdp, char* err, size_t err_len) {
  Pc* p = w->e.get(pc);
  auto t = sdp_type(type);
  if (!p || !t) return -1;
  webrtc::SdpParseError pe;
  auto d = webrtc::CreateSessionDescription(*t, sdp ? sdp : "", &pe);
  if (!d) {
    set_err(err, err_len, "parse: " + pe.line + ": " + pe.description);
    return -1;
  }
  auto obs = webrtc::make_ref_counted<SetRemoteObs>();
  auto fut = obs->p.get_future();
  p->pc->SetRemoteDescription(std::move(d), obs);
  auto res = fut.get();
  if (!res.first) {
    set_err(err, err_len, res.second);
    return -1;
  }
  w->e.refresh_ssrcs(p);
  return 0;
}

static char* desc_text(rlw_engine* w, int pc, bool local) {
  Pc* p = w->e.get(pc);
  if (!p) return nullptr;
  std::string s;
  bool ok = w->e.signaling->BlockingCall([&] {
    const webrtc::SessionDescriptionInterface* d =
        local ? p->pc->local_description() : p->pc->remote_description();
    return d && d->ToString(&s);
  });
  return ok ? dup(s) : nullptr;
}

char* rlw_pc_local_sdp(rlw_engine* w, int pc) { return desc_text(w, pc, true); }
char* rlw_pc_remote_sdp(rlw_engine* w, int pc) { return desc_text(w, pc, false); }

int rlw_pc_add_remote_candidate(rlw_engine* w, int pc, const char* mid, int mline, const char* cand,
                                char* err, size_t err_len) {
  Pc* p = w->e.get(pc);
  if (!p) return -1;
  webrtc::SdpParseError pe;
  std::unique_ptr<webrtc::IceCandidate> c(
      webrtc::CreateIceCandidate(mid ? mid : "", mline, cand ? cand : "", &pe));
  if (!c) {
    set_err(err, err_len, pe.description);
    return -1;
  }
  if (!p->pc->AddIceCandidate(c.get())) {
    set_err(err, err_len, "AddIceCandidate failed");
    return -1;
  }
  return 0;
}

int rlw_pc_create_dc(rlw_engine* w, int pc, const char* label, int ordered, int max_retransmits,
                     char* err, size_t err_len) {
  Pc* p = w->e.get(pc);
  if (!p) return -1;
  webrtc::DataChannelInit init;
  init.ordered = ordered != 0;
  if (max_retransmits >= 0) init.maxRetransmits = max_retransmits;
  auto r = p->pc->CreateDataChannelOrError(label ? label : "", &init);
  if (!r.ok()) {
    set_err(err, err_len, r.error().message());
    return -1;
  }
  auto dc = r.MoveValue();
  std::lock_guard<std::mutex> l(p->mu);
  int id = p->next_dc++;
  auto o = std::make_unique<DcObserver>(Emit{&w->e, pc}, id, dc);
  dc->RegisterObserver(o.get());
  p->dcs[id] = std::move(o);
  return id;
}

int rlw_dc_send(rlw_engine* w, int pc, int dc, const uint8_t* data, size_t len, int binary) {
  Pc* p = w->e.get(pc);
  if (!p) return -1;
  scoped_refptr<webrtc::DataChannelInterface> ch;
  {
    std::lock_guard<std::mutex> l(p->mu);
    auto it = p->dcs.find(dc);
    if (it == p->dcs.end()) return -1;
    ch = it->second->dc();
  }
  if (ch->state() != webrtc::DataChannelInterface::kOpen) return -1;
  webrtc::DataBuffer b(webrtc::CopyOnWriteBuffer(data, len), binary != 0);
  return ch->Send(b) ? 0 : -1;
}

char* rlw_pc_stats(rlw_engine* w, int pc) {
  Pc* p = w->e.get(pc);
  if (!p) return nullptr;
  auto obs = webrtc::make_ref_counted<StatsObs>();
  auto fut = obs->p.get_future();
  p->pc->GetStats(obs.get());
  return dup(fut.get());
}

void rlw_pc_close(rlw_engine* w, int pc) {
  Engine& e = w->e;
  std::unique_ptr<Pc> p;
  {
    std::lock_guard<std::mutex> l(e.mu);
    auto it = e.pcs.find(pc);
    if (it == e.pcs.end()) return;
    p = std::move(it->second);
    e.pcs.erase(it);
  }
  {
    std::lock_guard<std::mutex> l(p->mu);
    for (auto& [id, o] : p->dcs) o->dc()->UnregisterObserver();
    for (auto& [rid, r] : p->receivers) {
      auto t = r->track();
      auto it = p->sinks.find(rid);
      if (t && it != p->sinks.end())
        static_cast<webrtc::AudioTrackInterface*>(t.get())->RemoveSink(it->second.get());
    }
  }
  p->pc->Close();
}

void rlw_free(char* p) { free(p); }

}  // extern "C"
