package com.androidcam.app

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Hardware zero-copy H.265 (HEVC) / H.264 (AVC) encoder backed by MediaCodec Surface input.
 * Camera2 ISP writes frames directly into [inputSurface] via GraphicBuffer DMA
 * with zero CPU pixel touches and zero heap allocations per steady-state frame.
 */
class VideoEncoder(
    val videoCodec: VideoCodec,
    val width: Int,
    val height: Int,
    val fps: Int,
    val bitrateBps: Int,
    private val rotationProvider: () -> Int,
    private val bufferPool: FrameBufferPool,
    private val onEncodedPacket: (FramePacket) -> Unit,
    private val onStats: (fps: Float, kbps: Int) -> Unit,
    private val onError: (String) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private val codecLock = Any()
    private var codec: MediaCodec? = null
    private var handlerThread: HandlerThread? = null
    private var handler: Handler? = null
    private var inputSurfaceInternal: Surface? = null
    private var codecConfig: ByteArray? = null
    private val seq = AtomicInteger(0)

    @Volatile var codecName: String = videoCodec.shortLabel
        private set
    @Volatile var isHardware: Boolean = true
        private set

    private var statsWindowStartNs = 0L
    private var statsFrames = 0
    private var statsBytes = 0L

    val inputSurface: Surface?
        get() = inputSurfaceInternal

    fun start(): Surface {
        val thread = HandlerThread("VideoEncoder", android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY).apply {
            start()
        }
        handlerThread = thread
        val h = Handler(thread.looper)
        handler = h

        val (selectedName, hw) = selectEncoder(videoCodec)
        codecName = selectedName ?: videoCodec.mime
        isHardware = hw

        val mc = if (selectedName != null) {
            MediaCodec.createByCodecName(selectedName)
        } else {
            MediaCodec.createEncoderByType(videoCodec.mime)
        }
        codec = mc

        configureWithFallback(mc)

        val surface = mc.createInputSurface()
        inputSurfaceInternal = surface

        mc.setCallback(object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
                // Surface input mode does not use input buffers.
            }

            override fun onOutputBufferAvailable(
                codec: MediaCodec,
                index: Int,
                info: MediaCodec.BufferInfo,
            ) {
                synchronized(codecLock) {
                    if (!running.get() || this@VideoEncoder.codec !== codec) {
                        try { codec.releaseOutputBuffer(index, false) } catch (_: Exception) {}
                        return
                    }
                    try {
                        handleOutput(codec, index, info)
                    } catch (e: Exception) {
                        Log.w(TAG, "output error: ${e.message}")
                    } finally {
                        try { codec.releaseOutputBuffer(index, false) } catch (_: Exception) {}
                    }
                }
            }

            override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
                Log.e(TAG, "MediaCodec error: ${e.diagnosticInfo}", e)
                if (running.get()) onError(e.message ?: "encoder_error")
            }

            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
                extractCsdFromFormat(format)
            }
        }, h)

        running.set(true)
        statsWindowStartNs = SystemClock.elapsedRealtimeNanos()
        mc.start()
        Log.i(TAG, "Started VideoEncoder(${videoCodec.shortLabel}): $codecName (hw=$isHardware) ${width}x$height @ ${fps}fps ${bitrateBps / 1000}kbps")
        return surface
    }

    fun requestSyncFrame() {
        val mc = codec ?: return
        if (!running.get()) return
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            mc.setParameters(params)
        } catch (e: Exception) {
            Log.w(TAG, "requestSyncFrame failed: ${e.message}")
        }
    }

    fun updateBitrate(newBitrateBps: Int) {
        val mc = codec ?: return
        if (!running.get()) return
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, newBitrateBps)
            }
            mc.setParameters(params)
        } catch (e: Exception) {
            Log.w(TAG, "updateBitrate failed: ${e.message}")
        }
    }

    fun stop() {
        if (!running.getAndSet(false)) {
            releaseResources()
            return
        }
        releaseResources()
    }

    private fun releaseResources() {
        synchronized(codecLock) {
            val mc = codec
            codec = null
            try { mc?.stop() } catch (_: Exception) {}
            try { mc?.release() } catch (_: Exception) {}
            try { inputSurfaceInternal?.release() } catch (_: Exception) {}
            inputSurfaceInternal = null
            codecConfig = null
        }
        try { handlerThread?.quitSafely() } catch (_: Exception) {}
        handlerThread = null
        handler = null
    }

    private fun handleOutput(mc: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
        if (info.size <= 0) return
        val buf = mc.getOutputBuffer(index) ?: return
        buf.position(info.offset)
        buf.limit(info.offset + info.size)

        val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
        val isKeyFrame = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0

        if (isConfig) {
            val csd = ByteArray(info.size)
            buf.get(csd)
            codecConfig = csd
            emitPacket(
                csd = null,
                nalBuf = null,
                nalBytes = csd,
                nalSize = csd.size,
                isKeyFrame = false,
                isConfig = true,
                timestampUs = info.presentationTimeUs,
            )
            return
        }

        val csdToPrepend = if (isKeyFrame && !startsWithParameterSet(buf, info.offset, info.size)) {
            codecConfig
        } else {
            null
        }

        emitPacket(
            csd = csdToPrepend,
            nalBuf = buf,
            nalBytes = null,
            nalSize = info.size,
            isKeyFrame = isKeyFrame,
            isConfig = false,
            timestampUs = info.presentationTimeUs,
        )

        statsFrames++
        statsBytes += info.size + (csdToPrepend?.size ?: 0)
        val now = SystemClock.elapsedRealtimeNanos()
        val elapsedNs = now - statsWindowStartNs
        if (elapsedNs >= 1_000_000_000L) {
            val measuredFps = statsFrames * 1_000_000_000f / elapsedNs
            val kbps = ((statsBytes * 8L * 1_000_000_000L) / elapsedNs / 1000L).toInt()
            statsWindowStartNs = now
            statsFrames = 0
            statsBytes = 0
            onStats(measuredFps, kbps)
        }
    }

    private fun emitPacket(
        csd: ByteArray?,
        nalBuf: ByteBuffer?,
        nalBytes: ByteArray?,
        nalSize: Int,
        isKeyFrame: Boolean,
        isConfig: Boolean,
        timestampUs: Long,
    ) {
        val csdLen = csd?.size ?: 0
        val payloadSize = VIDEO_SUBHEADER_SIZE + csdLen + nalSize
        val totalLen = HEADER_SIZE + payloadSize
        val packet = bufferPool.acquire(totalLen)
        val data = packet.data

        writeHeader(data, videoCodec.packetType, payloadSize, timestampUs)
        writeVideoSubheader(
            buf = data,
            offset = HEADER_SIZE,
            isKeyFrame = isKeyFrame,
            isConfig = isConfig,
            rotationDegrees = rotationProvider(),
            seq = seq.getAndIncrement(),
        )

        var pos = HEADER_SIZE + VIDEO_SUBHEADER_SIZE
        if (csd != null && csdLen > 0) {
            System.arraycopy(csd, 0, data, pos, csdLen)
            pos += csdLen
        }
        if (nalBuf != null) {
            nalBuf.get(data, pos, nalSize)
        } else if (nalBytes != null) {
            System.arraycopy(nalBytes, 0, data, pos, nalSize)
        }

        packet.length = totalLen
        packet.isKeyFrame = isKeyFrame
        packet.isConfig = isConfig
        onEncodedPacket(packet)
    }

    private fun extractCsdFromFormat(format: MediaFormat) {
        val csd0 = format.getByteBuffer("csd-0")
        val csd1 = format.getByteBuffer("csd-1")
        if (csd0 == null && csd1 == null) return
        val len0 = csd0?.remaining() ?: 0
        val len1 = csd1?.remaining() ?: 0
        if (len0 + len1 <= 0) return
        val combined = ByteArray(len0 + len1)
        if (csd0 != null) {
            val dup = csd0.duplicate()
            dup.get(combined, 0, len0)
        }
        if (csd1 != null) {
            val dup = csd1.duplicate()
            dup.get(combined, len0, len1)
        }
        codecConfig = combined
    }

    private fun startsWithParameterSet(buf: ByteBuffer, offset: Int, size: Int): Boolean {
        val limit = minOf(size, 32)
        var i = 0
        while (i + 4 < limit) {
            val b0 = buf.get(offset + i).toInt()
            val b1 = buf.get(offset + i + 1).toInt()
            val b2 = buf.get(offset + i + 2).toInt()
            var nalByteIdx = -1
            if (b0 == 0 && b1 == 0) {
                if (b2 == 1 && i + 3 < limit) {
                    nalByteIdx = offset + i + 3
                } else if (b2 == 0 && i + 4 < limit && buf.get(offset + i + 3).toInt() == 1) {
                    nalByteIdx = offset + i + 4
                }
            }
            if (nalByteIdx >= 0) {
                val nalByte = buf.get(nalByteIdx).toInt() and 0xFF
                if (videoCodec == VideoCodec.HEVC) {
                    val nalType = (nalByte ushr 1) and 0x3F
                    if (nalType == 32 || nalType == 33) return true // VPS or SPS
                } else {
                    val nalType = nalByte and 0x1F
                    if (nalType == 7) return true // H.264 SPS
                }
            }
            i++
        }
        return false
    }

    private fun configureWithFallback(mc: MediaCodec) {
        val attempts = listOf(
            { buildFormat(includeProfile = true, includeLowLatency = true, includeVbr = true) },
            { buildFormat(includeProfile = false, includeLowLatency = true, includeVbr = true) },
            { buildFormat(includeProfile = false, includeLowLatency = true, includeVbr = false) },
            { buildFormat(includeProfile = false, includeLowLatency = false, includeVbr = false) },
        )
        var lastError: Exception? = null
        for ((idx, factory) in attempts.withIndex()) {
            try {
                mc.configure(factory(), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                Log.i(TAG, "MediaCodec(${videoCodec.shortLabel}) configured at tier ${idx + 1}")
                return
            } catch (e: Exception) {
                lastError = e
                Log.w(TAG, "MediaCodec(${videoCodec.shortLabel}) tier ${idx + 1} failed: ${e.message}")
                try { mc.reset() } catch (_: Exception) {}
            }
        }
        throw lastError ?: IllegalStateException("Unable to configure ${videoCodec.shortLabel} encoder")
    }

    private fun buildFormat(
        includeProfile: Boolean,
        includeLowLatency: Boolean,
        includeVbr: Boolean,
    ): MediaFormat {
        val fmt = MediaFormat.createVideoFormat(videoCodec.mime, width, height)
        fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, fps)
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)

        if (includeVbr) {
            fmt.setInteger(
                MediaFormat.KEY_BITRATE_MODE,
                MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR,
            )
        }
        if (includeProfile) {
            if (videoCodec == VideoCodec.HEVC) {
                fmt.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.HEVCProfileMain)
                val level = when {
                    width > 1920 -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel5
                    width >= 1920 && fps >= 50 -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41
                    else -> MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel4
                }
                fmt.setInteger(MediaFormat.KEY_LEVEL, level)
            } else {
                fmt.setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh)
                val level = when {
                    width > 1920 -> MediaCodecInfo.CodecProfileLevel.AVCLevel51
                    width >= 1920 && fps >= 50 -> MediaCodecInfo.CodecProfileLevel.AVCLevel42
                    else -> MediaCodecInfo.CodecProfileLevel.AVCLevel41
                }
                fmt.setInteger(MediaFormat.KEY_LEVEL, level)
            }
        }
        if (includeLowLatency) {
            fmt.setInteger(MediaFormat.KEY_PRIORITY, 0)
            fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
            fmt.setInteger(MediaFormat.KEY_LATENCY, 1)
            if (Build.VERSION.SDK_INT >= 29) {
                fmt.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                fmt.setInteger(MediaFormat.KEY_PREPEND_HEADER_TO_SYNC_FRAMES, 1)
            }
            if (Build.VERSION.SDK_INT >= 30) {
                fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
        }
        return fmt
    }

    companion object {
        private const val TAG = "VideoEncoder"

        fun hasHardwareEncoder(codec: VideoCodec): Boolean {
            val (_, hw) = selectEncoder(codec)
            return hw
        }

        fun selectEncoder(codec: VideoCodec): Pair<String?, Boolean> {
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            var swFallback: String? = null
            for (info in list) {
                if (!info.isEncoder) continue
                val supports = info.supportedTypes.any { it.equals(codec.mime, true) }
                if (!supports) continue
                val name = info.name
                val isHw = if (Build.VERSION.SDK_INT >= 29) {
                    info.isHardwareAccelerated && !info.isSoftwareOnly
                } else {
                    !name.startsWith("OMX.google.", true) &&
                        !name.startsWith("c2.android.", true) &&
                        !name.contains(".sw.", true)
                }
                if (isHw) return name to true
                if (swFallback == null) swFallback = name
            }
            return swFallback to false
        }
    }
}
