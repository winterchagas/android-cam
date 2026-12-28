package com.androidcam.app

import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.YuvImage
import android.media.Image
import java.io.OutputStream

/**
 * High-performance YUV/NV21 utilities for the legacy JPEG fallback path.
 * Uses bulk ByteBuffer row copies, contiguous NV21 fast-path detection,
 * 32x32 cache-tiled rotation, and zero-copy packet output buffer reuse.
 */
object Yuv {
    private val rowScratch = ThreadLocal<ByteArray>()

    fun imageToNv21(image: Image, out: ByteArray): Int {
        val width = image.width
        val height = image.height
        val ySize = width * height
        val required = ySize + ySize / 2
        require(out.size >= required)

        val planes = image.planes
        val yPlane = planes[0]
        val uPlane = planes[1]
        val vPlane = planes[2]

        copyPlaneFast(yPlane, width, height, out, 0)

        val chromaH = height / 2
        val chromaW = width / 2
        val uBuf = uPlane.buffer.duplicate()
        val vBuf = vPlane.buffer.duplicate()
        val uRowStride = uPlane.rowStride
        val vRowStride = vPlane.rowStride
        val uPixelStride = uPlane.pixelStride
        val vPixelStride = vPlane.pixelStride

        // Fast path: most Android Camera2 HALs back U/V with interleaved NV21 memory
        // (pixelStride == 2, vBuf starts 1 byte before uBuf -> bulk copy entire VU rows!).
        if (vPixelStride == 2 && uPixelStride == 2 && vRowStride == uRowStride) {
            val vLim = vBuf.limit()
            val uLim = uBuf.limit()
            // Verify interleaving by checking first and last VU bytes match adjacent storage.
            val rowBytes = width
            val canBulkFull = vRowStride == width && vLim >= ySize / 2 - 1 && uLim >= ySize / 2 - 1 &&
                isInterleavedVu(vBuf, uBuf, minOf(vLim, uLim))
            if (canBulkFull) {
                vBuf.position(0)
                val copyLen = minOf(vLim, ySize / 2)
                vBuf.get(out, ySize, copyLen)
                if (copyLen < ySize / 2) {
                    out[ySize + ySize / 2 - 1] = uBuf.get(uLim - 1)
                }
                return required
            }
            if (isInterleavedVu(vBuf, uBuf, minOf(vLim, uLim))) {
                var dstOff = ySize
                for (row in 0 until chromaH) {
                    val srcPos = row * vRowStride
                    vBuf.position(srcPos)
                    val avail = vLim - srcPos
                    if (avail >= rowBytes) {
                        vBuf.get(out, dstOff, rowBytes)
                    } else {
                        if (avail > 0) vBuf.get(out, dstOff, avail)
                        // Final U byte sits 1 byte past end of vBuf
                        out[dstOff + rowBytes - 1] = uBuf.get(row * uRowStride + (chromaW - 1) * 2)
                    }
                    dstOff += rowBytes
                }
                return required
            }
        }

        // Fast bulk-row fallback: pull entire rows into reusable scratch array instead of
        // per-pixel ByteBuffer.get() JNI calls (10x fewer JNI transitions).
        val scratchNeeded = maxOf(uRowStride, vRowStride)
        var uRowBuf = rowScratch.get()
        if (uRowBuf == null || uRowBuf.size < scratchNeeded * 2) {
            uRowBuf = ByteArray(scratchNeeded * 2)
            rowScratch.set(uRowBuf)
        }
        val vOffBase = scratchNeeded
        var dstOff = ySize
        for (row in 0 until chromaH) {
            val uSrc = row * uRowStride
            val vSrc = row * vRowStride
            val uRead = minOf(uRowStride, uBuf.limit() - uSrc)
            val vRead = minOf(vRowStride, vBuf.limit() - vSrc)
            uBuf.position(uSrc)
            uBuf.get(uRowBuf, 0, uRead)
            vBuf.position(vSrc)
            vBuf.get(uRowBuf, vOffBase, vRead)

            var uIdx = 0
            var vIdx = vOffBase
            var col = 0
            while (col < chromaW) {
                out[dstOff++] = uRowBuf[vIdx]
                out[dstOff++] = uRowBuf[uIdx]
                uIdx += uPixelStride
                vIdx += vPixelStride
                col++
            }
        }
        return required
    }

