package com.elomar3.sc25host

import com.elomar3.sc25host.ui.i18n.AppLanguage
import com.elomar3.sc25host.ui.i18n.AppStrings
import org.junit.Assert.assertFalse
import org.junit.Test

class AppStringsJargonTest {

    @Test
    fun allVisibleStringsContainZeroTechnicalJargon() {
        val forbidden = listOf(
            "udp",
            "relay",
            "oracle",
            "vps",
            "scdq",
            "scsi",
            "loopback",
            "jni",
            "127.0.1",
            "127.0.0.1",
            "tunnel_id",
            "peer_id",
        )

        for (language in AppLanguage.entries) {
            val strings = AppStrings.forLanguage(language)
            for (text in strings.allVisibleTexts()) {
                val lower = text.lowercase()
                for (term in forbidden) {
                    assertFalse(
                        "Forbidden technical term '$term' found in [$language] UI string: '$text'",
                        lower.contains(term),
                    )
                }
            }
        }
    }
}
