package com.elomar3.sc25host.model

enum class ScanReason {
    INITIAL,
    WORLD_CLOSED,
}

enum class HostErrorCode {
    NO_INTERNET,
    SERVICE_UNAVAILABLE,
    WORLD_CLOSED,
    UNKNOWN,
}

sealed interface HostUiState {
    data object Idle : HostUiState

    data class Scanning(
        val reason: ScanReason = ScanReason.INITIAL,
    ) : HostUiState

    data class Connecting(
        val worldName: String = "",
        val hostName: String = "",
    ) : HostUiState

    data class Active(
        val publicAddress: String,
        val worldName: String,
        val hostName: String,
        val players: Int,
        val maxPlayers: Int,
        val passwordRequired: Boolean,
        val publicPassword: String?,
        val gameVersion: String,
        val isPublic: Boolean,
        val activePeers: Int,
    ) : HostUiState

    data class Error(
        val code: HostErrorCode,
    ) : HostUiState
}
