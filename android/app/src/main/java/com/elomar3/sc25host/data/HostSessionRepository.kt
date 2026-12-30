package com.elomar3.sc25host.data

import com.elomar3.sc25host.model.HostUiState
import com.elomar3.sc25host.nativebridge.Sc25HostNative
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

object HostSessionRepository {
    private val _state = MutableStateFlow<HostUiState>(HostUiState.Idle)
    val state: StateFlow<HostUiState> = _state.asStateFlow()

    private val _activeLocalPort = MutableStateFlow(0)
    val activeLocalPort: StateFlow<Int> = _activeLocalPort.asStateFlow()

    fun updateState(next: HostUiState) {
        _state.value = next
    }

    fun updateActiveLocalPort(port: Int) {
        _activeLocalPort.value = if (port in 1..65535) port else 0
    }

    fun currentActiveAddress(): String? =
        (_state.value as? HostUiState.Active)?.publicAddress?.takeIf { it.isNotBlank() }

    fun setPublic(isPublic: Boolean): Boolean {
        if (!Sc25HostNative.ensureLoaded()) return false
        return Sc25HostNative.nativeSetPublic(isPublic)
    }

    fun setPublicPassword(password: String?): Boolean {
        if (!Sc25HostNative.ensureLoaded()) return false
        return Sc25HostNative.nativeSetPublicPassword(password)
    }
}
