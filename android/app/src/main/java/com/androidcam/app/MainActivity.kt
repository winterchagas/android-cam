package com.androidcam.app

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.provider.Settings
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle

class MainActivity : ComponentActivity() {
    private var service: StreamService? = null
    private var bound = false
    private var previewSurface: Surface? = null
    private var previewViewRef: SurfaceView? = null
    private var previewBufferW by mutableIntStateOf(1280)
    private var previewBufferH by mutableIntStateOf(720)
    private var hasCameraPermission by mutableStateOf(false)
    private var userStopped = false

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            service = (binder as StreamService.LocalBinder).service()
            bound = true
            service?.streamer?.setPreviewSizeListener { w, h ->
                runOnUiThread {
                    previewBufferW = w
                    previewBufferH = h
                    previewViewRef?.holder?.setFixedSize(w, h)
                }
            }
            previewSurface?.takeIf { it.isValid }?.let {
                service?.streamer?.attachPreview(it)
            }
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            bound = false
            service = null
        }
    }

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { granted ->
        hasCameraPermission = granted[Manifest.permission.CAMERA] == true
        if (hasCameraPermission) startStreaming()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        hasCameraPermission = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED
        if (!hasCameraPermission) {
            val extra = mutableListOf(Manifest.permission.CAMERA)
            if (Build.VERSION.SDK_INT >= 33) extra += Manifest.permission.POST_NOTIFICATIONS
            permissionLauncher.launch(extra.toTypedArray())
        }

        setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                val state by StreamStore.state.collectAsStateWithLifecycle()
                CamScreen(
                    state = state,
                    hasCameraPermission = hasCameraPermission,
                    previewAspect = previewBufferW.toFloat() / maxOf(1, previewBufferH).toFloat(),
                    onSurfaceViewCreated = { view ->
                        previewViewRef = view
                        view.holder.setFixedSize(previewBufferW, previewBufferH)
                    },
                    onSurfaceAvailable = { surface ->
                        previewSurface = surface
                        service?.streamer?.attachPreview(surface)
                    },
                    onSurfaceDestroyed = {
                        previewSurface = null
                        service?.streamer?.detachPreview(waitForRelease = true)
                    },
                    onRequestPermission = {
                        val extra = mutableListOf(Manifest.permission.CAMERA)
                        if (Build.VERSION.SDK_INT >= 33) extra += Manifest.permission.POST_NOTIFICATIONS
                        permissionLauncher.launch(extra.toTypedArray())
                    },
                    onToggleStream = {
                        if (StreamStore.state.value.streaming) {
                            userStopped = true
                            stopStreaming()
                        } else {
                            userStopped = false
                            startStreaming()
                        }
                    },
                    onSwitchCamera = { service?.streamer?.switchCamera() },
                    onTorch = { service?.streamer?.setTorch(it) },
                    onZoom = { service?.streamer?.setZoom(it) },
                    onResolution = { service?.streamer?.setResolution(it) },
                    onFps = { service?.streamer?.setTargetFps(it) },
                    onToggleHevc = { service?.streamer?.setPreferHevc(it) },
                    onTogglePreview = { service?.streamer?.setPreviewEnabled(it) },
                    onOpenTether = { openTetherSettings() },
                )
            }
        }
    }

    override fun onStart() {
        super.onStart()
        if (userStopped) return
        if (!bound) {
            bindService(Intent(this, StreamService::class.java), connection, Context.BIND_AUTO_CREATE)
        }
        if (hasCameraPermission && !StreamStore.state.value.streaming) {
            startStreaming()
        }
    }

    override fun onStop() {
        unbindFromService()
        super.onStop()
    }

    private fun startStreaming() {
        if (!hasCameraPermission) return
        val intent = Intent(this, StreamService::class.java)
        ContextCompat.startForegroundService(this, intent)
        if (!bound) {
            bindService(intent, connection, Context.BIND_AUTO_CREATE)
        }
    }

    private fun stopStreaming() {
        service?.requestStop()
        unbindFromService()
        stopService(Intent(this, StreamService::class.java))
        StreamStore.update {
            it.copy(streaming = false, clients = 0, frameSize = "—", measuredFps = 0f, bitrateKbps = 0)
        }
    }

    private fun unbindFromService() {
        if (!bound) return
        try {
            service?.streamer?.setPreviewSizeListener(null)
            service?.streamer?.detachPreview(waitForRelease = false)
        } catch (_: Exception) {
        }
        try {
            unbindService(connection)
        } catch (_: Exception) {
        }
        bound = false
        service = null
    }

    private fun openTetherSettings() {
        val intents = listOf(
            Intent("android.settings.TETHER_SETTINGS"),
            Intent(Settings.ACTION_WIRELESS_SETTINGS),
        )
        for (intent in intents) {
            try {
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                startActivity(intent)
                return
            } catch (_: Exception) {
            }
        }
    }
}

