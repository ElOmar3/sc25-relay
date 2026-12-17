package com.elomar3.sc25host.model

import org.json.JSONException
import org.json.JSONObject

object HostStatusParser {
    fun parse(json: String): HostUiState {
        val obj = try {
            JSONObject(json)
        } catch (_: JSONException) {
            return HostUiState.Error(HostErrorCode.UNKNOWN)
        }

        return when (obj.optString("state")) {
            "scanning" -> {
                val reason = when (obj.optString("reason")) {
                    "world_closed" -> ScanReason.WORLD_CLOSED
                    else -> ScanReason.INITIAL
                }
                HostUiState.Scanning(reason = reason)
            }

            "connecting" -> HostUiState.Connecting(
                worldName = obj.optString("worldName", ""),
                hostName = obj.optString("hostName", ""),
            )

            "active" -> {
                val publicPassword = if (obj.isNull("publicPassword")) {
                    null
                } else {
                    obj.optString("publicPassword").takeIf { it.isNotEmpty() }
                }
                HostUiState.Active(
                    publicAddress = obj.optString("publicAddress", ""),
                    worldName = obj.optString("worldName", ""),
                    hostName = obj.optString("hostName", ""),
                    players = obj.optInt("players", 0),
                    maxPlayers = obj.optInt("maxPlayers", 0),
                    passwordRequired = obj.optBoolean("passwordRequired", false),
                    publicPassword = publicPassword,
                    gameVersion = obj.optString("gameVersion", ""),
                    isPublic = obj.optBoolean("isPublic", false),
                    activePeers = obj.optInt("activePeers", 0),
                )
            }

            "error" -> {
                val code = when (obj.optString("code")) {
                    "no_internet" -> HostErrorCode.NO_INTERNET
                    "service_unavailable" -> HostErrorCode.SERVICE_UNAVAILABLE
                    "world_closed" -> HostErrorCode.WORLD_CLOSED
                    else -> HostErrorCode.UNKNOWN
                }
                HostUiState.Error(code = code)
            }

            "stopped" -> HostUiState.Idle
            else -> HostUiState.Error(HostErrorCode.UNKNOWN)
        }
    }
}
