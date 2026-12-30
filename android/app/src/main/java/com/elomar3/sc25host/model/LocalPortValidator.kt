package com.elomar3.sc25host.model

sealed interface LocalPortValidation {
    data object Automatic : LocalPortValidation
    data class Custom(val port: Int) : LocalPortValidation
    data object Invalid : LocalPortValidation
}

object LocalPortValidator {
    const val MIN_PORT = 1
    const val MAX_PORT = 65535
    const val MAX_INPUT_LENGTH = 5

    fun validate(raw: String): LocalPortValidation {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return LocalPortValidation.Automatic
        if (!trimmed.all { it.isDigit() }) return LocalPortValidation.Invalid
        val port = trimmed.toIntOrNull() ?: return LocalPortValidation.Invalid
        return if (port in MIN_PORT..MAX_PORT) {
            LocalPortValidation.Custom(port)
        } else {
            LocalPortValidation.Invalid
        }
    }

    fun toNativePortOrNull(raw: String): Int? = when (val result = validate(raw)) {
        LocalPortValidation.Automatic -> 0
        is LocalPortValidation.Custom -> result.port
        LocalPortValidation.Invalid -> null
    }
}
