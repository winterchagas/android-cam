package com.androidcam.app

import android.os.Build
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InterfaceAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.ArrayDeque
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

enum class ClientStreamKind { HEVC, H264, JPEG }

data class ClientDemand(val hevc: Int, val h264: Int, val jpeg: Int) {
    val total: Int get() = hevc + h264 + jpeg
}

class FramePacket(
    var data: ByteArray,
    private val pool: FrameBufferPool,
) {
    var length: Int = 0
    var isKeyFrame: Boolean = false
    var isConfig: Boolean = false
    private val refCount = AtomicInteger(1)

    fun resetForUse() {
        length = 0
        isKeyFrame = false
        isConfig = false
        refCount.set(1)
    }

    fun ensureCapacity(needed: Int) {
        if (data.size >= needed) return
        val newSize = maxOf(needed, data.size * 2)
        val grown = ByteArray(newSize)
        if (length > 0) System.arraycopy(data, 0, grown, 0, minOf(length, data.size))
        data = grown
    }

    fun retain(): FramePacket {
        refCount.incrementAndGet()
        return this
    }

    fun release() {
        if (refCount.decrementAndGet() == 0) {
            pool.recycle(this)
        }
    }
}

class FrameBufferPool(private val maxPoolSize: Int = 8) {
    private val pool = ConcurrentLinkedQueue<FramePacket>()
    private val count = AtomicInteger(0)

    fun acquire(minCapacity: Int): FramePacket {
        val reused = pool.poll()
        if (reused != null) {
            count.decrementAndGet()
            reused.resetForUse()
            if (reused.data.size < minCapacity) {
                reused.data = ByteArray(maxOf(minCapacity, 128 * 1024))
            }
            return reused
        }
        return FramePacket(ByteArray(maxOf(minCapacity, 128 * 1024)), this)
    }

    fun recycle(packet: FramePacket) {
        if (packet.data.size > 4 * 1024 * 1024) return
        if (count.incrementAndGet() <= maxPoolSize) {
            pool.offer(packet)
        } else {
            count.decrementAndGet()
        }
    }
}

