# AndroidCam wire protocol (v2.1, backwards-compatible with v1 & v2)

TCP port **4747** (stream + control), UDP port **4748** (instant discovery). Little-endian. Every TCP message:

| Field | Size | Notes |
|------|------|--------|
| magic | 4 bytes | ASCII `CAM1` |
| type | uint8 | `3` = JSON, `4` = JPEG (legacy fallback), `5` = H.264 Annex-B, `6` = H.265 (HEVC) Annex-B |
| payload_size | uint32 | |
| timestamp_us | uint64 | |
| payload | payload_size bytes | |

## Capability negotiation

The Windows app probes local hardware decoders (Media Foundation HEVC MFT, NVIDIA NVDEC `nvcuvid.dll`, Media Foundation H.264 DXVA) and sends:
```json
{"cmd":"auth","caps":["hevc","h264","jpeg"]}
```
- When both phone and PC support hardware HEVC, streams **H.265 (`type = 6`)**.
- Otherwise negotiates **H.264 (`type = 5`)**, or **JPEG (`type = 4`)** for v1 clients.

## Video payload format (`type = 5` H.264 / `type = 6` HEVC)

| Offset | Size | Field |
|------|------|--------|
| 0 | 1 | `flags`: bit 0 = IDR keyframe, bit 1 = codec config (VPS/SPS/PPS), bits 2..3 = clockwise rotation quarter (`0=0°`, `1=90°`, `2=180°`, `3=270°`) |
| 1 | 1 | reserved (`0`) |
| 2 | 2 | `seq` (uint16 LE wrapping frame counter) |
| 4 | N | Raw Annex-B NAL units (`00 00 00 01 ...`); keyframes prepend VPS+SPS+PPS (HEVC) or SPS+PPS (H.264) |

## UDP discovery (port 4748)

PC sends ASCII `CAM1?` broadcast to port 4748; phone replies immediately with JSON `{"magic":"CAM1","port":4747,"name":"<model>","codecs":["hevc","h264"]}`.

## JSON commands (PC → Phone)

`switch_camera`, `torch`, `zoom`, `resolution` (`720`/`1080`/`1440`), `fps` (`30`/`60`), `codec` (`"hevc"`/`"h264"`), `bitrate`, `keyframe`.