    private fun isInterleavedVu(vBuf: java.nio.ByteBuffer, uBuf: java.nio.ByteBuffer, minLim: Int): Boolean {
        if (minLim < 4) return false
        // In NV21, vBuf[1] == uBuf[0] and vBuf[3] == uBuf[2] (vBuf is [V0, U0, V1, U1...], uBuf is [U0, V1, U1, V2...])
        return vBuf.get(1) == uBuf.get(0) &&
            vBuf.get(3) == uBuf.get(2) &&
            vBuf.get(minLim - 1) == uBuf.get(minLim - 2)
    }

    /**
     * Compresses NV21 directly into a FramePacket with HEADER_SIZE prefix already reserved,
     * eliminating ByteArrayOutputStream.toByteArray() and TcpStreamServer.pack() copies.
     */
    fun nv21ToJpegPacket(
        nv21: ByteArray,
        width: Int,
        height: Int,
        quality: Int,
        timestampUs: Long,
        pool: FrameBufferPool,
    ): FramePacket {
        val packet = pool.acquire(maxOf(64 * 1024, width * height / 4))
        val out = PacketOutputStream(packet, HEADER_SIZE)
        val yuv = YuvImage(nv21, ImageFormat.NV21, width, height, null)
        yuv.compressToJpeg(Rect(0, 0, width, height), quality, out)
        val payloadSize = out.writtenBytes
        writeHeader(packet.data, TYPE_JPEG, payloadSize, timestampUs)
        packet.length = HEADER_SIZE + payloadSize
        packet.isKeyFrame = true
        packet.isConfig = false
        return packet
    }

    /**
     * Cache-tiled clockwise rotation of an NV21 buffer (32x32 tiles avoid L1/L2 cache thrashing).
     */
    fun rotateNv21(
        src: ByteArray,
        width: Int,
        height: Int,
        rotationDegrees: Int,
        dst: ByteArray,
    ): Pair<Int, Int> {
        val rot = ((rotationDegrees % 360) + 360) % 360
        when (rot) {
            0 -> {
                if (src !== dst) System.arraycopy(src, 0, dst, 0, width * height * 3 / 2)
                return width to height
            }
            90 -> rotateNv21By90Tiled(src, width, height, dst)
            180 -> rotateNv21By180(src, width, height, dst)
            270 -> rotateNv21By270Tiled(src, width, height, dst)
            else -> {
                if (src !== dst) System.arraycopy(src, 0, dst, 0, width * height * 3 / 2)
                return width to height
            }
        }
        return if (rot == 90 || rot == 270) height to width else width to height
    }

    private fun rotateNv21By90Tiled(src: ByteArray, width: Int, height: Int, dst: ByteArray) {
        val tile = 16
        val ySize = width * height
        // dst has width=height, height=width; dst[x * height + (height - 1 - y)] = src[y * width + x]
        var by = 0
        while (by < height) {
            val yEnd = minOf(by + tile, height)
            var bx = 0
            while (bx < width) {
                val xEnd = minOf(bx + tile, width)
                for (y in by until yEnd) {
                    val srcRow = y * width
                    val dstCol = height - 1 - y
                    for (x in bx until xEnd) {
                        dst[x * height + dstCol] = src[srcRow + x]
                    }
                }
                bx += tile
            }
            by += tile
        }

        val uvH = height / 2
        val dstUvStride = height // (height / 2) * 2
        var uby = 0
        while (uby < uvH) {
            val yEnd = minOf(uby + 16, uvH)
            var ubx = 0
            while (ubx < width) {
                val xEnd = minOf(ubx + 32, width)
                for (y in uby until yEnd) {
                    val srcRow = ySize + y * width
                    val dstCol = (uvH - 1 - y) * 2
                    var x = ubx
                    while (x < xEnd) {
                        val d = ySize + (x ushr 1) * dstUvStride + dstCol
                        val s = srcRow + x
                        dst[d] = src[s]
                        dst[d + 1] = src[s + 1]
                        x += 2
                    }
                }
                ubx += 32
            }
            uby += 16
        }
    }

