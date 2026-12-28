package com.androidcam.app

import android.media.MediaFormat

const val TCP_PORT = 4747
const val UDP_DISCOVERY_PORT = 4748
val MAGIC_BYTES = byteArrayOf('C'.code.toByte(), 'A'.code.toByte(), 'M'.code.toByte(), '1'.code.toByte())

const val HEADER_SIZE = 17
const val VIDEO_SUBHEADER_SIZE = 4

const val TYPE_JSON: Byte = 3
const val TYPE_JPEG: Byte = 4
const val TYPE_H264: Byte = 5
const val TYPE_HEVC: Byte = 6

const val VIDEO_FLAG_KEY_FRAME = 1
const val VIDEO_FLAG_CODEC_CONFIG = 2

const val DEFAULT_HEIGHT = 1080
const val DEFAULT_FPS = 60
const val JPEG_QUALITY = 80

enum class VideoCodec(
    val wireId: String,
    val mime: String,
    val packetType: Byte,
    val shortLabel: String,
) {
    H264("h264", MediaFormat.MIMETYPE_VIDEO_AVC, TYPE_H264, "H.264"),
    HEVC("hevc", MediaFormat.MIMETYPE_VIDEO_HEVC, TYPE_HEVC, "H.265"),
}

fun defaultBitrateFor(width: Int, height: Int, fps: Int, codec: VideoCodec = VideoCodec.H264): Int {
    val pixels = width.toLong() * height.toLong()
    val baseH264 = when {
        pixels >= 2560L * 1440L -> 14_000_000
        pixels >= 1920L * 1080L -> 10_000_000
        else -> 6_000_000
    }
    val fpsScaled = if (fps >= 50) (baseH264 * 13) / 10 else baseH264
    // HEVC delivers ~35% better compression efficiency: 80% bitrate yields BOTH lower wire traffic & higher PSNR
    return if (codec == VideoCodec.HEVC) (fpsScaled * 8) / 10 else fpsScaled
}

fun writeHeader(buf: ByteArray, type: Byte, payloadSize: Int, timestampUs: Long) {
    buf[0] = MAGIC_BYTES[0]
    buf[1] = MAGIC_BYTES[1]
    buf[2] = MAGIC_BYTES[2]
    buf[3] = MAGIC_BYTES[3]
    buf[4] = type
    buf[5] = (payloadSize and 0xFF).toByte()
    buf[6] = ((payloadSize ushr 8) and 0xFF).toByte()
    buf[7] = ((payloadSize ushr 16) and 0xFF).toByte()
    buf[8] = ((payloadSize ushr 24) and 0xFF).toByte()
    var v = timestampUs
    for (i in 0 until 8) {
        buf[9 + i] = (v and 0xFF).toByte()
        v = v ushr 8
    }
}

fun writeVideoSubheader(
    buf: ByteArray,
    offset: Int,
    isKeyFrame: Boolean,
    isConfig: Boolean,
    rotationDegrees: Int,
    seq: Int,
) {
    val rotQuarter = (((rotationDegrees % 360) + 360) % 360) / 90
    var flags = (rotQuarter and 0x3) shl 2
    if (isKeyFrame) flags = flags or VIDEO_FLAG_KEY_FRAME
    if (isConfig) flags = flags or VIDEO_FLAG_CODEC_CONFIG
    buf[offset] = flags.toByte()
    buf[offset + 1] = 0
    buf[offset + 2] = (seq and 0xFF).toByte()
    buf[offset + 3] = ((seq ushr 8) and 0xFF).toByte()
}
