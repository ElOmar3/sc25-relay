package com.elomar3.sc25host.ui.i18n

import android.content.Context

enum class AppLanguage(val code: String, val label: String) {
    ES("es", "ES"),
    EN("en", "EN"),
    ;

    companion object {
        private const val PREFS_NAME = "sc25_host_prefs"
        private const val KEY_LANGUAGE = "language"

        fun load(context: Context): AppLanguage {
            val saved = context
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .getString(KEY_LANGUAGE, ES.code)
            return if (saved == EN.code) EN else ES
        }

        fun save(context: Context, language: AppLanguage) {
            context
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_LANGUAGE, language.code)
                .apply()
        }
    }
}
