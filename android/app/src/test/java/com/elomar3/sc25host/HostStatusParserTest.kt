package com.elomar3.sc25host

import com.elomar3.sc25host.model.HostErrorCode
import com.elomar3.sc25host.model.HostStatusParser
import com.elomar3.sc25host.model.HostUiState
import com.elomar3.sc25host.model.ScanReason
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class HostStatusParserTest {

    @Test
    fun parsesAllStatusVariantsAccurately() {
        assertEquals(
            HostUiState.Scanning(ScanReason.INITIAL),
            HostStatusParser.parse("""{"state":"scanning","reason":"initial"}"""),
        )
        assertEquals(
            HostUiState.Scanning(ScanReason.WORLD_CLOSED),
            HostStatusParser.parse("""{"state":"scanning","reason":"world_closed"}"""),
        )
        assertEquals(
            HostUiState.Connecting(worldName = "Isla", hostName = "Omar"),
            HostStatusParser.parse("""{"state":"connecting","worldName":"Isla","hostName":"Omar"}"""),
        )
        assertEquals(
            HostUiState.Error(HostErrorCode.NO_INTERNET),
            HostStatusParser.parse("""{"state":"error","code":"no_internet"}"""),
        )
        assertEquals(
            HostUiState.Error(HostErrorCode.SERVICE_UNAVAILABLE),
            HostStatusParser.parse("""{"state":"error","code":"service_unavailable"}"""),
        )
        assertEquals(
            HostUiState.Error(HostErrorCode.WORLD_CLOSED),
            HostStatusParser.parse("""{"state":"error","code":"world_closed"}"""),
        )
        assertEquals(
            HostUiState.Error(HostErrorCode.UNKNOWN),
            HostStatusParser.parse("""{"state":"error","code":"unknown"}"""),
        )
        assertEquals(
            HostUiState.Idle,
            HostStatusParser.parse("""{"state":"stopped"}"""),
        )
    }

    @Test
    fun parsesActiveStateWithEscapedStringsAndNullablePassword() {
        val withNullPassword = HostStatusParser.parse(
            """{"state":"active","publicAddress":"160.34.220.57:41000","worldName":"Mi \"Mundo\"","hostName":"ElOmar3","players":2,"maxPlayers":8,"passwordRequired":true,"publicPassword":null,"gameVersion":"2.5.42.0","isPublic":false,"activePeers":1}""",
        ) as HostUiState.Active

        assertEquals("160.34.220.57:41000", withNullPassword.publicAddress)
        assertEquals("Mi \"Mundo\"", withNullPassword.worldName)
        assertEquals("ElOmar3", withNullPassword.hostName)
        assertEquals(2, withNullPassword.players)
        assertEquals(8, withNullPassword.maxPlayers)
        assertEquals(true, withNullPassword.passwordRequired)
        assertNull(withNullPassword.publicPassword)
        assertEquals("2.5.42.0", withNullPassword.gameVersion)
        assertEquals(false, withNullPassword.isPublic)
        assertEquals(1, withNullPassword.activePeers)

        val withPassword = HostStatusParser.parse(
            """{"state":"active","publicAddress":"160.34.220.57:41000","worldName":"Survival","hostName":"Omar","players":1,"maxPlayers":8,"passwordRequired":true,"publicPassword":"clave\"123\n","gameVersion":"2.5.42.0","isPublic":true,"activePeers":0}""",
        ) as HostUiState.Active

        assertEquals("clave\"123\n", withPassword.publicPassword)
        assertEquals(true, withPassword.isPublic)
    }

    @Test
    fun malformedJsonFallsBackToUnknownError() {
        assertEquals(
            HostUiState.Error(HostErrorCode.UNKNOWN),
            HostStatusParser.parse("{not-valid-json"),
        )
    }
}