@Composable
private fun CamScreen(
    state: StreamUiState,
    hasCameraPermission: Boolean,
    previewAspect: Float,
    onSurfaceViewCreated: (SurfaceView) -> Unit,
    onSurfaceAvailable: (Surface) -> Unit,
    onSurfaceDestroyed: () -> Unit,
    onRequestPermission: () -> Unit,
    onToggleStream: () -> Unit,
    onSwitchCamera: () -> Unit,
    onTorch: (Boolean) -> Unit,
    onZoom: (Float) -> Unit,
    onResolution: (Int) -> Unit,
    onFps: (Int) -> Unit,
    onToggleHevc: (Boolean) -> Unit,
    onTogglePreview: (Boolean) -> Unit,
    onOpenTether: () -> Unit,
) {
    val landscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    var controlsOnStart by remember { mutableIntStateOf(0) }
    val onStart = controlsOnStart == 0

    // Native hardware SurfaceView bypasses TextureView GPU composition copies completely
    val safeAspect = previewAspect.coerceIn(1.2f, 2.2f)
    val aspect = if (landscape) safeAspect else 1f / safeAspect

    Box(Modifier.fillMaxSize().background(Color(0xFF0B1220))) {
        if (state.streaming && state.previewEnabled) {
            AndroidView(
                modifier = Modifier
                    .align(Alignment.Center)
                    .then(
                        if (landscape) Modifier.fillMaxHeight().aspectRatio(aspect, matchHeightConstraintsFirst = true)
                        else Modifier.fillMaxWidth().aspectRatio(aspect),
                    ),
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        onSurfaceViewCreated(this)
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) {
                                onSurfaceAvailable(holder.surface)
                            }

                            override fun surfaceChanged(
                                holder: SurfaceHolder,
                                format: Int,
                                width: Int,
                                height: Int,
                            ) {
                                onSurfaceAvailable(holder.surface)
                            }

                            override fun surfaceDestroyed(holder: SurfaceHolder) {
                                onSurfaceDestroyed()
                            }
                        })
                    }
                },
            )
        } else {
            Box(Modifier.fillMaxSize().background(Color(0xFF0B1220)))
        }

        Column(
            modifier = Modifier
                .align(if (onStart) Alignment.CenterStart else Alignment.CenterEnd)
                .then(
                    if (landscape) Modifier.fillMaxHeight().width(280.dp)
                    else Modifier.fillMaxWidth(0.48f).fillMaxHeight(),
                )
                .clip(
                    if (onStart) {
                        RoundedCornerShape(topEnd = 20.dp, bottomEnd = 20.dp)
                    } else {
                        RoundedCornerShape(topStart = 20.dp, bottomStart = 20.dp)
                    },
                )
                .background(Color(0xCC0B1220))
                .padding(12.dp)
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("AndroidCam", style = MaterialTheme.typography.titleMedium, color = Color.White)
            Text(
                if (state.streaming) {
                    if (state.clients > 0) "Streaming · ${state.codecLabel}"
                    else "Standby (0% encode)"
                } else {
                    "Camera off"
                },
                color = Color(0xFF7DD3FC),
                fontSize = 14.sp,
            )
            val perfLine = if (state.clients > 0 && state.measuredFps > 0.5f) {
                "${state.frameSize} · ${"%.0f".format(state.measuredFps)} fps · ${"%.1f".format(state.bitrateKbps / 1000f)} Mbps"
            } else {
                "${state.frameSize} · ${state.targetFps} fps · clients ${state.clients}"
            }
            Text(perfLine, color = Color(0xFFCBD5E1), fontSize = 12.sp)

            if (state.error != null) {
                Text(state.error, color = Color(0xFFF87171), fontSize = 12.sp)
            }
            if (!hasCameraPermission) {
                Button(onClick = onRequestPermission, modifier = Modifier.fillMaxWidth()) {
                    Text("Grant camera")
                }
            } else {
                Button(onClick = onToggleStream, modifier = Modifier.fillMaxWidth()) {
                    Text(if (state.streaming) "Stop streaming" else "Start streaming")
                }
            }
            FilledTonalButton(onClick = onSwitchCamera, modifier = Modifier.fillMaxWidth()) {
                Text(if (state.lensFacingBack) "Switch to front" else "Switch to back")
            }
            val nextRes = when {
                state.height <= 720 -> 1080
                state.height <= 1080 -> 1440
                else -> 720
            }
            FilledTonalButton(
                onClick = { onResolution(nextRes) },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Resolution: ${state.height}p → ${nextRes}p")
            }
            FilledTonalButton(
                onClick = { onFps(if (state.targetFps >= 60) 30 else 60) },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Target FPS: ${state.targetFps} → ${if (state.targetFps >= 60) 30 else 60}")
            }
            if (state.hevcSupported) {
                FilledTonalButton(
                    onClick = { onToggleHevc(!state.preferHevc) },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(if (state.preferHevc) "Codec: H.265 → H.264" else "Codec: H.264 → H.265")
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Phone preview", color = Color.White, modifier = Modifier.weight(1f), fontSize = 13.sp)
                Switch(checked = state.previewEnabled, onCheckedChange = onTogglePreview)
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Torch", color = Color.White, modifier = Modifier.weight(1f), fontSize = 13.sp)
                Switch(checked = state.torch, onCheckedChange = onTorch)
            }
            Text("Zoom ${"%.1f".format(state.zoom)}×", color = Color(0xFFCBD5E1), fontSize = 12.sp)
            Slider(
                value = state.zoom.coerceIn(1f, state.maxZoom.coerceAtLeast(1f)),
                onValueChange = onZoom,
                valueRange = 1f..state.maxZoom.coerceAtLeast(1.01f),
            )
            FilledTonalButton(onClick = onOpenTether, modifier = Modifier.fillMaxWidth()) {
                Text("USB tethering")
            }
            FilledTonalButton(
                onClick = { controlsOnStart = if (onStart) 1 else 0 },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(if (onStart) "Move panel right" else "Move panel left")
            }
            Text(
                "USB tethering on, then AndroidCam.exe. In Zoom/Teams pick camera AndroidCam.",
                color = Color(0xFF64748B),
                fontSize = 11.sp,
            )
        }
    }
}