    private fun rotateNv21By270Tiled(src: ByteArray, width: Int, height: Int, dst: ByteArray) {
        val tile = 16
        val ySize = width * height
        var by = 0
        while (by < height) {
            val yEnd = minOf(by + tile, height)
            var bx = 0
            while (bx < width) {
                val xEnd = minOf(bx + tile, width)
                for (y in by until yEnd) {
                    val srcRow = y * width
                    for (x in bx until xEnd) {
                        dst[(width - 1 - x) * height + y] = src[srcRow + x]
                    }
                }
                bx += tile
            }
            by += tile
        }

        val uvH = height / 2
        val uvW = width / 2
        val dstUvStride = height
        var uby = 0
        while (uby < uvH) {
            val yEnd = minOf(uby + 16, uvH)
            var ubx = 0
            while (ubx < width) {
                val xEnd = minOf(ubx + 32, width)
                for (y in uby until yEnd) {
                    val srcRow = ySize + y * width
                    val dstCol = y * 2
                    var x = ubx
                    while (x < xEnd) {
                        val d = ySize + (uvW - 1 - (x ushr 1)) * dstUvStride + dstCol
                        val s = srcRow + x
                        dst[d] = src[s]
                        dst[d + 1] = src[s + 1]
                        x += 2
                    }
                }
                ubx += 32
            }
            uby += 16
        }
    }

    private fun rotateNv21By180(src: ByteArray, width: Int, height: Int, dst: ByteArray) {
        val ySize = width * height
        var d = ySize - 1
        for (s in 0 until ySize) {
            dst[d--] = src[s]
        }
        var s = ySize
        var ud = ySize + ySize / 2 - 2
        val end = ySize + ySize / 2
        while (s < end) {
            dst[ud] = src[s]
            dst[ud + 1] = src[s + 1]
            s += 2
            ud -= 2
        }
    }

    private fun copyPlaneFast(
        plane: Image.Plane,
        width: Int,
        height: Int,
        out: ByteArray,
        offset: Int,
    ) {
        val buffer = plane.buffer.duplicate()
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride
        if (pixelStride == 1 && rowStride == width) {
            buffer.position(0)
            buffer.get(out, offset, width * height)
            return
        }
        var dstOff = offset
        if (pixelStride == 1) {
            for (y in 0 until height) {
                buffer.position(y * rowStride)
                buffer.get(out, dstOff, width)
                dstOff += width
            }
            return
        }
        var row = rowScratch.get()
        if (row == null || row.size < rowStride) {
            row = ByteArray(rowStride)
            rowScratch.set(row)
        }
        for (y in 0 until height) {
            val srcPos = y * rowStride
            buffer.position(srcPos)
            buffer.get(row, 0, minOf(rowStride, buffer.limit() - srcPos))
            var i = 0
            while (i < width) {
                out[dstOff++] = row[i * pixelStride]
                i++
            }
        }
    }

    private class PacketOutputStream(
        private val packet: FramePacket,
        private val baseOffset: Int,
    ) : OutputStream() {
        var writtenBytes: Int = 0
            private set

        override fun write(b: Int) {
            packet.ensureCapacity(baseOffset + writtenBytes + 1)
            packet.data[baseOffset + writtenBytes] = b.toByte()
            writtenBytes++
        }

        override fun write(b: ByteArray, off: Int, len: Int) {
            if (len <= 0) return
            packet.ensureCapacity(baseOffset + writtenBytes + len)
            System.arraycopy(b, off, packet.data, baseOffset + writtenBytes, len)
            writtenBytes += len
        }
    }
}
