use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::d3d11::D3D11VideoEngine;
use crate::mf_decoder::{self, DecodedMfFrame, MfVideoDecoder};
use crate::nvdec::{self, NvdecDecoder};
use crate::protocol::{
    self, VideoCodec, HEADER_SIZE, TYPE_H264, TYPE_HEVC, TYPE_JPEG, TYPE_JSON,
    VIDEO_SUBHEADER_SIZE,
};
use crate::vcam::UnityCaptureSender;
use crate::wic_jpeg::WicJpegDecoder;

#[derive(Debug, Clone)]
pub struct StreamStats {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub mbps: f64,
    pub frame_ms: f64,
    pub codec_label: String,
    pub vcam_live: bool,
    pub host: String,
}

#[derive(Debug, Clone)]
pub enum ClientEvent {
    Status(String),
    Stats(StreamStats),
    ControlInfo(String),
    Disconnected,
}

#[derive(Debug, Clone, Copy)]
pub struct DecoderCapabilities {
    pub hevc_mft: bool,
    pub nvdec_hevc: bool,
    pub nvdec_h264: bool,
}

impl DecoderCapabilities {
    pub fn probe() -> Self {
        let hevc_mft = mf_decoder::probe_hevc_mft_available();
        let (nvdec_hevc, nvdec_h264) = nvdec::probe_nvdec_caps();
        Self {
            hevc_mft,
            nvdec_hevc,
            nvdec_h264,
        }
    }

    pub fn supports_hevc(&self) -> bool {
        self.hevc_mft || self.nvdec_hevc
    }
}

enum ActiveVideoDecoder {
    Nvdec(NvdecDecoder),
    Mf(MfVideoDecoder),
}

impl ActiveVideoDecoder {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::Nvdec(d) => d.mode_label(),
            Self::Mf(d) => d.mode_label(),
        }
    }

    fn width(&self) -> u32 {
        match self {
            Self::Nvdec(d) => d.width(),
            Self::Mf(d) => d.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            Self::Nvdec(d) => d.height(),
            Self::Mf(d) => d.height(),
        }
    }
}

pub struct PhoneClient {
    gpu: Arc<D3D11VideoEngine>,
    caps: DecoderCapabilities,
    preview_visible: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    tx_stream: Arc<Mutex<Option<TcpStream>>>,
    worker: Option<JoinHandle<()>>,
    on_event: Arc<dyn Fn(ClientEvent) + Send + Sync>,
}