class TcpStreamServer(
    private val port: Int,
    private val hevcAllowedProvider: () -> Boolean,
    private val onControl: (JSONObject) -> JSONObject,
    private val onClientsChanged: (ClientDemand) -> Unit,
    private val onKeyframeNeeded: () -> Unit,
    private val streamInfoProvider: () -> JSONObject,
) {
    private val running = AtomicBoolean(false)
    private val clients = CopyOnWriteArrayList<Client>()
    private var server: ServerSocket? = null
    private val acceptPool = Executors.newSingleThreadExecutor()
    private val ioPool = Executors.newCachedThreadPool()
    private val udpDiscovery = UdpDiscoveryResponder(
        isIdleProvider = { clients.isEmpty() },
        hevcAvailableProvider = hevcAllowedProvider,
    )

    fun start() {
        if (!running.compareAndSet(false, true)) return
        udpDiscovery.start()
        acceptPool.execute {
            try {
                val ss = ServerSocket(port)
                ss.reuseAddress = true
                server = ss
                Log.i(TAG, "TCP listening on $port")
                while (running.get()) {
                    val socket = try {
                        ss.accept()
                    } catch (_: Exception) {
                        break
                    }
                    ioPool.execute { handleClient(socket) }
                }
            } catch (e: Exception) {
                Log.e(TAG, "TCP server failed", e)
            }
        }
    }

    fun stop() {
        running.set(false)
        udpDiscovery.stop()
        try { server?.close() } catch (_: Exception) {}
        clients.forEach { it.close() }
        clients.clear()
        notifyClientCounts()
    }

    /**
     * Re-evaluates all connected clients' codec assignments (e.g., when user toggles H.265 <-> H.264).
     */
    fun renegotiateCodecs() {
        val hevcAllowed = hevcAllowedProvider()
        var changed = false
        for (c in clients) {
            if (!c.authed) continue
            val next = chooseCodec(c.capsHevc, c.capsH264, hevcAllowed)
            if (next != c.kind) {
                c.kind = next
                c.waitingForKeyframe = next != ClientStreamKind.JPEG
                changed = true
            }
        }
        if (changed) {
            notifyClientCounts()
            onKeyframeNeeded()
        }
    }

    fun broadcastPrepared(packet: FramePacket, kind: ClientStreamKind) {
        try {
            if (clients.isEmpty()) return
            for (client in clients) {
                if (!client.authed || client.kind != kind) continue
                client.offer(packet)
            }
        } finally {
            packet.release()
        }
    }

    fun broadcastJson(obj: JSONObject) {
        if (clients.isEmpty()) return
        val bytes = packJson(obj)
        for (client in clients) {
            if (!client.authed) continue
            client.writeControlBytes(bytes)
        }
    }

    private fun chooseCodec(capsHevc: Boolean, capsH264: Boolean, hevcAllowed: Boolean): ClientStreamKind = when {
        capsHevc && hevcAllowed -> ClientStreamKind.HEVC
        capsH264 -> ClientStreamKind.H264
        else -> ClientStreamKind.JPEG
    }

    private fun notifyClientCounts() {
        var hevc = 0
        var h264 = 0
        var jpeg = 0
        for (c in clients) {
            if (!c.authed) continue
            when (c.kind) {
                ClientStreamKind.HEVC -> hevc++
                ClientStreamKind.H264 -> h264++
                ClientStreamKind.JPEG -> jpeg++
            }
        }
        onClientsChanged(ClientDemand(hevc, h264, jpeg))
    }

    private fun handleClient(socket: Socket) {
        socket.tcpNoDelay = true
        try {
            socket.sendBufferSize = 512 * 1024
        } catch (_: Exception) {
        }
        val client = Client(socket)
        clients.add(client)
        try {
            val input = BufferedInputStream(socket.getInputStream(), 16 * 1024)
            while (running.get() && !socket.isClosed) {
                val msg = readPacket(input) ?: break
                if (msg.type != TYPE_JSON) continue
                val json = JSONObject(String(msg.payload, Charsets.UTF_8))
                val cmd = json.optString("cmd")
                if (cmd == "auth") {
                    val caps = json.optJSONArray("caps")
                    var capsHevc = false
                    var capsH264 = false
                    if (caps != null) {
                        for (i in 0 until caps.length()) {
                            val cap = caps.optString(i)
                            if (cap.equals("hevc", ignoreCase = true) || cap.equals("h265", ignoreCase = true)) {
                                capsHevc = true
                            } else if (cap.equals("h264", ignoreCase = true)) {
                                capsH264 = true
                            }
                        }
                    }
                    client.capsHevc = capsHevc
                    client.capsH264 = capsH264
                    client.kind = chooseCodec(capsHevc, capsH264, hevcAllowedProvider())
                    client.waitingForKeyframe = client.kind != ClientStreamKind.JPEG
                    client.authed = true
                    val codecName = when (client.kind) {
                        ClientStreamKind.HEVC -> "hevc"
                        ClientStreamKind.H264 -> "h264"
                        ClientStreamKind.JPEG -> "jpeg"
                    }
                    val reply = streamInfoProvider().apply {
                        put("ok", true)
                        put("codec", codecName)
                    }
                    client.writeControlBytes(packJson(reply))
                    notifyClientCounts()
                    if (client.kind != ClientStreamKind.JPEG) onKeyframeNeeded()
                    continue
                }
                val reply = onControl(json)
                client.writeControlBytes(packJson(reply))
            }
        } catch (e: Exception) {
            Log.i(TAG, "client dropped: ${e.message}")
        } finally {
            client.close()
            clients.remove(client)
            notifyClientCounts()
        }
    }

    private fun packJson(obj: JSONObject): ByteArray {
        val payload = obj.toString().toByteArray(Charsets.UTF_8)
        val out = ByteArray(HEADER_SIZE + payload.size)
        writeHeader(out, TYPE_JSON, payload.size, 0L)
        System.arraycopy(payload, 0, out, HEADER_SIZE, payload.size)
        return out
    }

    private fun readPacket(input: BufferedInputStream): Packet? {
        val header = ByteArray(HEADER_SIZE)
        if (!readFully(input, header)) return null
        if (header[0] != MAGIC_BYTES[0] || header[1] != MAGIC_BYTES[1] ||
            header[2] != MAGIC_BYTES[2] || header[3] != MAGIC_BYTES[3]
        ) {
            return null
        }
        val type = header[4]
        val size = readU32LE(header, 5)
        if (size < 0 || size > 8_000_000) return null
        val ts = readU64LE(header, 9)
        val payload = ByteArray(size)
        if (size > 0 && !readFully(input, payload)) return null
        return Packet(type, ts, payload)
    }

    private fun readFully(input: BufferedInputStream, dest: ByteArray): Boolean {
        var off = 0
        while (off < dest.size) {
            val n = input.read(dest, off, dest.size - off)
            if (n < 0) return false
            off += n
        }
        return true
    }

    private fun readU32LE(buf: ByteArray, offset: Int): Int {
        return (buf[offset].toInt() and 0xFF) or
            ((buf[offset + 1].toInt() and 0xFF) shl 8) or
            ((buf[offset + 2].toInt() and 0xFF) shl 16) or
            ((buf[offset + 3].toInt() and 0xFF) shl 24)
    }

    private fun readU64LE(buf: ByteArray, offset: Int): Long {
        var v = 0L
        for (i in 0 until 8) {
            v = v or ((buf[offset + i].toLong() and 0xFF) shl (8 * i))
        }
        return v
    }

    private inner class Client(private val socket: Socket) {
        @Volatile var authed = false
        @Volatile var capsHevc = false
        @Volatile var capsH264 = false
        @Volatile var kind = ClientStreamKind.JPEG
        @Volatile var waitingForKeyframe = false

        private val out = BufferedOutputStream(socket.getOutputStream(), 128 * 1024)
        private val writeLock = Any()
        private val queueLock = Any()
        private val queue = ArrayDeque<FramePacket>(6)
        private val sending = AtomicBoolean(false)
        @Volatile private var closed = false

        fun offer(packet: FramePacket) {
            if (closed) return
            var requestIdr = false
            synchronized(queueLock) {
                if (closed) return
                if (kind != ClientStreamKind.JPEG) {
                    if (waitingForKeyframe) {
                        if (!packet.isKeyFrame && !packet.isConfig) return
                        if (packet.isKeyFrame) waitingForKeyframe = false
                    }
                    if (queue.size >= MAX_VIDEO_QUEUE && !packet.isConfig) {
                        while (queue.isNotEmpty()) {
                            queue.removeFirst().release()
                        }
                        if (!packet.isKeyFrame) {
                            waitingForKeyframe = true
                            requestIdr = true
                            return
                        }
                    }
                    queue.addLast(packet.retain())
                } else {
                    while (queue.isNotEmpty()) {
                        queue.removeFirst().release()
                    }
                    queue.addLast(packet.retain())
                }
            }
            if (requestIdr) onKeyframeNeeded()
            if (sending.compareAndSet(false, true)) {
                ioPool.execute { drain() }
            }
        }

        fun writeControlBytes(bytes: ByteArray) {
            if (closed) return
            try {
                synchronized(writeLock) {
                    out.write(bytes)
                    out.flush()
                }
            } catch (_: Exception) {
                close()
            }
        }

        private fun drain() {
            try {
                while (!closed) {
                    val pkt = synchronized(queueLock) {
                        if (queue.isEmpty()) null else queue.removeFirst()
                    } ?: break
                    try {
                        synchronized(writeLock) {
                            out.write(pkt.data, 0, pkt.length)
                            out.flush()
                        }
                    } finally {
                        pkt.release()
                    }
                }
            } catch (_: Exception) {
                close()
                clients.remove(this)
                notifyClientCounts()
            } finally {
                sending.set(false)
                val hasMore = synchronized(queueLock) { !closed && queue.isNotEmpty() }
                if (hasMore && sending.compareAndSet(false, true)) {
                    ioPool.execute { drain() }
                }
            }
        }

        fun close() {
            closed = true
            synchronized(queueLock) {
                while (queue.isNotEmpty()) {
                    queue.removeFirst().release()
                }
            }
            try { socket.close() } catch (_: Exception) {}
        }
    }

    private data class Packet(val type: Byte, val timestampUs: Long, val payload: ByteArray)

    companion object {
        private const val TAG = "TcpStreamServer"
        private const val MAX_VIDEO_QUEUE = 4
    }
}

