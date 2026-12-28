package com.androidcam.app

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class StreamUiState(
    val streaming: Boolean = false,
    val mode: String = "—",
    val addresses: List<NetAddress> = emptyList(),
    val clients: Int = 0,
    val lensFacingBack: Boolean = true,
    val torch: Boolean = false,
    val zoom: Float = 1f,
    val maxZoom: Float = 1f,
    val height: Int = DEFAULT_HEIGHT,
    val targetFps: Int = DEFAULT_FPS,
    val measuredFps: Float = 0f,
    val bitrateKbps: Int = 0,
    val preferHevc: Boolean = true,
    val hevcSupported: Boolean = true,
    val codecLabel: String = "H.265 HW",
    val previewEnabled: Boolean = true,
    val frameSize: String = "—",
    val error: String? = null,
)

object StreamStore {
    private val _state = MutableStateFlow(StreamUiState())
    val state: StateFlow<StreamUiState> = _state.asStateFlow()

    fun update(block: (StreamUiState) -> StreamUiState) {
        _state.value = block(_state.value)
    }

    fun refreshNetwork() {
        update {
            it.copy(
                mode = NetworkInfo.connectionMode(),
                addresses = NetworkInfo.addresses(),
            )
        }
    }
}
