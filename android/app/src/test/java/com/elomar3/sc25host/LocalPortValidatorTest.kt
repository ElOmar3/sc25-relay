package com.elomar3.sc25host

import com.elomar3.sc25host.model.LocalPortValidation
import com.elomar3.sc25host.model.LocalPortValidator
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LocalPortValidatorTest {

    @Test
    fun emptyOrBlankInputResolvesToAutomatic() {
        assertEquals(LocalPortValidation.Automatic, LocalPortValidator.validate(""))
        assertEquals(LocalPortValidation.Automatic, LocalPortValidator.validate("   "))
        assertEquals(0, LocalPortValidator.toNativePortOrNull(""))
        assertEquals(0, LocalPortValidator.toNativePortOrNull("  "))
    }

    @Test
    fun validPortsInRangeResolveToCustom() {
        assertEquals(LocalPortValidation.Custom(1), LocalPortValidator.validate("1"))
        assertEquals(LocalPortValidation.Custom(40200), LocalPortValidator.validate("40200"))
        assertEquals(LocalPortValidation.Custom(45123), LocalPortValidator.validate(" 45123 "))
        assertEquals(LocalPortValidation.Custom(65535), LocalPortValidator.validate("65535"))

        assertEquals(1, LocalPortValidator.toNativePortOrNull("1"))
        assertEquals(45123, LocalPortValidator.toNativePortOrNull("45123"))
        assertEquals(65535, LocalPortValidator.toNativePortOrNull("65535"))
    }

    @Test
    fun outOfRangeAndNonNumericInputsAreRejected() {
        val invalidInputs = listOf("0", "00", "65536", "99999", "-1", "abc", "40200a", "+40200")
        for (raw in invalidInputs) {
            assertEquals(
                "Expected Invalid for '$raw'",
                LocalPortValidation.Invalid,
                LocalPortValidator.validate(raw),
            )
            assertNull("Expected null native port for '$raw'", LocalPortValidator.toNativePortOrNull(raw))
        }
    }
}