private class UdpDiscoveryResponder(
    private val isIdleProvider: () -> Boolean,
    private val hevcAvailableProvider: () -> Boolean,
) {
    private val running = AtomicBoolean(false)
    private var socket: DatagramSocket? = null
    private var thread: Thread? = null

    fun start() {
        if (!running.compareAndSet(false, true)) return
        thread = Thread({ runLoop() }, "UdpDiscovery").apply {
            isDaemon = true
            start()
        }
    }

    fun stop() {
        running.set(false)
        try { socket?.close() } catch (_: Exception) {}
        socket = null
    }

    private fun runLoop() {
        try {
            val ds = DatagramSocket(UDP_DISCOVERY_PORT).apply {
                broadcast = true
                reuseAddress = true
                soTimeout = 1500
            }
            socket = ds
            val codecs = JSONArray().apply {
                if (hevcAvailableProvider()) put("hevc")
                put("h264")
            }
            val replyPayload = JSONObject()
                .put("magic", "CAM1")
                .put("port", TCP_PORT)
                .put("name", Build.MODEL ?: "Android")
                .put("codecs", codecs)
                .toString()
                .toByteArray(Charsets.UTF_8)
            val rxBuf = ByteArray(128)
            val rxPacket = DatagramPacket(rxBuf, rxBuf.size)
            var lastBeaconMs = 0L

            while (running.get()) {
                try {
                    ds.receive(rxPacket)
                    val len = rxPacket.length
                    if (len >= 5 &&
                        rxBuf[0] == 'C'.code.toByte() &&
                        rxBuf[1] == 'A'.code.toByte() &&
                        rxBuf[2] == 'M'.code.toByte() &&
                        rxBuf[3] == '1'.code.toByte() &&
                        rxBuf[4] == '?'.code.toByte()
                    ) {
                        val reply = DatagramPacket(
                            replyPayload,
                            replyPayload.size,
                            rxPacket.address,
                            rxPacket.port,
                        )
                        ds.send(reply)
                    }
                } catch (_: SocketTimeoutException) {
                    val now = System.currentTimeMillis()
                    if (isIdleProvider() && now - lastBeaconMs >= 1500) {
                        lastBeaconMs = now
                        sendBeacons(ds, replyPayload)
                    }
                } catch (_: Exception) {
                    if (!running.get()) break
                }
            }
        } catch (e: Exception) {
            Log.w("UdpDiscovery", "discovery unavailable: ${e.message}")
        } finally {
            try { socket?.close() } catch (_: Exception) {}
        }
    }

    private fun sendBeacons(ds: DatagramSocket, payload: ByteArray) {
        try {
            val sent = HashSet<String>()
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return
            for (iface in ifaces) {
                if (!iface.isUp || iface.isLoopback) continue
                val addrs: List<InterfaceAddress> = iface.interfaceAddresses
                for (ia in addrs) {
                    val bcast = ia.broadcast ?: continue
                    val host = bcast.hostAddress ?: continue
                    if (sent.add(host)) {
                        try {
                            ds.send(DatagramPacket(payload, payload.size, bcast, UDP_DISCOVERY_PORT))
                        } catch (_: Exception) {}
                    }
                }
            }
            if (sent.isEmpty()) {
                try {
                    ds.send(
                        DatagramPacket(
                            payload,
                            payload.size,
                            InetAddress.getByName("255.255.255.255"),
                            UDP_DISCOVERY_PORT,
                        ),
                    )
                } catch (_: Exception) {}
            }
        } catch (_: Exception) {
        }
    }
}