impl PhoneClient {
    pub fn new<F>(
        gpu: Arc<D3D11VideoEngine>,
        caps: DecoderCapabilities,
        preview_visible: Arc<AtomicBool>,
        on_event: F,
    ) -> Self
    where
        F: Fn(ClientEvent) + Send + Sync + 'static,
    {
        Self {
            gpu,
            caps,
            preview_visible,
            connected: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            tx_stream: Arc::new(Mutex::new(None)),
            worker: None,
            on_event: Arc::new(on_event),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn caps(&self) -> DecoderCapabilities {
        self.caps
    }

    pub fn start(&mut self, host: String, port: u16) {
        self.stop();
        self.stop_flag.store(false, Ordering::SeqCst);

        let gpu = self.gpu.clone();
        let caps = self.caps;
        let preview_visible = self.preview_visible.clone();
        let connected = self.connected.clone();
        let stop_flag = self.stop_flag.clone();
        let tx_stream = self.tx_stream.clone();
        let on_event = self.on_event.clone();

        self.worker = Some(std::thread::spawn(move || {
            run_stream_loop(
                host,
                port,
                gpu,
                caps,
                preview_visible,
                connected,
                stop_flag,
                tx_stream,
                on_event,
            );
        }));
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.tx_stream.lock() {
            if let Some(s) = g.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.connected.store(false, Ordering::SeqCst);
    }

    pub fn send_command(&self, json: &str) {
        if !self.is_connected() {
            return;
        }
        let pkt = protocol::pack_json(json);
        if let Ok(mut g) = self.tx_stream.lock() {
            if let Some(ref mut s) = *g {
                let _ = s.write_all(&pkt);
                let _ = s.flush();
            }
        }
    }
}

impl Drop for PhoneClient {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_stream_loop(
    host: String,
    port: u16,
    gpu: Arc<D3D11VideoEngine>,
    caps: DecoderCapabilities,
    preview_visible: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    tx_stream: Arc<Mutex<Option<TcpStream>>>,
    on_event: Arc<dyn Fn(ClientEvent) + Send + Sync>,
) {
    on_event(ClientEvent::Status(format!("Connecting to {}:{}…", host, port)));

    let addr_str = format!("{}:{}", host, port);
    let addr: SocketAddr = match addr_str.parse() {
        Ok(a) => a,
        Err(e) => {
            on_event(ClientEvent::Status(format!("Invalid host {}: {}", host, e)));
            return;
        }
    };

    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(s) => s,
        Err(_) => {
            on_event(ClientEvent::Status(format!("Could not connect to {}", host)));
            return;
        }
    };

    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));

    if let Ok(clone) = stream.try_clone() {
        if let Ok(mut g) = tx_stream.lock() {
            *g = Some(clone);
        }
    }

    connected.store(true, Ordering::SeqCst);
    on_event(ClientEvent::Status(format!("Connected to {}", host)));

    let auth_json = if caps.supports_hevc() {
        r#"{"cmd":"auth","caps":["hevc","h264","jpeg"]}"#
    } else {
        r#"{"cmd":"auth","caps":["h264","jpeg"]}"#
    };
    let hello = protocol::pack_json(auth_json);
    if let Ok(mut g) = tx_stream.lock() {
        if let Some(ref mut s) = *g {
            if s.write_all(&hello).is_err() || s.flush().is_err() {
                connected.store(false, Ordering::SeqCst);
                on_event(ClientEvent::Disconnected);
                return;
            }
        }
    }

    let mut vcam = UnityCaptureSender::new();
    let mut video_dec: Option<(VideoCodec, ActiveVideoDecoder)> = None;
    let mut wic: Option<WicJpegDecoder> = None;

    // Reusable zero-allocation receive buffer
    let mut hdr_buf = [0u8; HEADER_SIZE];
    let mut rx_buf = vec![0u8; 256 * 1024];

    let mut expected_seq: Option<u16> = None;
    let mut waiting_for_keyframe = true;
    let mut last_kf_req = Instant::now() - Duration::from_secs(10);

    let mut stats_start = Instant::now();
    let mut stats_frames: u32 = 0;
    let mut stats_bytes: u64 = 0;
    let mut stats_work_ms: f64 = 0.0;
    let mut first_stats_emitted = false;
    let mut cur_w: u32 = 0;
    let mut cur_h: u32 = 0;
    let mut last_vcam_live = false;
    let mut last_codec_label = String::from("H.265");

    while !stop_flag.load(Ordering::Relaxed) {
        if !read_exact_interruptible(&mut stream, &mut hdr_buf, &stop_flag) {
            break;
        }
        let Some(hdr) = protocol::parse_header(&hdr_buf) else {
            break;
        };
        if hdr.payload_size > rx_buf.len() {
            let new_len = hdr.payload_size.max(rx_buf.len() * 2);
            rx_buf.resize(new_len, 0);
        }
        if hdr.payload_size > 0
            && !read_exact_interruptible(&mut stream, &mut rx_buf[..hdr.payload_size], &stop_flag)
        {
            break;
        }

        match hdr.pkt_type {
            TYPE_HEVC | TYPE_H264 if hdr.payload_size > VIDEO_SUBHEADER_SIZE => {
                let codec = if hdr.pkt_type == TYPE_HEVC {
                    VideoCodec::Hevc
                } else {
                    VideoCodec::H264
                };
                let Some(sub) = protocol::parse_video_subheader(&rx_buf[..hdr.payload_size]) else {
                    continue;
                };

                // If codec switched mid-stream, drop old decoder cleanly
                if video_dec.as_ref().map_or(false, |(c, _)| *c != codec) {
                    video_dec = None;
                    expected_seq = None;
                    waiting_for_keyframe = true;
                }

                if !sub.is_config {
                    if let Some(exp) = expected_seq {
                        if sub.seq != exp && !sub.is_key_frame {
                            waiting_for_keyframe = true;
                            request_keyframe_throttled(&tx_stream, &mut last_kf_req);
                        }
                    }
                    expected_seq = Some(sub.seq.wrapping_add(1));
                    if waiting_for_keyframe {
                        if !sub.is_key_frame {
                            request_keyframe_throttled(&tx_stream, &mut last_kf_req);
                            continue;
                        }
                        waiting_for_keyframe = false;
                    }
                }

                if video_dec.is_none() {
                    if let Some(dec) = create_video_decoder(codec, caps, &gpu) {
                        video_dec = Some((codec, dec));
                    } else {
                        // If HEVC decoder unexpectedly failed, ask phone to switch to H.264
                        if codec == VideoCodec::Hevc {
                            send_raw_json(&tx_stream, r#"{"cmd":"codec","codec":"h264"}"#);
                        }
                        continue;
                    }
                }

                let nal = &rx_buf[VIDEO_SUBHEADER_SIZE..hdr.payload_size];
                let render_preview = preview_visible.load(Ordering::Relaxed);
                let t0 = Instant::now();
                let mut produced = 0usize;
                let mut vcam_sent = false;
                let rot = sub.rotation_degrees;

                if let Some((_, ref mut dec)) = video_dec {
                    match dec {
                        ActiveVideoDecoder::Nvdec(nv) => {
                            let (p, vs) = nv.decode_and_render(
                                nal,
                                hdr.timestamp_us,
                                rot,
                                render_preview,
                                &gpu,
                                Some(&mut vcam),
                            );
                            produced = p;
                            vcam_sent = vs;
                            if p > 0 {
                                let rot90 = rot == 90 || rot == 270;
                                cur_w = if rot90 { nv.height() } else { nv.width() };
                                cur_h = if rot90 { nv.width() } else { nv.height() };
                            }
                        }
                        ActiveVideoDecoder::Mf(mf) => {
                            let gpu_ref = &gpu;
                            let vcam_ref = &mut vcam;
                            produced = mf.decode(nal, hdr.timestamp_us, |frame| match frame {
                                DecodedMfFrame::Gpu {
                                    tex,
                                    subresource,
                                    crop_x,
                                    crop_y,
                                    crop_w,
                                    crop_h,
                                } => {
                                    let rot90 = rot == 90 || rot == 270;
                                    cur_w = if rot90 { crop_h } else { crop_w };
                                    cur_h = if rot90 { crop_w } else { crop_h };
                                    let (_, vs) = gpu_ref.process_nv12_gpu_texture(
                                        tex,
                                        subresource,
                                        crop_x,
                                        crop_y,
                                        crop_w,
                                        crop_h,
                                        rot,
                                        render_preview,
                                        Some(vcam_ref),
                                    );
                                    vcam_sent = vs;
                                }
                                DecodedMfFrame::CpuNv12 {
                                    y_ptr,
                                    y_stride,
                                    uv_ptr,
                                    uv_stride,
                                    width,
                                    height,
                                } => {
                                    let rot90 = rot == 90 || rot == 270;
                                    cur_w = if rot90 { height } else { width };
                                    cur_h = if rot90 { width } else { height };
                                    unsafe {
                                        vcam_sent = gpu_ref.process_nv12_cpu(
                                            y_ptr,
                                            y_stride,
                                            uv_ptr,
                                            uv_stride,
                                            width,
                                            height,
                                            rot,
                                            render_preview,
                                            Some(vcam_ref),
                                        );
                                    }
                                }
                            });
                        }
                    }
                    last_codec_label = dec.mode_label().to_string();
                }

                let work_ms = t0.elapsed().as_secs_f64() * 1000.0;
                if produced > 0 {
                    last_vcam_live = vcam_sent;
                    stats_frames += produced as u32;
                    stats_bytes += (hdr.payload_size + HEADER_SIZE) as u64;
                    stats_work_ms += work_ms;
                }
            }
            TYPE_JPEG if hdr.payload_size > 0 => {
                let dec = wic.get_or_insert_with(WicJpegDecoder::new);
                let t0 = Instant::now();
                if let Some((rgba, w, h)) = dec.decode_rgba(&rx_buf[..hdr.payload_size]) {
                    cur_w = w;
                    cur_h = h;
                    let render_preview = preview_visible.load(Ordering::Relaxed);
                    unsafe {
                        last_vcam_live = gpu.process_rgba_cpu(
                            rgba.as_ptr(),
                            (w * 4) as usize,
                            w,
                            h,
                            0,
                            render_preview,
                            Some(&mut vcam),
                        );
                    }
                    last_codec_label = "JPEG (WIC)".to_string();
                    stats_frames += 1;
                    stats_bytes += (hdr.payload_size + HEADER_SIZE) as u64;
                    stats_work_ms += t0.elapsed().as_secs_f64() * 1000.0;
                }
            }
            TYPE_JSON if hdr.payload_size > 0 => {
                if let Ok(text) = std::str::from_utf8(&rx_buf[..hdr.payload_size]) {
                    on_event(ClientEvent::ControlInfo(text.to_string()));
                    if protocol::json_get_str(text, "event") == Some("stream_info") {
                        if let (Some(nw), Some(nh)) = (
                            protocol::json_get_i32(text, "width"),
                            protocol::json_get_i32(text, "height"),
                        ) {
                            if let Some((_, ref mut dec)) = video_dec {
                                if nw > 0
                                    && nh > 0
                                    && (nw as u32 != dec.width() || nh as u32 != dec.height())
                                {
                                    if let ActiveVideoDecoder::Mf(mf) = dec {
                                        mf.flush();
                                    }
                                    waiting_for_keyframe = true;
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        let elapsed = stats_start.elapsed().as_secs_f64();
        let due = elapsed >= 0.5 || (!first_stats_emitted && stats_frames >= 5 && elapsed >= 0.02);
        if due && stats_frames > 0 {
            first_stats_emitted = true;
            let fps = stats_frames as f64 / elapsed;
            let mbps = (stats_bytes as f64 * 8.0) / elapsed / 1_000_000.0;
            let avg_ms = stats_work_ms / stats_frames as f64;
            stats_start = Instant::now();
            stats_frames = 0;
            stats_bytes = 0;
            stats_work_ms = 0.0;
            on_event(ClientEvent::Stats(StreamStats {
                width: cur_w,
                height: cur_h,
                fps,
                mbps,
                frame_ms: avg_ms,
                codec_label: last_codec_label.clone(),
                vcam_live: last_vcam_live,
                host: host.clone(),
            }));
        }
    }

    // Cleanup on disconnect
    connected.store(false, Ordering::SeqCst);
    if let Ok(mut g) = tx_stream.lock() {
        *g = None;
    }
    let bw = if cur_w > 0 { cur_w } else { 1280 };
    let bh = if cur_h > 0 { cur_h } else { 720 };
    vcam.write_black_frame(bw, bh);
    gpu.clear_preview();
    on_event(ClientEvent::Disconnected);
}

fn create_video_decoder(
    codec: VideoCodec,
    caps: DecoderCapabilities,
    gpu: &D3D11VideoEngine,
) -> Option<ActiveVideoDecoder> {
    let dxgi_mgr = if gpu.is_ready() && gpu.supports_nv12_srv {
        gpu.dxgi_manager()
    } else {
        None
    };

    match codec {
        VideoCodec::Hevc => {
            // Prefer NVIDIA NVDEC (zero-copy CUDA->D3D11 VRAM DMA, works without Store HEVC extension)
            if caps.nvdec_hevc {
                if let Some(nv) = NvdecDecoder::new(VideoCodec::Hevc, gpu.device()) {
                    return Some(ActiveVideoDecoder::Nvdec(nv));
                }
            }
            // Next: Windows Media Foundation HEVC MFT (Intel QuickSync / AMD VCN / Store extension)
            if caps.hevc_mft {
                if let Some(mf) = MfVideoDecoder::new(VideoCodec::Hevc, dxgi_mgr, 1920, 1080) {
                    return Some(ActiveVideoDecoder::Mf(mf));
                }
            }
            None
        }
        VideoCodec::H264 => {
            // Prefer inbox Media Foundation H.264 DXVA (works across NVIDIA/AMD/Intel + SW SIMD fallback)
            if let Some(mf) = MfVideoDecoder::new(VideoCodec::H264, dxgi_mgr, 1920, 1080) {
                return Some(ActiveVideoDecoder::Mf(mf));
            }
            if caps.nvdec_h264 {
                if let Some(nv) = NvdecDecoder::new(VideoCodec::H264, gpu.device()) {
                    return Some(ActiveVideoDecoder::Nvdec(nv));
                }
            }
            None
        }
    }
}

fn request_keyframe_throttled(tx: &Mutex<Option<TcpStream>>, last: &mut Instant) {
    if last.elapsed() < Duration::from_millis(500) {
        return;
    }
    *last = Instant::now();
    send_raw_json(tx, r#"{"cmd":"keyframe"}"#);
}

fn send_raw_json(tx: &Mutex<Option<TcpStream>>, json: &str) {
    let pkt = protocol::pack_json(json);
    if let Ok(mut g) = tx.lock() {
        if let Some(ref mut s) = *g {
            let _ = s.write_all(&pkt);
            let _ = s.flush();
        }
    }
}

fn read_exact_interruptible(
    stream: &mut TcpStream,
    dest: &mut [u8],
    stop_flag: &AtomicBool,
) -> bool {
    let mut off = 0usize;
    while off < dest.len() {
        if stop_flag.load(Ordering::Relaxed) {
            return false;
        }
        match stream.read(&mut dest[off..]) {
            Ok(0) => return false,
            Ok(n) => off += n,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return false,
        }
    }
    true
}
