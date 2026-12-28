package com.androidcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Rect
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraConstrainedHighSpeedCaptureSession
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.hardware.display.DisplayManager
import android.media.ImageReader
import android.media.MediaCodec
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.util.Range
import android.util.Size
import android.view.Display
import android.view.OrientationEventListener
import android.view.Surface
import android.view.SurfaceHolder
import org.json.JSONObject
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.abs

/**
 * Direct Camera2 + Hardware MediaCodec zero-copy streaming pipeline supporting
 * H.265 (HEVC), H.264 (AVC), and optimized legacy JPEG fallback.
 */
class CameraStreamer(
    private val context: Context,
) {
    private val cameraManager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
    private val cameraThread = HandlerThread("Camera2Pipeline", android.os.Process.THREAD_PRIORITY_DISPLAY).apply {
        start()
    }
    private val cameraHandler = Handler(cameraThread.looper)
    private val cameraExecutor = Executor { cmd -> cameraHandler.post(cmd) }

    private val jpegThread = HandlerThread("JpegFallback").apply { start() }
    private val jpegHandler = Handler(jpegThread.looper)

    private val bufferPool = FrameBufferPool(maxPoolSize = 8)
    private val isShutdown = AtomicBoolean(false)

    private val hardwareHevcSupported: Boolean = VideoEncoder.hasHardwareEncoder(VideoCodec.HEVC)

    // Camera state (accessed strictly on cameraHandler)
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var activeCameraId: String? = null
    private var openingCameraId: String? = null
    private var sessionGeneration = 0
    private var configuredTargets: List<Surface> = emptyList()
    private var characteristics: CameraCharacteristics? = null
    private var sensorOrientation = 90
    private var activeArraySize: Rect? = null
    private var hasFlash = false
    private var minZoom = 1f
    private var maxZoom = 1f

    // Pipeline targets (accessed strictly on cameraHandler)
    private var encoder: VideoEncoder? = null
    private var imageReader: ImageReader? = null
    private var previewSurface: Surface? = null
    private var previewEnabled = true
    private var previewSizeCallback: ((Int, Int) -> Unit)? = null

    // Desired stream config
    @Volatile private var lensFacing = CameraCharacteristics.LENS_FACING_BACK
    @Volatile private var targetHeight = DEFAULT_HEIGHT
    @Volatile private var targetFps = DEFAULT_FPS
    @Volatile private var preferHevc = hardwareHevcSupported
    @Volatile private var hevcFailed = false
    @Volatile private var h264Failed = false
    @Volatile private var customBitrateBps = 0
    @Volatile private var torchEnabled = false
    @Volatile private var zoomRatio = 1f
    @Volatile private var captureWidth = 1920
    @Volatile private var captureHeight = 1080
    @Volatile private var activeFps = DEFAULT_FPS
    @Volatile private var activeCodec = if (hardwareHevcSupported) VideoCodec.HEVC else VideoCodec.H264
    @Volatile private var activeBitrateBps = defaultBitrateFor(1920, 1080, DEFAULT_FPS, activeCodec)
    @Volatile private var activeFpsRange: Range<Int>? = null
    @Volatile private var useHighSpeedSession = false
    @Volatile private var highSpeedFailed = false

    // Client demand
    @Volatile private var demand = ClientDemand(0, 0, 0)

    // Orientation tracking
    private var orientationListener: OrientationEventListener? = null
    @Volatile private var surfaceRotation = Surface.ROTATION_0
    @Volatile private var currentRotationDegrees = 0

    // Legacy JPEG fallback scratch buffers
    private val nv21Ref = AtomicReference<ByteArray?>(null)
    private val nv21RotRef = AtomicReference<ByteArray?>(null)
    private var lastJpegEmitNs = 0L

    private var tcp: TcpStreamServer? = null

    init {
        StreamStore.update {
            it.copy(
                hevcSupported = hardwareHevcSupported,
                preferHevc = preferHevc,
                codecLabel = if (preferHevc) "H.265 HW" else "H.264 HW",
            )
        }
    }

    fun setPreviewSizeListener(listener: ((Int, Int) -> Unit)?) {
        previewSizeCallback = listener
        val w = captureWidth
        val h = captureHeight
        if (w > 0 && h > 0) listener?.invoke(w, h)
    }

    fun attachPreview(surface: Surface) {
        if (isShutdown.get()) return
        cameraHandler.post {
            if (previewSurface === surface && captureSession != null) return@post
            previewSurface = surface
            reconfigurePipelineLocked()
        }
    }

    fun detachPreview(waitForRelease: Boolean = false) {
        if (isShutdown.get()) return
        val latch = if (waitForRelease) CountDownLatch(1) else null
        cameraHandler.post {
            try {
                if (previewSurface != null) {
                    previewSurface = null
                    reconfigurePipelineLocked()
                }
            } finally {
                latch?.countDown()
            }
        }
        if (latch != null) {
            try { latch.await(450, TimeUnit.MILLISECONDS) } catch (_: InterruptedException) {}
        }
    }

    fun setPreviewEnabled(enabled: Boolean) {
        if (isShutdown.get()) return
        cameraHandler.post {
            if (previewEnabled == enabled) return@post
            previewEnabled = enabled
            StreamStore.update { it.copy(previewEnabled = enabled) }
            reconfigurePipelineLocked()
        }
    }

    fun setPreferHevc(enabled: Boolean) {
        val next = enabled && hardwareHevcSupported && !hevcFailed
        cameraHandler.post {
            if (preferHevc == next) return@post
            preferHevc = next
            customBitrateBps = 0
            StreamStore.update {
                it.copy(
                    preferHevc = next,
                    codecLabel = if (next) "H.265 HW" else "H.264 HW",
                )
            }
            tcp?.renegotiateCodecs()
            stopEncoderAndReaderLocked()
            reconfigurePipelineLocked()
        }
    }

    fun startServers() {
        stopServers()
        tcp = TcpStreamServer(
            port = TCP_PORT,
            hevcAllowedProvider = { preferHevc && hardwareHevcSupported && !hevcFailed },
            onControl = { json -> handleControl(json) },
            onClientsChanged = { newDemand ->
                demand = newDemand
                StreamStore.update {
                    it.copy(
                        clients = newDemand.total,
                        measuredFps = if (newDemand.total == 0) 0f else it.measuredFps,
                        bitrateKbps = if (newDemand.total == 0) 0 else it.bitrateKbps,
                    )
                }
                cameraHandler.post { reconfigurePipelineLocked() }
            },
            onKeyframeNeeded = {
                cameraHandler.post { encoder?.requestSyncFrame() }
            },
            streamInfoProvider = { buildStreamInfoJson() },
        ).also { it.start() }
    }

    fun stopServers() {
        tcp?.stop()
        tcp = null
        demand = ClientDemand(0, 0, 0)
        StreamStore.update { it.copy(clients = 0, measuredFps = 0f, bitrateKbps = 0) }
    }

    fun startCamera() {
        startOrientationListener()
        surfaceRotation = readDisplayRotation()
        cameraHandler.post {
            hevcFailed = false
            h264Failed = false
            reconfigurePipelineLocked()
        }
    }

    fun stopCamera() {
        orientationListener?.disable()
        val latch = CountDownLatch(1)
        cameraHandler.post {
            try {
                closePipelineAndCameraLocked()
            } finally {
                latch.countDown()
            }
        }
        try { latch.await(800, TimeUnit.MILLISECONDS) } catch (_: InterruptedException) {}
    }

    fun shutdown() {
        if (!isShutdown.compareAndSet(false, true)) return
        stopServers()
        stopCamera()
        cameraThread.quitSafely()
        jpegThread.quitSafely()
    }

    fun switchCamera() {
        cameraHandler.post {
            lensFacing = if (lensFacing == CameraCharacteristics.LENS_FACING_BACK) {
                CameraCharacteristics.LENS_FACING_FRONT
            } else {
                CameraCharacteristics.LENS_FACING_BACK
            }
            torchEnabled = false
            zoomRatio = 1f
            highSpeedFailed = false
            StreamStore.update {
                it.copy(
                    lensFacingBack = lensFacing == CameraCharacteristics.LENS_FACING_BACK,
                    torch = false,
                    zoom = 1f,
                )
            }
            closePipelineAndCameraLocked()
            reconfigurePipelineLocked()
        }
    }

    fun setTorch(on: Boolean): Boolean {
        if (!hasFlash) return false
        torchEnabled = on
        StreamStore.update { it.copy(torch = on) }
        cameraHandler.post { applyRepeatingRequestLocked() }
        return true
    }

    fun setZoom(ratio: Float): Boolean {
        val clamped = ratio.coerceIn(minZoom, maxZoom)
        zoomRatio = clamped
        StreamStore.update { it.copy(zoom = clamped, maxZoom = maxZoom) }
        cameraHandler.post { applyRepeatingRequestLocked() }
        return true
    }

    fun setResolution(height: Int) {
        val normalized = when {
            height <= 720 -> 720
            height <= 1080 -> 1080
            else -> 1440
        }
        cameraHandler.post {
            if (targetHeight == normalized) return@post
            targetHeight = normalized
            highSpeedFailed = false
            customBitrateBps = 0
            StreamStore.update { it.copy(height = normalized) }
            stopEncoderAndReaderLocked()
            reconfigurePipelineLocked()
        }
    }

    fun setTargetFps(fps: Int) {
        val normalized = if (fps >= 50) 60 else 30
        cameraHandler.post {
            if (targetFps == normalized) return@post
            targetFps = normalized
            highSpeedFailed = false
            StreamStore.update { it.copy(targetFps = normalized) }
            stopEncoderAndReaderLocked()
            reconfigurePipelineLocked()
        }
    }

    fun setBitrate(bps: Int) {
        val clamped = bps.coerceIn(1_500_000, 30_000_000)
        cameraHandler.post {
            customBitrateBps = clamped
            activeBitrateBps = clamped
            encoder?.updateBitrate(clamped)
            tcp?.broadcastJson(buildStreamInfoJson())
        }
    }

    @SuppressLint("MissingPermission")
    private fun reconfigurePipelineLocked() {
        if (isShutdown.get()) return

        val curDemand = demand
        val wantPreview = previewEnabled && previewSurface != null && previewSurface?.isValid == true
        val wantHevc = curDemand.hevc > 0 && hardwareHevcSupported && !hevcFailed
        val wantH264 = (curDemand.h264 > 0 || (curDemand.hevc > 0 && !wantHevc)) && !h264Failed
        val wantVideoCodec: VideoCodec? = when {
            wantHevc -> VideoCodec.HEVC
            wantH264 -> VideoCodec.H264
            else -> null
        }
        val wantJpeg = curDemand.jpeg > 0 || ((curDemand.hevc + curDemand.h264) > 0 && wantVideoCodec == null)

        if (!wantPreview && wantVideoCodec == null && !wantJpeg) {
            closePipelineAndCameraLocked()
            return
        }

        val desiredCamId = findCameraId(lensFacing)
        if (desiredCamId == null) {
            StreamStore.update { it.copy(error = "No camera found") }
            return
        }

        if (cameraDevice == null || activeCameraId != desiredCamId) {
            // Avoid duplicate parallel openCamera calls while an open is already in flight
            if (openingCameraId == desiredCamId) return
            closePipelineAndCameraLocked()
            openingCameraId = desiredCamId
            loadCharacteristicsLocked(desiredCamId)
            try {
                cameraManager.openCamera(desiredCamId, object : CameraDevice.StateCallback() {
                    override fun onOpened(camera: CameraDevice) {
                        if (isShutdown.get() || openingCameraId != desiredCamId) {
                            camera.close()
                            return
                        }
                        openingCameraId = null
                        cameraDevice = camera
                        activeCameraId = desiredCamId
                        StreamStore.update { it.copy(error = null) }
                        reconfigurePipelineLocked()
                    }

                    override fun onDisconnected(camera: CameraDevice) {
                        camera.close()
                        if (openingCameraId == desiredCamId) openingCameraId = null
                        if (cameraDevice === camera) {
                            cameraDevice = null
                            captureSession = null
                            configuredTargets = emptyList()
                        }
                    }

                    override fun onError(camera: CameraDevice, error: Int) {
                        Log.e(TAG, "CameraDevice error=$error")
                        camera.close()
                        if (openingCameraId == desiredCamId) openingCameraId = null
                        if (cameraDevice === camera) {
                            cameraDevice = null
                            captureSession = null
                            configuredTargets = emptyList()
                        }
                        StreamStore.update { it.copy(error = "Camera error $error") }
                    }
                }, cameraHandler)
            } catch (e: Exception) {
                openingCameraId = null
                Log.e(TAG, "openCamera failed", e)
                StreamStore.update { it.copy(error = e.message) }
            }
            return
        }

        val cam = cameraDevice ?: return
        val chars = characteristics ?: return

        val chosenSize = pickCaptureSize(chars, targetHeight)
        val (chosenFpsRange, wantHighSpeed) = pickFpsConfig(chars, chosenSize, targetFps)
        val useHs = wantHighSpeed && !highSpeedFailed && !wantJpeg
        val effectiveFps = minOf(targetFps, chosenFpsRange?.upper ?: 30)
        val codecForRate = wantVideoCodec ?: (if (preferHevc) VideoCodec.HEVC else VideoCodec.H264)
        val bitrate = if (customBitrateBps > 0) {
            customBitrateBps
        } else {
            defaultBitrateFor(chosenSize.width, chosenSize.height, effectiveFps, codecForRate)
        }

        captureWidth = chosenSize.width
        captureHeight = chosenSize.height
        activeFps = effectiveFps
        activeCodec = codecForRate
        activeBitrateBps = bitrate
        activeFpsRange = chosenFpsRange
        useHighSpeedSession = useHs
        updateRotationDegrees()

        val sizeLabel = "${chosenSize.width}x${chosenSize.height}"
        StreamStore.update {
            it.copy(
                frameSize = sizeLabel,
                height = targetHeight,
                targetFps = targetFps,
                maxZoom = maxZoom,
                zoom = zoomRatio.coerceIn(minZoom, maxZoom),
                lensFacingBack = lensFacing == CameraCharacteristics.LENS_FACING_BACK,
                error = null,
            )
        }
        val chosenPreviewSize = if (useHs) chosenSize else pickPreviewSize(chars, chosenSize)
        previewSizeCallback?.invoke(chosenPreviewSize.width, chosenPreviewSize.height)

        // Manage zero-copy hardware video encoder (HEVC or H.264)
        if (wantVideoCodec != null) {
            val enc = encoder
            if (enc == null ||
                enc.videoCodec != wantVideoCodec ||
                enc.width != chosenSize.width ||
                enc.height != chosenSize.height ||
                enc.fps != effectiveFps
            ) {
                stopEncoderLocked()
                try {
                    val targetKind = if (wantVideoCodec == VideoCodec.HEVC) {
                        ClientStreamKind.HEVC
                    } else {
                        ClientStreamKind.H264
                    }
                    val newEnc = VideoEncoder(
                        videoCodec = wantVideoCodec,
                        width = chosenSize.width,
                        height = chosenSize.height,
                        fps = effectiveFps,
                        bitrateBps = bitrate,
                        rotationProvider = { currentRotationDegrees },
                        bufferPool = bufferPool,
                        onEncodedPacket = { pkt -> tcp?.broadcastPrepared(pkt, targetKind) },
                        onStats = { measuredFps, kbps ->
                            StreamStore.update {
                                it.copy(measuredFps = measuredFps, bitrateKbps = kbps)
                            }
                        },
                        onError = { err ->
                            Log.e(TAG, "Encoder(${wantVideoCodec.shortLabel}) error: $err")
                            cameraHandler.post {
                                if (wantVideoCodec == VideoCodec.HEVC) {
                                    hevcFailed = true
                                    preferHevc = false
                                    tcp?.renegotiateCodecs()
                                } else {
                                    h264Failed = true
                                }
                                stopEncoderLocked()
                                reconfigurePipelineLocked()
                            }
                        },
                    )
                    newEnc.start()
                    encoder = newEnc
                    StreamStore.update {
                        it.copy(
                            codecLabel = "${wantVideoCodec.shortLabel} ${if (newEnc.isHardware) "HW" else "SW"}",
                        )
                    }
                } catch (e: Exception) {
                    Log.e(TAG, "VideoEncoder(${wantVideoCodec.shortLabel}) init failed", e)
                    if (wantVideoCodec == VideoCodec.HEVC) {
                        hevcFailed = true
                        preferHevc = false
                        tcp?.renegotiateCodecs()
                    } else {
                        h264Failed = true
                    }
                    stopEncoderLocked()
                    reconfigurePipelineLocked()
                    return
                }
            }
        } else {
            stopEncoderLocked()
        }

        // Manage legacy JPEG ImageReader lifecycle
        if (wantJpeg) {
            val reader = imageReader
            if (reader == null || reader.width != chosenSize.width || reader.height != chosenSize.height) {
                stopImageReaderLocked()
                val newReader = ImageReader.newInstance(
                    chosenSize.width,
                    chosenSize.height,
                    ImageFormat.YUV_420_888,
                    2,
                )
                newReader.setOnImageAvailableListener({ r -> processLegacyJpegFrame(r) }, jpegHandler)
                imageReader = newReader
                if (wantVideoCodec == null) {
                    StreamStore.update { it.copy(codecLabel = "JPEG") }
                }
            }
        } else {
            stopImageReaderLocked()
        }

        val targets = ArrayList<Surface>(3)
        if (wantPreview) {
            previewSurface?.takeIf { it.isValid }?.let { targets.add(it) }
        }
        if (wantVideoCodec != null) {
            encoder?.inputSurface?.takeIf { it.isValid }?.let { targets.add(it) }
        }
        if (wantJpeg) {
            imageReader?.surface?.takeIf { it.isValid }?.let { targets.add(it) }
        }
        if (targets.isEmpty()) {
            closeSessionLocked()
            return
        }

        // Skip redundant session teardown if exact same surfaces and FPS mode are already configured
        val sameTargets = captureSession != null &&
            configuredTargets.size == targets.size &&
            configuredTargets.indices.all { configuredTargets[it] === targets[it] } &&
            ((captureSession is CameraConstrainedHighSpeedCaptureSession) == useHighSpeedSession)
        if (sameTargets) {
            applyRepeatingRequestLocked()
            encoder?.requestSyncFrame()
        } else {
            createCaptureSessionLocked(cam, targets)
        }
        tcp?.broadcastJson(buildStreamInfoJson())
    }

    @Suppress("DEPRECATION")
    private fun createCaptureSessionLocked(cam: CameraDevice, targets: List<Surface>) {
        closeSessionLocked()
        val gen = ++sessionGeneration
        val useHs = useHighSpeedSession && targets.size <= 2
        configuredTargets = targets.toList()
        val chars = characteristics
        val availRanges = chars?.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
            ?.joinToString(",") { "${it.lower}-${it.upper}" } ?: "none"
        Log.i(
            TAG,
            "Creating Camera2 session: cam=$activeCameraId size=${captureWidth}x$captureHeight " +
                "fpsRange=$activeFpsRange highSpeed=$useHs targets=${targets.size} avail=[$availRanges]",
        )

        val callback = object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(session: CameraCaptureSession) {
                if (isShutdown.get() || cameraDevice !== cam || gen != sessionGeneration) {
                    try { session.close() } catch (_: Exception) {}
                    return
                }
                captureSession = session
                applyRepeatingRequestLocked()
                encoder?.requestSyncFrame()
            }

            override fun onConfigureFailed(session: CameraCaptureSession) {
                if (gen != sessionGeneration) return
                configuredTargets = emptyList()
                if (useHs) {
                    Log.w(TAG, "High-speed session configure failed; retrying REGULAR session")
                    highSpeedFailed = true
                    useHighSpeedSession = false
                    reconfigurePipelineLocked()
                    return
                }
                Log.e(TAG, "CameraCaptureSession configure failed for ${targets.size} targets")
                StreamStore.update { it.copy(error = "Camera session config failed") }
            }
        }

        try {
            if (Build.VERSION.SDK_INT >= 28) {
                val configs = targets.map { OutputConfiguration(it) }
                val sessionType = if (useHs) {
                    SessionConfiguration.SESSION_HIGH_SPEED
                } else {
                    SessionConfiguration.SESSION_REGULAR
                }
                val sessionConfig = SessionConfiguration(
                    sessionType,
                    configs,
                    cameraExecutor,
                    callback,
                )
                // Critical for Samsung/Qualcomm 60fps: pass CONTROL_AE_TARGET_FPS_RANGE in
                // sessionParameters so the HAL selects the 60fps sensor mode during stream setup!
                buildSessionParameters(cam, chars)?.let { params ->
                    sessionConfig.sessionParameters = params
                }
                cam.createCaptureSession(sessionConfig)
            } else if (useHs) {
                cam.createConstrainedHighSpeedCaptureSession(targets, callback, cameraHandler)
            } else {
                cam.createCaptureSession(targets, callback, cameraHandler)
            }
        } catch (e: Exception) {
            Log.e(TAG, "createCaptureSession threw (hs=$useHs)", e)
            if (useHs) {
                highSpeedFailed = true
                useHighSpeedSession = false
                reconfigurePipelineLocked()
            } else {
                StreamStore.update { it.copy(error = e.message) }
            }
        }
    }

    private fun buildSessionParameters(cam: CameraDevice, chars: CameraCharacteristics?): CaptureRequest? {
        if (chars == null) return null
        return try {
            val template = if (encoder != null || imageReader != null) {
                CameraDevice.TEMPLATE_RECORD
            } else {
                CameraDevice.TEMPLATE_PREVIEW
            }
            val b = cam.createCaptureRequest(template)
            b.set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
            b.set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
            b.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
            activeFpsRange?.let { b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, it) }
            applyStabilization(b, chars)
            applyZoom(b)
            b.build()
        } catch (e: Exception) {
            Log.w(TAG, "buildSessionParameters skipped: ${e.message}")
            null
        }
    }

    private fun applyStabilization(builder: CaptureRequest.Builder, chars: CameraCharacteristics) {
        val oisModes = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_OPTICAL_STABILIZATION)
        val eisModes = chars.get(CameraCharacteristics.CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES)
        // Always prefer mechanical OIS (0 FPS penalty). Disable EIS at 60fps because EIS forces
        // 30fps on many Samsung/Qualcomm Camera2 HALs.
        if (oisModes != null && oisModes.contains(CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE_ON)) {
            builder.set(
                CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE,
                CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE_ON,
            )
            if (eisModes != null && eisModes.contains(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)) {
                builder.set(
                    CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE,
                    CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF,
                )
            }
        } else if (activeFps <= 30 && eisModes != null &&
            eisModes.contains(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_ON)
        ) {
            builder.set(
                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE,
                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_ON,
            )
        } else if (eisModes != null && eisModes.contains(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)) {
            builder.set(
                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE,
                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF,
            )
        }
    }

    private fun applyRepeatingRequestLocked() {
        val cam = cameraDevice ?: return
        val session = captureSession ?: return
        val chars = characteristics ?: return

        val wantPreview = previewEnabled && previewSurface != null && previewSurface?.isValid == true
        val encSurface = encoder?.inputSurface?.takeIf { it.isValid }
        val jpgSurface = imageReader?.surface?.takeIf { it.isValid }

        val template = if (encSurface != null || jpgSurface != null) {
            CameraDevice.TEMPLATE_RECORD
        } else {
            CameraDevice.TEMPLATE_PREVIEW
        }

        try {
            val builder = cam.createCaptureRequest(template)
            var added = 0
            if (wantPreview) {
                previewSurface?.takeIf { it.isValid }?.let { builder.addTarget(it); added++ }
            }
            if (encSurface != null) {
                builder.addTarget(encSurface)
                added++
            }
            if (jpgSurface != null) {
                builder.addTarget(jpgSurface)
                added++
            }
            if (added == 0) return

            builder.set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
            builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
            builder.set(CaptureRequest.CONTROL_AWB_MODE, CaptureRequest.CONTROL_AWB_MODE_AUTO)
            builder.set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)

            activeFpsRange?.let { range ->
                builder.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, range)
            }

            applyStabilization(builder, chars)

            val edgeModes = chars.get(CameraCharacteristics.EDGE_AVAILABLE_EDGE_MODES)
            if (edgeModes != null && edgeModes.contains(CaptureRequest.EDGE_MODE_FAST)) {
                builder.set(CaptureRequest.EDGE_MODE, CaptureRequest.EDGE_MODE_FAST)
            }
            val nrModes = chars.get(CameraCharacteristics.NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES)
            if (nrModes != null && nrModes.contains(CaptureRequest.NOISE_REDUCTION_MODE_FAST)) {
                builder.set(CaptureRequest.NOISE_REDUCTION_MODE, CaptureRequest.NOISE_REDUCTION_MODE_FAST)
            }

            if (hasFlash) {
                builder.set(
                    CaptureRequest.FLASH_MODE,
                    if (torchEnabled) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF,
                )
            }

            applyZoom(builder)
            val request = builder.build()
            if (session is CameraConstrainedHighSpeedCaptureSession) {
                val burst = session.createHighSpeedRequestList(request)
                session.setRepeatingBurst(burst, null, cameraHandler)
            } else {
                session.setRepeatingRequest(request, null, cameraHandler)
            }
        } catch (e: Exception) {
            Log.w(TAG, "setRepeatingRequest failed: ${e.message}")
        }
    }

    private fun applyZoom(builder: CaptureRequest.Builder) {
        val z = zoomRatio.coerceIn(minZoom, maxZoom)
        if (Build.VERSION.SDK_INT >= 30) {
            builder.set(CaptureRequest.CONTROL_ZOOM_RATIO, z)
            return
        }
        val active = activeArraySize ?: return
        if (z <= 1.001f) {
            builder.set(CaptureRequest.SCALER_CROP_REGION, active)
            return
        }
        val cropW = (active.width() / z).toInt().coerceAtLeast(16)
        val cropH = (active.height() / z).toInt().coerceAtLeast(16)
        val left = (active.width() - cropW) / 2
        val top = (active.height() - cropH) / 2
        builder.set(CaptureRequest.SCALER_CROP_REGION, Rect(left, top, left + cropW, top + cropH))
    }

    private fun processLegacyJpegFrame(reader: ImageReader) {
        val image = try {
            reader.acquireLatestImage()
        } catch (_: Exception) {
            null
        } ?: return

        try {
            if (demand.jpeg <= 0 && !h264Failed) return
            val minIntervalNs = 1_000_000_000L / maxOf(1, activeFps)
            val now = SystemClock.elapsedRealtimeNanos()
            if (now - lastJpegEmitNs < minIntervalNs) return
            lastJpegEmitNs = now

            val w = image.width
            val h = image.height
            if (w <= 0 || h <= 0) return
            val req = w * h * 3 / 2
            val nv21Buf = nv21Ref.updateAndGet { cur ->
                if (cur != null && cur.size == req) cur else ByteArray(req)
            }!!
            Yuv.imageToNv21(image, nv21Buf)

            val rot = currentRotationDegrees
            val jpegNv21: ByteArray
            val jpegW: Int
            val jpegH: Int
            if (rot == 0) {
                jpegNv21 = nv21Buf
                jpegW = w
                jpegH = h
            } else {
                val rotBuf = nv21RotRef.updateAndGet { cur ->
                    if (cur != null && cur.size == req) cur else ByteArray(req)
                }!!
                val oriented = Yuv.rotateNv21(nv21Buf, w, h, rot, rotBuf)
                jpegNv21 = rotBuf
                jpegW = oriented.first
                jpegH = oriented.second
            }
            val tsUs = image.timestamp / 1000L
            val packet = Yuv.nv21ToJpegPacket(jpegNv21, jpegW, jpegH, JPEG_QUALITY, tsUs, bufferPool)
            tcp?.broadcastPrepared(packet, ClientStreamKind.JPEG)
        } catch (e: Exception) {
            Log.w(TAG, "legacy JPEG error: ${e.message}")
        } finally {
            image.close()
        }
    }

    private fun loadCharacteristicsLocked(cameraId: String) {
        val chars = cameraManager.getCameraCharacteristics(cameraId)
        characteristics = chars
        sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
        activeArraySize = chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
        hasFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
        if (Build.VERSION.SDK_INT >= 30) {
            val zRange = chars.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)
            minZoom = zRange?.lower ?: 1f
            maxZoom = zRange?.upper ?: 1f
        } else {
            minZoom = 1f
            maxZoom = (chars.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1f).coerceAtLeast(1f)
        }
        updateRotationDegrees()
    }

    private fun findCameraId(facing: Int): String? {
        var fallback: String? = null
        for (id in cameraManager.cameraIdList) {
            val chars = cameraManager.getCameraCharacteristics(id)
            val lens = chars.get(CameraCharacteristics.LENS_FACING)
            if (fallback == null) fallback = id
            if (lens == facing) return id
        }
        return fallback
    }

    private fun pickCaptureSize(chars: CameraCharacteristics, desiredHeight: Int): Size {
        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            ?: return Size(1280, 720)
        val sizes = map.getOutputSizes(MediaCodec::class.java)
            ?: map.getOutputSizes(SurfaceHolder::class.java)
            ?: return Size(1280, 720)

        val desiredWidth = (desiredHeight * 16) / 9
        val aligned16x9 = sizes.filter { s ->
            s.width >= s.height &&
                s.width % 16 == 0 &&
                s.height % 8 == 0 &&
                abs(s.width.toDouble() / s.height.toDouble() - 16.0 / 9.0) < 0.06
        }
        val candidates = aligned16x9.ifEmpty {
            sizes.filter { it.width >= it.height && it.width % 16 == 0 && it.height % 8 == 0 }
        }.ifEmpty { sizes.toList() }

        return candidates.minByOrNull { s ->
            val hDiff = abs(s.height - desiredHeight)
            val wDiff = abs(s.width - desiredWidth)
            val overPenalty = if (s.height > desiredHeight + 16) 5000 else 0
            hDiff * 10 + wDiff + overPenalty
        } ?: Size(1280, 720)
    }

    private fun pickPreviewSize(chars: CameraCharacteristics, captureSize: Size): Size {
        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            ?: return Size(1280, 720)
        val sizes = map.getOutputSizes(SurfaceHolder::class.java) ?: return captureSize
        val targetAspect = captureSize.width.toDouble() / maxOf(1, captureSize.height).toDouble()
        val maxPreviewH = minOf(720, captureSize.height)
        val matchingAspect = sizes.filter {
            it.width >= it.height &&
                abs(it.width.toDouble() / maxOf(1, it.height) - targetAspect) < 0.05
        }
        val pool = matchingAspect.ifEmpty { sizes.toList() }
        return pool.minByOrNull { s ->
            val over = if (s.height > maxPreviewH) 2000 else 0
            abs(s.height - maxPreviewH) * 4 + over
        } ?: captureSize
    }

    private fun pickFpsConfig(
        chars: CameraCharacteristics,
        size: Size,
        desiredFps: Int,
    ): Pair<Range<Int>?, Boolean> {
        val ranges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)

        if (desiredFps >= 50) {
            // 1) Prefer fixed [60, 60] (or highest-floor >=60 range) in regular AE ranges.
            //    Do NOT clamp via getOutputMinFrameDuration: Samsung/Qualcomm HALs often report
            //    33.3ms there even when 60fps works natively via SessionConfiguration.sessionParameters.
            if (ranges != null && ranges.isNotEmpty()) {
                val at60 = ranges.filter { it.upper in 58..65 }
                if (at60.isNotEmpty()) {
                    // Strongly prefer fixed [60, 60] over variable [30, 60] so indoor lighting stays at 60fps
                    val picked = at60.maxByOrNull { it.lower * 100 - abs(it.upper - 60) }
                    return picked to false
                }
            }

            // 2) Fallback: check Camera2 High-Speed Video ranges (for devices that only expose 60fps in HS mode)
            if (map != null) {
                try {
                    val hsRanges = map.getHighSpeedVideoFpsRangesFor(size)
                    val hs60 = hsRanges?.filter { it.upper in 58..65 }
                    if (!hs60.isNullOrEmpty()) {
                        val picked = hs60.maxByOrNull { it.lower * 100 - abs(it.upper - 60) }
                        return picked to true
                    }
                } catch (_: Exception) {
                }
            }
        }

        if (ranges == null || ranges.isEmpty()) return null to false
        val cap = desiredFps.coerceAtMost(30)
        val withinCap = ranges.filter { it.upper <= cap + 2 }
        val pool = withinCap.ifEmpty { ranges.toList() }
        val picked = pool.minByOrNull { r ->
            abs(r.upper - cap) * 100 + abs(r.lower - cap) * 2
        }
        return picked to false
    }

    private fun closeSessionLocked() {
        sessionGeneration++
        configuredTargets = emptyList()
        val s = captureSession
        captureSession = null
        if (s != null) {
            try { s.stopRepeating() } catch (_: Exception) {}
            try { s.close() } catch (_: Exception) {}
        }
    }

    private fun stopEncoderLocked() {
        val enc = encoder
        encoder = null
        enc?.stop()
    }

    private fun stopImageReaderLocked() {
        val r = imageReader
        imageReader = null
        try { r?.close() } catch (_: Exception) {}
    }

    private fun stopEncoderAndReaderLocked() {
        closeSessionLocked()
        stopEncoderLocked()
        stopImageReaderLocked()
    }

    private fun closePipelineAndCameraLocked() {
        openingCameraId = null
        closeSessionLocked()
        stopEncoderLocked()
        stopImageReaderLocked()
        val cam = cameraDevice
        cameraDevice = null
        activeCameraId = null
        try { cam?.close() } catch (_: Exception) {}
    }

    private fun updateRotationDegrees() {
        val displayDeg = when (surfaceRotation) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> 270
            else -> 0
        }
        currentRotationDegrees = if (lensFacing == CameraCharacteristics.LENS_FACING_FRONT) {
            (sensorOrientation + displayDeg) % 360
        } else {
            (sensorOrientation - displayDeg + 360) % 360
        }
    }

    private fun readDisplayRotation(): Int {
        val dm = context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
        return dm.getDisplay(Display.DEFAULT_DISPLAY)?.rotation ?: Surface.ROTATION_0
    }

    private fun startOrientationListener() {
        if (orientationListener != null) {
            orientationListener?.enable()
            return
        }
        val listener = object : OrientationEventListener(context) {
            override fun onOrientationChanged(orientation: Int) {
                if (orientation == ORIENTATION_UNKNOWN) return
                val rotation = when (orientation) {
                    in 45..134 -> Surface.ROTATION_270
                    in 135..224 -> Surface.ROTATION_180
                    in 225..314 -> Surface.ROTATION_90
                    else -> Surface.ROTATION_0
                }
                if (rotation == surfaceRotation) return
                surfaceRotation = rotation
                updateRotationDegrees()
            }
        }
        orientationListener = listener
        if (listener.canDetectOrientation()) listener.enable()
    }

    private fun buildStreamInfoJson(): JSONObject = JSONObject()
        .put("event", "stream_info")
        .put("codec", if (h264Failed) "jpeg" else activeCodec.wireId)
        .put("width", captureWidth)
        .put("height", captureHeight)
        .put("fps", activeFps)
        .put("rotation", currentRotationDegrees)
        .put("bitrate", activeBitrateBps)
        .put("lens", if (lensFacing == CameraCharacteristics.LENS_FACING_BACK) "back" else "front")

    private fun handleControl(json: JSONObject): JSONObject {
        val cmd = json.optString("cmd")
        return try {
            when (cmd) {
                "switch_camera" -> {
                    switchCamera()
                    JSONObject().put("ok", true).put("cmd", cmd)
                }
                "torch" -> {
                    val on = json.optBoolean("on")
                    val ok = setTorch(on)
                    JSONObject().put("ok", ok).put("cmd", cmd)
                }
                "zoom" -> {
                    val ratio = json.optDouble("ratio", 1.0).toFloat()
                    val ok = setZoom(ratio)
                    JSONObject().put("ok", ok).put("cmd", cmd)
                }
                "resolution" -> {
                    val height = json.optInt("height", 1080)
                    setResolution(height)
                    JSONObject().put("ok", true).put("cmd", cmd)
                }
                "fps" -> {
                    val fps = json.optInt("fps", 60)
                    setTargetFps(fps)
                    JSONObject().put("ok", true).put("cmd", cmd)
                }
                "codec" -> {
                    val wanted = json.optString("codec", "hevc")
                    val useHevc = wanted.equals("hevc", true) || wanted.equals("h265", true)
                    setPreferHevc(useHevc)
                    JSONObject().put("ok", true).put("cmd", cmd).put("codec", if (useHevc && hardwareHevcSupported && !hevcFailed) "hevc" else "h264")
                }
                "bitrate" -> {
                    val bps = json.optInt("bps", defaultBitrateFor(captureWidth, captureHeight, activeFps, activeCodec))
                    setBitrate(bps)
                    JSONObject().put("ok", true).put("cmd", cmd)
                }
                "keyframe" -> {
                    cameraHandler.post { encoder?.requestSyncFrame() }
                    JSONObject().put("ok", true).put("cmd", cmd)
                }
                else -> JSONObject().put("ok", false).put("error", "unknown_cmd")
            }
        } catch (e: Exception) {
            JSONObject().put("ok", false).put("error", e.message ?: "control_failed")
        }
    }

    companion object {
        private const val TAG = "CameraStreamer"
    }
}
